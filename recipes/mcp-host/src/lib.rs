#![forbid(unsafe_code)]
#![warn(missing_docs)]
//! A Rust MCP host in which **one Rust type is the tool contract at both ends**.
//!
//! [`ForecastArgs`] is the contract. The server advertises
//! `json_schema_for::<ForecastArgs>()` as the tool's `inputSchema`; the host
//! retains that schema verbatim for validation, shows the model a projected,
//! `strict: true` copy with the projection's own reported issues recorded,
//! assembles the streamed argument fragments, and admits the proposed
//! arguments into `ForecastArgs` through a boundary whose every stage is
//! recorded separately. Only a value that survived all of it reaches
//! `tools/call`.
//!
//! What this is not: a gateway, a sidecar, an MCP adapter, a tool executor, or
//! a claim of MCP conformance. See `README.md` for the scope and the limits,
//! and RFC 0005 for the boundary rules this recipe honours.
//!
//! Nothing here repairs, salvages or JSON5-parses model output: the host path
//! uses `ParseConfig::new()` and nothing else. A rejected parse has no
//! executable value.
//!
//! `ParseConfig::new()` is not, however, a whole-input strict mode: it still
//! extracts a JSON candidate out of surrounding prose and still normalizes
//! syntax such as a trailing comma, and the core has no strict profile to ask
//! for. The whole-input strictness RFC 0005 section 4 requires for native
//! argument text is therefore enforced by [`ArgumentProfile::NativeStrict`],
//! out of the evidence the acceptance report already carries. The envelope is
//! read, never edited.
//!
//! "Whole-input" means whole JSON *text*, not whole byte string: RFC 8259
//! section 2 allows space, tab, line feed and carriage return around a JSON
//! value, so [`ArgumentProfile::NativeStrict`] allows exactly those four bytes
//! outside the selected value and nothing else. That is implementing strict
//! JSON, not relaxing it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use llmserde::{find_incomplete_reason, parse_sse_field, parse_with_report, ParseConfig, SseField};
use llmserde_jsonschema::{
    json_schema_for, normalize_for_constrained_output_with_report, GrammarEffect, GrammarIssue,
    GrammarIssueScope, NormalizeBudget,
};
use llmserde_providers::providers::openai::OpenAi;
use llmserde_providers::stream::{GenericStreamDecoder, StreamAccumulator, StreamDecoder};
use llmserde_providers::types::{FinishReason, FunctionDef, ToolCall, ToolDefinition, ToolType};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ClientCapabilities, ClientConfig,
    ContentBlock, Implementation, ListToolsResult, PaginatedRequestParams, ProtocolVersion,
    ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RunningService};
use rmcp::{
    ClientLifecycleMode, ClientServiceExt, ErrorData as McpError, RoleClient, RoleServer,
    ServerHandler, ServiceExt,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// The tool name the server advertises and the host binds to.
pub const TOOL_NAME: &str = "get_forecast";

/// The JSON Schema dialect the original `inputSchema` is validated under.
///
/// MCP defaults to Draft 2020-12 when `$schema` is absent; `json_schema_for`
/// declares it explicitly, and the validator is pinned to it either way.
pub const SCHEMA_DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

/// The protocol revision this recipe asks for.
///
/// It is the baseline named by RFC 0005. It is reached through the
/// `server/discover` lifecycle, not the legacy `initialize` handshake; see
/// `README.md`. The revision actually negotiated is read back off the wire in
/// [`HostSession::protocol_version`] rather than assumed.
pub const REQUESTED_PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V_2026_07_28;

// ---------------------------------------------------------------------------
// The contract type
// ---------------------------------------------------------------------------

/// The one Rust type that is the tool contract at both ends of this recipe.
///
/// `days` is where the recipe earns its keep. `u8` will happily hold `30`, so
/// `serde` cannot enforce the contract's declared range: only validation
/// against the original `inputSchema`, before deserialization, refuses it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ForecastArgs {
    /// The place to forecast for, as the model wrote it.
    #[schemars(length(min = 1))]
    pub location: String,
    /// How many days ahead to forecast.
    #[schemars(range(min = 1, max = 14))]
    pub days: u8,
}

/// The `inputSchema` the server advertises, derived from [`ForecastArgs`].
#[must_use]
pub fn forecast_input_schema() -> Value {
    json_schema_for::<ForecastArgs>()
}

fn schema_object(schema: &Value) -> Map<String, Value> {
    match schema {
        Value::Object(map) => map.clone(),
        other => {
            let mut map = Map::new();
            map.insert("__not_an_object".into(), other.clone());
            map
        }
    }
}

// ---------------------------------------------------------------------------
// Policy
// ---------------------------------------------------------------------------

/// How the raw argument text is admitted at step 6.
///
/// `ParseConfig::new()` is not a whole-input strict mode. It disables repair,
/// nested salvage and JSON5, rejects duplicate keys and refuses competing
/// candidates — but it still *extracts* a JSON candidate out of surrounding
/// prose or a fence, and still normalizes syntax such as a trailing comma
/// before deserializing. The core has no strict profile to ask for:
/// `report.policy.profile` is always `normalized`. So whole-input strictness
/// is enforced here, by the host, out of the evidence the report already
/// carries — see [`native_strict_evidence`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgumentProfile {
    /// The default. Native provider argument text must be one JSON value,
    /// syntactically valid exactly as written, normalized in no way, with
    /// nothing outside it but JSON whitespace. RFC 0005 section 4:
    /// "Whole-input strict JSON for native argument text by default."
    ///
    /// The whitespace allowance is not a relaxation. RFC 8259 section 2
    /// defines a JSON text as a value that may be surrounded by the four
    /// whitespace bytes in [`JSON_WHITESPACE`] — space (0x20), tab (0x09),
    /// line feed (0x0A) and carriage return (0x0D) — so `"\n{\"days\":2}\n"`
    /// *is* strict JSON and refusing it would be stricter than the grammar.
    /// Nothing else qualifies: not U+00A0, not U+2028, not a form feed, not a
    /// prose wrapper, not a code fence. When and only when that holds, an
    /// `extract_candidate` operation over exactly the selected span is
    /// permitted, because all it extracted was the whitespace.
    ///
    /// Every other transformation operation is refused by allowlist rather
    /// than by a list of known-bad codes: see
    /// [`NATIVE_STRICT_ALLOWED_OPERATIONS`]. An unfamiliar transformation is
    /// never assumed harmless.
    NativeStrict,
    /// The separately enabled text-extraction/normalization policy RFC 0005
    /// section 4 allows for model prose. The parser's acceptance is then the
    /// only gate on the argument text: a wrapper or a trailing comma is
    /// admitted, with the evidence recorded rather than enforced. Parser
    /// acceptance alone must never silently turn this on.
    TextAdmission,
}

impl ArgumentProfile {
    /// The label used in [`HostRecord::argument_profile`] and in refusals.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::NativeStrict => "native_strict",
            Self::TextAdmission => "text_admission",
        }
    }
}

/// The checks whose load-bearingness the negative controls prove, and the
/// argument profile step 6 enforces.
///
/// Both flags default to `true` and the profile defaults to
/// [`ArgumentProfile::NativeStrict`]. Turning a flag off is not a supported
/// way to run a host; they exist so a test can demonstrate that the wrong
/// dispatch happens without them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HostPolicy {
    /// Require a terminal `tool_calls` finish reason before anything downstream
    /// runs. A syntactically complete prefix is not a completed generation.
    pub require_terminal: bool,
    /// Validate the accepted value against the original `inputSchema` before
    /// deserializing it, and revalidate the re-serialized typed value.
    pub validate_original_schema: bool,
    /// How step 6 admits the raw argument text once the parser has accepted it.
    pub argument_profile: ArgumentProfile,
}

impl Default for HostPolicy {
    fn default() -> Self {
        Self {
            require_terminal: true,
            validate_original_schema: true,
            argument_profile: ArgumentProfile::NativeStrict,
        }
    }
}

impl HostPolicy {
    /// The policy a host should actually run: every check on.
    #[must_use]
    pub fn strict() -> Self {
        Self::default()
    }

    /// Negative control C2: drop the terminal-completion requirement.
    #[must_use]
    pub fn without_terminal_check(mut self) -> Self {
        self.require_terminal = false;
        self
    }

    /// Negative control C1: drop original-schema validation.
    #[must_use]
    pub fn without_schema_validation(mut self) -> Self {
        self.validate_original_schema = false;
        self
    }

    /// Select the argument profile step 6 enforces.
    ///
    /// [`ArgumentProfile::TextAdmission`] is an explicit application policy,
    /// never something the parser's own acceptance may switch on.
    #[must_use]
    pub fn with_argument_profile(mut self, argument_profile: ArgumentProfile) -> Self {
        self.argument_profile = argument_profile;
        self
    }
}

// ---------------------------------------------------------------------------
// Keep admission-relevant observations before generic response assembly can
// discard malformed refusal values or choose the first name/finish reason.
// This is host policy evidence, not a change to provider conversion.
#[derive(Default)]
struct ChoiceAdmissionEvidence {
    refusals: Vec<Value>,
    tool_names: Vec<String>,
    finish_reasons: Vec<FinishReason>,
}

// The record
// ---------------------------------------------------------------------------

/// Everything the host observed, one field per contract, none of them merged.
///
/// `parser_envelope` is the parser's own acceptance or rejection envelope,
/// serialized verbatim. Nothing in this type edits it: a consumer's refusal
/// never rewrites an upstream disposition, and the envelope's `schema` check
/// stays `not_run` because the parser did not run one.
#[derive(Debug, Clone, Serialize)]
pub struct HostRecord {
    /// Provider completion evidence and the terminal decision taken from it.
    pub completion: Value,
    /// What the model proposed, including the unparsed argument text.
    pub proposal: Value,
    /// SHA-256 over the canonical form of the schema shown to the model in
    /// step 2 — the normalized projection, not the original `inputSchema`.
    /// Distinct from [`ToolBinding::schema_sha256`], which stays the
    /// original's.
    pub projected_schema_sha256: String,
    /// The structural diff `normalize_for_constrained_output_with_report`
    /// reported while projecting the original `inputSchema` for the
    /// provider, each entry as plain data: `{scope, pointer, code, effect}`.
    /// Empty means the projection reported no changes. This is not a
    /// validator: keywords a grammar compiler would ignore, such as numeric
    /// bounds or string lengths, can be present here with no issue at all,
    /// which is why step 7 still validates the original schema.
    pub projection_issues: Vec<Value>,
    /// Per-frame display state: the completeness of the arguments so far.
    pub trace: Vec<Value>,
    /// The parser's own envelope, verbatim.
    pub parser_envelope: Value,
    /// The argument profile step 6 applied, and the exact report fields it
    /// consulted with the values it read. Under
    /// [`ArgumentProfile::NativeStrict`] these are requirements; under
    /// [`ArgumentProfile::TextAdmission`] the same fields are recorded and
    /// not enforced, and the record says so. Nothing here edits
    /// `parser_envelope`: this is the host's own reading of it.
    pub argument_profile: Value,
    /// Validation of the accepted value against the original `inputSchema`.
    pub schema_validation: Value,
    /// Deserialization into [`ForecastArgs`], and revalidation of the result.
    pub typed_admission: Value,
    /// The host-controlled binding between the model-visible name and the
    /// server's tool identity and schema.
    pub binding_check: Value,
    /// The application decision. Structural validity never establishes it.
    pub dispatch: Value,
    /// The MCP result, recorded untouched.
    pub mcp_result: Value,
}

impl HostRecord {
    fn refused(mut self, stage: &str, code: &str) -> Self {
        self.dispatch = json!({"status": "refused", "stage": stage, "code": code});
        self
    }

    fn blank() -> Self {
        Self {
            completion: json!({"status": "not_checked"}),
            proposal: Value::Null,
            projected_schema_sha256: String::new(),
            projection_issues: Vec::new(),
            trace: Vec::new(),
            parser_envelope: Value::Null,
            argument_profile: json!({"status": "not_run"}),
            schema_validation: json!({"status": "not_run"}),
            typed_admission: json!({"status": "not_run"}),
            binding_check: json!({"status": "not_run"}),
            dispatch: json!({"status": "refused", "stage": "start", "code": "not_reached"}),
            mcp_result: Value::Null,
        }
    }

    /// Whether `tools/call` was sent.
    #[must_use]
    pub fn dispatched(&self) -> bool {
        self.dispatch["status"] == "dispatched"
    }

    /// The refusal code, when the host refused.
    #[must_use]
    pub fn refusal_code(&self) -> Option<&str> {
        if self.dispatched() {
            None
        } else {
            self.dispatch["code"].as_str()
        }
    }

    /// The whole record as JSON.
    #[must_use]
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// A failure of the recipe's own plumbing, as distinct from a refusal.
///
/// A refusal is a recorded outcome and lives in [`HostRecord::dispatch`]. This
/// type is for the transport and the fixtures.
#[derive(Debug)]
pub enum HostError {
    /// The in-process MCP connection could not be established or used.
    Transport(String),
    /// The server did not advertise the bound tool.
    ToolNotAdvertised(String),
    /// A fixture could not be read or parsed.
    Fixture(String),
    /// The original `inputSchema` could not be projected for constrained
    /// output. `ForecastArgs`'s schema never triggers this; it exists for
    /// the same reason `normalize_for_constrained_output_with_report`
    /// returns a `Result` at all.
    Projection(String),
    /// The parser accepted the argument text, but it did not satisfy
    /// [`ArgumentProfile::NativeStrict`]: something was normalized or
    /// recovered, something other than JSON whitespace sat outside the
    /// selected value, the report announced a contract version this profile
    /// does not read, or an operation code outside the allowlist was
    /// observed.
    ///
    /// Raised by [`enforce_native_strict`]. In [`HostSession::run`] this is a
    /// refusal, so it is recorded in [`HostRecord::dispatch`] with the failed
    /// condition in its code and the evidence in
    /// [`HostRecord::argument_profile`], rather than thrown away as an
    /// `Err` that would take the envelope with it.
    ArgumentProfile {
        /// The failed condition. Either a report field named exactly as the
        /// acceptance contract spells it — `checks.original_syntax`,
        /// `selection.input_span`, `transformations.operations` — or one of
        /// the host's own condition codes: `non_whitespace_prefix`,
        /// `non_whitespace_suffix`, `unknown_operation:<code>`,
        /// `operation_span_mismatch:<code>` or
        /// `unsupported_report_version:<version>`.
        condition: String,
        /// What that field said, alongside every other field consulted.
        evidence: Value,
    },
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(message) => write!(f, "mcp transport: {message}"),
            Self::ToolNotAdvertised(name) => write!(f, "server did not advertise `{name}`"),
            Self::Fixture(message) => write!(f, "fixture: {message}"),
            Self::Projection(message) => write!(f, "schema projection: {message}"),
            Self::ArgumentProfile { condition, .. } => {
                write!(f, "argument profile native_strict refused: {condition}")
            }
        }
    }
}

impl std::error::Error for HostError {}

// ---------------------------------------------------------------------------
// The server
// ---------------------------------------------------------------------------

/// The MCP server: one tool, whose `inputSchema` is generated from
/// [`ForecastArgs`] and nothing else.
///
/// The handler deserializes the SDK-decoded arguments with `serde` directly.
/// llmserde's parser is deliberately not used here: by the time `call_tool`
/// runs, the SDK has already decoded the JSON-RPC params into a value, and
/// re-serializing that value to reparse its text would fabricate a source
/// history it does not have. RFC 0005's decoded-value rule.
#[derive(Debug, Clone, Default)]
pub struct ForecastServer {
    calls: Arc<AtomicUsize>,
}

impl ForecastServer {
    /// A fresh server with a zeroed `tools/call` counter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many times `tools/call` reached this server.
    #[must_use]
    pub fn call_tool_invocations(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// The single tool this server advertises.
    #[must_use]
    pub fn tool() -> Tool {
        Tool::new(
            TOOL_NAME,
            "Return a fixed offline forecast for a location.",
            Arc::new(schema_object(&forecast_input_schema())),
        )
    }
}

impl ServerHandler for ForecastServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "llmserde-mcp-host-recipe-server",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "One tool, `get_forecast`. Its inputSchema is the original contract; \
                 validate against it rather than against a provider projection.",
            )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(vec![Self::tool()]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if request.name.as_ref() != TOOL_NAME {
            return Err(McpError::invalid_params(
                format!("unknown tool `{}`", request.name),
                None,
            ));
        }
        let decoded = Value::Object(request.arguments.unwrap_or_default());
        let arguments: ForecastArgs = serde_json::from_value(decoded).map_err(|error| {
            McpError::invalid_params(format!("get_forecast arguments: {error}"), None)
        })?;
        let structured = json!({
            "location": arguments.location,
            "days": arguments.days,
            "summary": "fixed offline forecast; this recipe performs no network access",
        });
        let mut result = CallToolResult::success(vec![ContentBlock::text(structured.to_string())]);
        result.structured_content = Some(structured);
        Ok(CallToolResponse::Complete(result))
    }
}

// ---------------------------------------------------------------------------
// The host
// ---------------------------------------------------------------------------

/// The host-controlled binding between the model-visible tool name and the
/// server's tool identity.
///
/// Tool names collide across servers, and a discovered schema can change under
/// a cached binding, so the host retains the identity it discovered and checks
/// the proposal against it rather than trusting a generated name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolBinding {
    /// The server implementation that advertised the tool.
    pub server: String,
    /// The advertised tool name.
    pub tool: String,
    /// SHA-256 over the canonical form of the original `inputSchema`.
    pub schema_sha256: String,
}

/// A single test process hosting both ends of a real JSON-RPC exchange.
///
/// The transport is an in-process `tokio::io::duplex` pair, so `list_tools` and
/// `call_tool` are genuine MCP messages with no socket, no port and no child
/// process. No HTTP appears anywhere in this recipe.
pub struct HostSession {
    client: RunningService<RoleClient, ClientConfig>,
    server: ForecastServer,
    server_task: tokio::task::JoinHandle<()>,
    protocol_version: String,
}

impl HostSession {
    /// Connect a client and a server over an in-process duplex pair.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Transport`] when `initialize` does not complete.
    pub async fn connect_in_process() -> Result<Self, HostError> {
        let (server_io, client_io) = tokio::io::duplex(64 * 1024);
        let server = ForecastServer::new();
        let serving = server.clone();
        let server_task = tokio::spawn(async move {
            if let Ok(running) = serving.serve(server_io).await {
                let _ = running.waiting().await;
            }
        });

        let client_info = ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("llmserde-mcp-host-recipe", env!("CARGO_PKG_VERSION")),
        )
        .with_protocol_version(REQUESTED_PROTOCOL_VERSION);

        // `2026-07-28` is reached through `server/discover` and self-contained
        // per-request metadata, not through the legacy `initialize` handshake:
        // a client that asks for it over `initialize` is answered with the
        // newest revision that has one, which is `2025-11-25`. Asking for the
        // lifecycle the revision actually uses is the difference between
        // negotiating the RFC baseline and quietly running a year behind it.
        let client = client_info
            .serve_with_lifecycle(
                client_io,
                ClientLifecycleMode::Discover {
                    preferred_versions: vec![REQUESTED_PROTOCOL_VERSION],
                },
            )
            .await
            .map_err(|error| HostError::Transport(error.to_string()))?;

        let protocol_version = client
            .peer()
            .peer_info()
            .map(|info| info.protocol_version.to_string())
            .ok_or_else(|| HostError::Transport("no server peer info after initialize".into()))?;

        Ok(Self {
            client,
            server,
            server_task,
            protocol_version,
        })
    }

    /// The protocol revision actually negotiated, read off the wire.
    #[must_use]
    pub fn protocol_version(&self) -> &str {
        &self.protocol_version
    }

    /// How many times `tools/call` reached the server across this session.
    #[must_use]
    pub fn call_tool_invocations(&self) -> usize {
        self.server.call_tool_invocations()
    }

    /// Close the client and stop the server task.
    pub async fn shutdown(self) {
        let _ = self.client.cancel().await;
        self.server_task.abort();
        let _ = self.server_task.await;
    }

    /// Step 1 of the flow: discover the tool and retain its original contract.
    ///
    /// # Errors
    ///
    /// Transport failures, or a server that does not advertise [`TOOL_NAME`].
    pub async fn bind(&self) -> Result<(ToolBinding, Value, Option<String>), HostError> {
        let listed = self
            .client
            .list_tools(None)
            .await
            .map_err(|error| HostError::Transport(error.to_string()))?;
        let tool = listed
            .tools
            .into_iter()
            .find(|tool| tool.name.as_ref() == TOOL_NAME)
            .ok_or_else(|| HostError::ToolNotAdvertised(TOOL_NAME.to_owned()))?;
        let original_schema = Value::Object((*tool.input_schema).clone());
        let binding = ToolBinding {
            server: self
                .client
                .peer()
                .peer_info()
                .and_then(|info| info.server_info.as_ref().map(|it| it.name.clone()))
                .unwrap_or_else(|| "<unnamed server>".to_owned()),
            tool: tool.name.to_string(),
            schema_sha256: schema_digest(&original_schema),
        };
        Ok((
            binding,
            original_schema,
            tool.description.map(|it| it.to_string()),
        ))
    }

    /// Run the whole host flow over one fixture's frames.
    ///
    /// The eleven steps of the flow are marked in the body. Every refusal is a
    /// recorded outcome, not an error: only the plumbing returns `Err`.
    ///
    /// # Errors
    ///
    /// Transport failures reaching the MCP server.
    pub async fn run(
        &self,
        frames: &[String],
        policy: HostPolicy,
    ) -> Result<HostRecord, HostError> {
        let mut record = HostRecord::blank();

        // 1. list_tools; retain the original inputSchema and hash it.
        let (binding, original_schema, description) = self.bind().await?;

        // 2. Project the original schema for constrained output and record
        //    exactly what the projection reports changing. The provider tool
        //    definition is built from the NORMALIZED schema with
        //    `strict: true`; the ORIGINAL schema is kept untouched and is
        //    what step 7 validates against. `strict: true` describes the
        //    projected schema, not the original MCP one: normalization can
        //    seal objects and change `required`, while numeric bounds and
        //    string lengths can survive the projection unflagged and still
        //    go unenforced by grammar compilation. `projection_issues`
        //    records only what was reported, not what a provider's strict
        //    mode does with what remains — that gap is why step 7 exists.
        let projection = normalize_for_constrained_output_with_report(
            original_schema.clone(),
            NormalizeBudget::default(),
        )
        .map_err(|error| HostError::Projection(error.to_string()))?;
        record.projected_schema_sha256 = schema_digest(&projection.schema);
        record.projection_issues = projection
            .issues
            .iter()
            .map(projection_issue_json)
            .collect();

        let tool_definition = ToolDefinition {
            r#type: ToolType::Function,
            function: FunctionDef {
                name: binding.tool.clone(),
                description,
                parameters: projection.schema.clone(),
                strict: true,
            },
        };

        // 3 and 4. Decode the frames, accumulate the argument fragments, and
        //    after each chunk record the completeness of the arguments so far.
        //    That trace is display state. It is not a completion signal.
        let mut decoder = GenericStreamDecoder::<OpenAi>::new();
        let mut accumulator = StreamAccumulator::new();
        let mut observations: BTreeMap<u32, ChoiceAdmissionEvidence> = BTreeMap::new();
        for (index, frame) in frames.iter().enumerate() {
            let SseField::Data(payload) = parse_sse_field(frame) else {
                continue;
            };
            match decoder.decode_data(payload, None) {
                Ok(Some(chunk)) => {
                    for choice in &chunk.choices {
                        let observed = observations.entry(choice.index).or_default();
                        if let Some(refusal) = choice.delta.extra.get("refusal") {
                            observed.refusals.push(refusal.clone());
                        }
                        if let Some(reason) = &choice.finish_reason {
                            observed.finish_reasons.push(reason.clone());
                        }
                        for call in &choice.delta.tool_calls {
                            if let Some(name) = call.function.as_ref().and_then(|f| f.name.as_ref())
                            {
                                observed.tool_names.push(name.clone());
                            }
                        }
                    }
                    accumulator.push(&chunk);
                }
                Ok(None) => {}
                Err(error) => {
                    record.completion = json!({
                        "status": "rejected",
                        "stage": "stream_decode",
                        "frame": index,
                        "error": error.to_string(),
                    });
                    return Ok(record.refused("stream", "stream_decode_failed"));
                }
            }
            let arguments = current_arguments(&accumulator);
            record.trace.push(json!({
                "frame": index,
                "arguments_bytes": arguments.len(),
                "incomplete_reason": incomplete_label(&arguments),
            }));
        }

        // 5. Require a completed, identified proposal without refusal. Preserve
        // the existing lowest-observed-index selection, not arrival order.
        let accumulator_is_complete = accumulator.is_complete();
        let decoder_saw_terminator = decoder.is_done();
        let response = accumulator.finish();
        let choice = response.choices.first();
        let observed = choice
            .and_then(|choice| observations.remove(&choice.index))
            .unwrap_or_default();
        let finish_reason = choice.and_then(|choice| choice.finish_reason.clone());
        let tool_calls: Vec<ToolCall> = choice
            .map(|choice| choice.message.tool_calls.clone())
            .unwrap_or_default();
        // Selection must not silently discard another proposed action: a
        // second choice carrying tool calls makes the proposal ambiguous.
        let competing_tool_choices = response
            .choices
            .iter()
            .filter(|other| {
                Some(other.index) != choice.map(|choice| choice.index)
                    && !other.message.tool_calls.is_empty()
            })
            .count();
        let terminal = finish_reason == Some(FinishReason::ToolCalls);
        let terminal_consistent = observed
            .finish_reasons
            .iter()
            .all(|reason| Some(reason) == finish_reason.as_ref());
        let assembled_refusal = choice.and_then(|choice| choice.message.extra.get("refusal"));
        let has_refusal = assembled_refusal.is_some_and(|value| !value.is_null())
            || observed.refusals.iter().any(|value| !value.is_null());
        let identity_complete = tool_calls.first().is_some_and(|call| {
            !call.id.trim().is_empty() && !call.function.name.trim().is_empty()
        });
        let name_consistent = tool_calls.first().is_some_and(|call| {
            observed
                .tool_names
                .iter()
                .all(|name| name.is_empty() || name == &call.function.name)
        });

        record.completion = json!({
            "policy": {"require_terminal": policy.require_terminal},
            "selection_policy": "lowest_observed_index",
            "selected_choice_index": choice.map(|choice| choice.index),
            "choice_count": response.choices.len(),
            "other_choices_with_tool_calls": competing_tool_choices,
            "finish_reason": finish_reason.as_ref().map(ToString::to_string),
            "terminal_tool_calls": terminal,
            "terminal_observations_consistent": terminal_consistent,
            "observed_finish_reasons": observed.finish_reasons.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "assembled_refusal_present": assembled_refusal.is_some(),
            "assembled_refusal": assembled_refusal,
            "observed_refusals": observed.refusals,
            "has_refusal": has_refusal,
            "tool_identity_complete": identity_complete,
            "tool_name_consistent": name_consistent,
            "observed_tool_names": observed.tool_names,
            "tool_call_count": tool_calls.len(),
            "decoder_saw_terminator": decoder_saw_terminator,
            "accumulator_is_complete": accumulator_is_complete,
            "accumulator_is_complete_means":
                "a finish_reason was seen for some choice; StreamAccumulator::is_complete \
                 disclaims every stronger reading",
            "status": if tool_calls.len() == 1
                && competing_tool_choices == 0
                && identity_complete && name_consistent && !has_refusal
                && ((terminal && terminal_consistent) || !policy.require_terminal) {
                "passed"
            } else {
                "rejected"
            },
        });

        if competing_tool_choices > 0 {
            return Ok(record.refused("completion", "competing_tool_proposals"));
        }
        if tool_calls.len() != 1 {
            return Ok(record.refused("completion", "expected_exactly_one_tool_call"));
        }
        let call = &tool_calls[0];

        record.proposal = json!({
            "provider_tool_call_id": call.id,
            "proposed_name": call.function.name,
            "arguments_text": call.function.arguments,
            "arguments_bytes": call.function.arguments.len(),
            "provider_tool_definition": tool_definition,
            "note": "the provider tool-call id is not the MCP JSON-RPC request id",
        });

        if has_refusal {
            return Ok(record.refused("completion", "provider_refusal"));
        }
        if !identity_complete {
            return Ok(record.refused("completion", "incomplete_tool_call_identity"));
        }
        if !name_consistent {
            return Ok(record.refused("completion", "conflicting_tool_call_name"));
        }
        if policy.require_terminal && !terminal {
            return Ok(record.refused("completion", "no_terminal_completion"));
        }
        if policy.require_terminal && !terminal_consistent {
            return Ok(record.refused("completion", "conflicting_terminal_completion"));
        }

        // 6. Parse the raw argument text with `ParseConfig::new()` and nothing
        //    else: repair off, nested salvage off, JSON5 off, duplicate keys
        //    rejected, competing candidates refused. That configuration is
        //    *not* whole-input strictness — it still extracts a candidate out
        //    of surrounding prose and still normalizes syntax such as a
        //    trailing comma — and the core has no strict profile to ask for
        //    (`report.policy.profile` is always `normalized`). So the
        //    whole-input requirement RFC 0005 section 4 states for native
        //    argument text is enforced below, by this host, out of the
        //    evidence the report already carries. The envelope is read, never
        //    edited.
        let parsed = match parse_with_report::<Value>(&call.function.arguments, ParseConfig::new())
        {
            Ok(parsed) => {
                record.parser_envelope = serde_json::to_value(&parsed).unwrap_or(Value::Null);
                parsed
            }
            Err(rejection) => {
                let code = rejection.error["code"].as_str().unwrap_or("parse_failed");
                let code = format!("parser_rejected:{code}");
                record.parser_envelope = serde_json::to_value(&rejection).unwrap_or(Value::Null);
                return Ok(record.refused("parser", &code));
            }
        };
        if parsed.report.disposition != "accepted" {
            // A recovered value can be useful for display. It never crosses an
            // action boundary here, and its disposition survives this refusal.
            return Ok(record.refused("parser", "parser_disposition_not_accepted"));
        }

        // 6b. The argument profile. Under `NativeStrict` the report must also
        //     say that the accepted candidate was one JSON value, valid
        //     exactly as written, normalized in no way, with nothing outside
        //     it but the JSON whitespace RFC 8259 section 2 allows, and that
        //     every transformation operation it lists is on the allowlist.
        //     Under `TextAdmission` the same fields are read and recorded,
        //     and none of them is a requirement.
        let parser_report = record.parser_envelope["report"].clone();
        let arguments_text = call.function.arguments.clone();
        match policy.argument_profile {
            ArgumentProfile::NativeStrict => {
                match enforce_native_strict(&parser_report, &arguments_text) {
                    Ok(evidence) => record.argument_profile = evidence,
                    Err(HostError::ArgumentProfile {
                        condition,
                        evidence,
                    }) => {
                        record.argument_profile = evidence;
                        return Ok(record.refused(
                            "argument_profile",
                            &format!("argument_profile:{condition}"),
                        ));
                    }
                    Err(other) => return Err(other),
                }
            }
            ArgumentProfile::TextAdmission => {
                record.argument_profile = text_admission_evidence(&parser_report, &arguments_text);
            }
        }

        // 7. Validate the uncoerced value against the ORIGINAL inputSchema,
        //    before a decoder can drop fields, supply defaults or coerce types.
        record.schema_validation = validate_against_original(
            &original_schema,
            &parsed.value,
            policy.validate_original_schema,
            "accepted_value",
        );
        match record.schema_validation["status"].as_str() {
            Some("passed") | Some("not_run") => {}
            Some("invalid_schema") => {
                return Ok(record.refused("schema", "invalid_original_schema"));
            }
            _ => return Ok(record.refused("schema", "original_schema_rejected")),
        }

        // 8. The typed admission. This step is why the recipe exists.
        let arguments: ForecastArgs = match serde_json::from_value(parsed.value.clone()) {
            Ok(arguments) => arguments,
            Err(error) => {
                record.typed_admission = json!({
                    "status": "failed",
                    "type": "ForecastArgs",
                    "error": error.to_string(),
                });
                return Ok(record.refused("typed_admission", "type_rejected"));
            }
        };
        let executed_value = serde_json::to_value(&arguments).unwrap_or(Value::Null);
        // The value intended for execution is the re-serialized typed one, so
        // it is revalidated and recorded rather than assumed equivalent.
        let revalidation = validate_against_original(
            &original_schema,
            &executed_value,
            policy.validate_original_schema,
            "executed_value",
        );
        let revalidated_ok = matches!(
            revalidation["status"].as_str(),
            Some("passed") | Some("not_run")
        );
        record.typed_admission = json!({
            "status": "passed",
            "type": "ForecastArgs",
            "value": executed_value,
            "revalidation": revalidation,
        });
        if !revalidated_ok {
            return Ok(record.refused("typed_admission", "executed_value_rejected"));
        }

        // 9. Check the proposal against the retained binding: the proposed
        //    name against the bound tool name; the ORIGINAL schema step 7
        //    validated against, against the digest the binding was
        //    established with in step 1; and the PROJECTED schema the model
        //    was actually shown, against the projection this run recorded in
        //    step 2. The model-visible schema is no longer expected to equal
        //    the binding's original digest now that step 2 projects it —
        //    that inequality is the point of projecting it, not a failure.
        let original_digest = schema_digest(&original_schema);
        let projected_digest = schema_digest(&tool_definition.function.parameters);
        let name_matches = call.function.name == binding.tool;
        let original_schema_matches_binding = original_digest == binding.schema_sha256;
        let projected_schema_matches_recorded_projection =
            projected_digest == record.projected_schema_sha256;
        let binding_ok = name_matches
            && original_schema_matches_binding
            && projected_schema_matches_recorded_projection;
        record.binding_check = json!({
            "status": if binding_ok { "passed" } else { "failed" },
            "binding": binding,
            "proposed_name": call.function.name,
            "original_schema_sha256": original_digest,
            "model_visible_schema_sha256": projected_digest,
            "checks": {
                "name_matches_binding": name_matches,
                "original_schema_matches_binding": original_schema_matches_binding,
                "model_visible_schema_matches_recorded_projection":
                    projected_schema_matches_recorded_projection,
            },
        });
        if !binding_ok {
            return Ok(record.refused("binding", "binding_mismatch"));
        }

        // 10. Dispatch. Structural validity established none of this; the
        //     application decision above did.
        let mut params = CallToolRequestParams::new(binding.tool.clone());
        params.arguments = Some(schema_object(&executed_value));
        let response = self
            .client
            .call_tool_once(params)
            .await
            .map_err(|error| HostError::Transport(error.to_string()))?;

        let (kind, result_json) = match &response {
            CallToolResponse::Complete(result) => ("complete", serde_json::to_value(result)),
            CallToolResponse::InputRequired(result) => {
                ("input_required", serde_json::to_value(result))
            }
            CallToolResponse::Task(result) => ("task", serde_json::to_value(result)),
            _ => ("unknown_to_this_recipe", Ok(Value::Null)),
        };
        let is_error = match &response {
            CallToolResponse::Complete(result) => result.is_error.unwrap_or(false),
            _ => false,
        };
        record.mcp_result = json!({
            "result_kind": kind,
            "is_error": is_error,
            "result": result_json.unwrap_or(Value::Null),
            "note": "recorded untouched; an input_required result is not a completed tool call \
                     and an isError result is not a success",
        });
        record.dispatch = json!({
            "status": "dispatched",
            "tool": binding.tool,
            "completed": kind == "complete" && !is_error,
        });

        // 11. The record is the return value.
        Ok(record)
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// The four bytes RFC 8259 section 2 allows around a JSON value: space
/// (0x20), horizontal tab (0x09), line feed (0x0A) and carriage return
/// (0x0D).
///
/// This is the JSON grammar's own definition of whitespace, not Rust's
/// [`char::is_whitespace`] and not Unicode's. A no-break space, a line
/// separator or a form feed is not JSON whitespace and is not accepted
/// outside the value by [`ArgumentProfile::NativeStrict`].
pub const JSON_WHITESPACE: [u8; 4] = [0x20, 0x09, 0x0A, 0x0D];

/// The acceptance-report contract version [`ArgumentProfile::NativeStrict`]
/// knows how to read, as `contract/acceptance-report.schema.json` spells it.
///
/// The profile is a reading of another crate's evidence, so it refuses a
/// report whose version it does not recognise rather than guessing that the
/// fields still mean what they meant here. A newer report may add operation
/// codes, redefine a flag, or change what a span covers; none of that is
/// visible to a field-by-field read that assumes the old meanings.
pub const SUPPORTED_REPORT_CONTRACT_VERSION: &str = "acceptance-report/0.1";

/// The transformation operation codes [`ArgumentProfile::NativeStrict`]
/// permits — an allowlist, and the reason it is one.
///
/// `extract_candidate` is permitted only when everything outside the selected
/// span is JSON whitespace and the operation covers exactly that span: what
/// it "extracted" was then the whitespace RFC 8259 allows around a JSON text,
/// so the value still is the whole JSON text. Every other code refuses,
/// whether or not this recipe has heard of it —
/// `syntax_normalization`, `truncation_repair` and `nested_salvage` among
/// them, and equally a code added by a future core release. A denylist of
/// four known-bad codes would treat an unfamiliar transformation as harmless,
/// which is precisely the assumption a strict profile exists to refuse.
pub const NATIVE_STRICT_ALLOWED_OPERATIONS: [&str; 1] = ["extract_candidate"];

/// Whether every byte is one of the four in [`JSON_WHITESPACE`].
fn json_whitespace_only(bytes: &[u8]) -> bool {
    bytes.iter().all(|byte| JSON_WHITESPACE.contains(byte))
}

/// What the argument text carries outside the span the report selected.
struct ValueFraming {
    /// The selected span, when the report observed one that is in bounds of
    /// the argument text.
    span: Option<(usize, usize)>,
    /// `arguments[..span.start]`, in bytes.
    prefix_bytes: Option<usize>,
    /// `arguments[span.end..]`, in bytes.
    suffix_bytes: Option<usize>,
    /// Whether that prefix is JSON whitespace and nothing else.
    prefix_is_json_whitespace: bool,
    /// Whether that suffix is JSON whitespace and nothing else.
    suffix_is_json_whitespace: bool,
}

/// Split the argument text at `selection.input_span` and report what is
/// outside the value.
///
/// The span is the balanced value's own span: the core sets it from the
/// candidate slice's offsets into the raw input, so it already excludes any
/// surrounding whitespace. An out-of-range or malformed span yields `None`,
/// which the profile refuses rather than clamps.
fn value_framing(report: &Value, arguments: &str) -> ValueFraming {
    let span = report["selection"]["input_span"]
        .as_array()
        .and_then(|bounds| match bounds.as_slice() {
            [start, end] => Some((start.as_u64()?, end.as_u64()?)),
            _ => None,
        })
        .map(|(start, end)| (start as usize, end as usize))
        .filter(|(start, end)| start <= end && *end <= arguments.len());
    let Some((start, end)) = span else {
        return ValueFraming {
            span: None,
            prefix_bytes: None,
            suffix_bytes: None,
            prefix_is_json_whitespace: false,
            suffix_is_json_whitespace: false,
        };
    };
    let bytes = arguments.as_bytes();
    let prefix = &bytes[..start];
    let suffix = &bytes[end..];
    ValueFraming {
        span: Some((start, end)),
        prefix_bytes: Some(prefix.len()),
        suffix_bytes: Some(suffix.len()),
        prefix_is_json_whitespace: json_whitespace_only(prefix),
        suffix_is_json_whitespace: json_whitespace_only(suffix),
    }
}

/// The first operation [`ArgumentProfile::NativeStrict`] cannot permit, as
/// the condition it refuses with.
///
/// `None` means every operation was allowlisted and covered exactly the
/// selected span. An `operations` field that is not an array means the report
/// observed no operation coverage at all, which is not evidence of no
/// transformation and is refused as such.
fn offending_operation(report: &Value, span: Option<(usize, usize)>) -> Option<String> {
    let Some(operations) = report["transformations"]["operations"].as_array() else {
        return Some("transformations.operations".to_owned());
    };
    operations.iter().find_map(|operation| {
        let code = operation["code"].as_str().unwrap_or("<no code>");
        if !NATIVE_STRICT_ALLOWED_OPERATIONS.contains(&code) {
            return Some(format!("unknown_operation:{code}"));
        }
        let covers_selection =
            span.is_some_and(|(start, end)| operation["input_span"] == json!([start, end]));
        if covers_selection {
            None
        } else {
            Some(format!("operation_span_mismatch:{code}"))
        }
    })
}

/// The `acceptance-report/0.1` fields the argument profile consults, read out
/// of the report exactly as it wrote them, plus what the host measured either
/// side of the span the report selected.
fn consulted_report_fields(report: &Value, arguments: &str) -> Value {
    let framing = value_framing(report, arguments);
    json!({
        "report.contract_version": report["contract_version"],
        "checks.original_syntax": report["checks"]["original_syntax"],
        "outcome.was_extracted": report["outcome"]["was_extracted"],
        "transformations.operations": report["transformations"]["operations"],
        "transformations.operation_codes": operation_codes(report),
        "selection.input_span": report["selection"]["input_span"],
        "argument_text_bytes": arguments.len(),
        "outside_value.prefix_bytes": framing.prefix_bytes,
        "outside_value.suffix_bytes": framing.suffix_bytes,
        "outside_value.prefix_is_json_whitespace": framing.prefix_is_json_whitespace,
        "outside_value.suffix_is_json_whitespace": framing.suffix_is_json_whitespace,
        "outside_value.json_whitespace_bytes": ["0x20", "0x09", "0x0a", "0x0d"],
        "policy.profile": report["policy"]["profile"],
    })
}

fn operation_codes(report: &Value) -> Vec<String> {
    report["transformations"]["operations"]
        .as_array()
        .map(|operations| {
            operations
                .iter()
                .map(|operation| operation["code"].as_str().unwrap_or("<no code>").to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// What [`ArgumentProfile::NativeStrict`] required of one accepted report,
/// which of those requirements the report satisfied, and the field values it
/// was read from.
///
/// The requirements are deliberately not one requirement, and each carries
/// the condition it refuses with:
///
/// 1. `report.contract_version` is [`SUPPORTED_REPORT_CONTRACT_VERSION`].
///    Refuses `unsupported_report_version:<version>`.
/// 2. `checks.original_syntax` is `passed`: the candidate was valid JSON
///    exactly as the model wrote it, before any normalization.
/// 3. `selection.input_span` was observed and is in bounds.
/// 4. Everything before the span is JSON whitespace
///    (`non_whitespace_prefix`).
/// 5. Everything after it is JSON whitespace (`non_whitespace_suffix`).
/// 6. Every operation is on the [`NATIVE_STRICT_ALLOWED_OPERATIONS`]
///    allowlist and covers exactly the selected span
///    (`unknown_operation:<code>`, `operation_span_mismatch:<code>`).
///
/// Requirements 4 and 5 are why an `extract_candidate` operation can be
/// permitted at all: a span that starts partway into the input proves only
/// that something preceded the value, and RFC 8259 section 2 allows JSON
/// whitespace to be exactly that. Measuring the prefix and the suffix decides
/// which it was; the span alone cannot.
///
/// `outcome.was_extracted` is recorded in the evidence and is deliberately
/// *not* a requirement. In `llmserde 0.1.0` it is set from
/// `candidate_is_from_fence`, so it reports extraction from a fenced block
/// only: it is `false` for bare-prose wrapping, which requirement 4 catches
/// instead, and a future core that set it for whitespace framing would
/// otherwise make this profile refuse valid JSON text.
#[must_use]
pub fn native_strict_evidence(report: &Value, arguments: &str) -> Value {
    let framing = value_framing(report, arguments);
    let contract_version = report["contract_version"].as_str().unwrap_or("<absent>");
    let operations_condition = offending_operation(report, framing.span);
    let requirements: [(&str, String, bool, &str); 6] = [
        (
            "report.contract_version",
            format!("unsupported_report_version:{contract_version}"),
            contract_version == SUPPORTED_REPORT_CONTRACT_VERSION,
            "the envelope announces the one acceptance-report version this \
             profile knows how to read",
        ),
        (
            "checks.original_syntax",
            "checks.original_syntax".to_owned(),
            report["checks"]["original_syntax"] == json!("passed"),
            "the candidate was valid JSON exactly as the model wrote it",
        ),
        (
            "selection.input_span",
            "selection.input_span".to_owned(),
            framing.span.is_some(),
            "the report observed a selected span, in bounds of the argument text",
        ),
        (
            "selection.input_span.prefix",
            "non_whitespace_prefix".to_owned(),
            framing.prefix_is_json_whitespace,
            "everything before the selected value is JSON whitespace — space, \
             tab, LF, CR, RFC 8259 section 2 — and nothing else",
        ),
        (
            "selection.input_span.suffix",
            "non_whitespace_suffix".to_owned(),
            framing.suffix_is_json_whitespace,
            "everything after the selected value is JSON whitespace and nothing else",
        ),
        (
            "transformations.operations",
            operations_condition
                .clone()
                .unwrap_or_else(|| "transformations.operations".to_owned()),
            operations_condition.is_none(),
            "operation coverage was observed, and every operation in it is \
             extract_candidate over exactly the selected span; any other code, \
             known or unknown, refuses",
        ),
    ];
    let failed = requirements
        .iter()
        .find(|(_, _, satisfied, _)| !*satisfied)
        .map(|(_, condition, _, _)| condition.clone());
    json!({
        "profile": ArgumentProfile::NativeStrict,
        "enforced": true,
        "status": if failed.is_some() { "failed" } else { "passed" },
        "failed_condition": failed,
        "requirements": requirements
            .iter()
            .map(|(field, condition, satisfied, requirement)| json!({
                "field": field,
                "condition_when_failed": condition,
                "requirement": requirement,
                "satisfied": satisfied,
            }))
            .collect::<Vec<Value>>(),
        "evidence": consulted_report_fields(report, arguments),
        "note": "ParseConfig::new() has no strict profile to ask for — \
                 report.policy.profile is always `normalized` — so whole-input \
                 strictness is the host's requirement, taken from the report's \
                 own evidence. Whole-input means whole JSON *text*: the value \
                 plus the JSON whitespace RFC 8259 section 2 allows around it, \
                 and nothing else. Operations are allowlisted, never \
                 denylisted. The envelope is not edited by any of this.",
    })
}

/// Apply [`ArgumentProfile::NativeStrict`] to one accepted report.
///
/// # Errors
///
/// Returns [`HostError::ArgumentProfile`] naming the first condition that
/// failed, in the order [`native_strict_evidence`] documents, carrying the
/// same evidence [`HostRecord::argument_profile`] records.
pub fn enforce_native_strict(report: &Value, arguments: &str) -> Result<Value, HostError> {
    let evidence = native_strict_evidence(report, arguments);
    match evidence["failed_condition"].as_str() {
        None => Ok(evidence),
        Some(condition) => Err(HostError::ArgumentProfile {
            condition: condition.to_owned(),
            evidence: evidence.clone(),
        }),
    }
}

/// The same report fields under [`ArgumentProfile::TextAdmission`]: read,
/// recorded, and required of nothing.
#[must_use]
pub fn text_admission_evidence(report: &Value, arguments: &str) -> Value {
    json!({
        "profile": ArgumentProfile::TextAdmission,
        "enforced": false,
        "status": "skipped",
        "failed_condition": Value::Null,
        "requirements": Value::Array(Vec::new()),
        "evidence": consulted_report_fields(report, arguments),
        "note": "text_admission: the whole-input requirements of native_strict \
                 were skipped by explicit application policy, so an extracted or \
                 normalized candidate is admitted here. The fields above are \
                 recorded as evidence, not enforced. Parser acceptance alone \
                 never selects this profile.",
    })
}

fn current_arguments(accumulator: &StreamAccumulator) -> String {
    accumulator
        .snapshot()
        .choices
        .first()
        .and_then(|choice| choice.message.tool_calls.first())
        .map(|call| call.function.arguments.clone())
        .unwrap_or_default()
}

fn incomplete_label(arguments: &str) -> Value {
    match find_incomplete_reason(arguments) {
        Some(llmserde::IncompleteJsonReason::UnclosedString) => json!("unclosed_string"),
        Some(llmserde::IncompleteJsonReason::UnclosedDelimiters) => json!("unclosed_delimiters"),
        Some(other) => json!(format!("{other:?}")),
        None => Value::Null,
    }
}

/// One projection issue as plain data: `scope`, RFC 6901 `pointer`, stable
/// `code` and local `effect`, exactly the vocabulary `GrammarIssue` carries.
/// `GrammarIssue` itself derives no `Serialize`, so this is the seam.
fn projection_issue_json(issue: &GrammarIssue) -> Value {
    json!({
        "scope": grammar_issue_scope_label(issue.scope),
        "pointer": issue.pointer,
        "code": issue.code,
        "effect": grammar_effect_label(issue.effect),
    })
}

fn grammar_issue_scope_label(scope: GrammarIssueScope) -> &'static str {
    match scope {
        GrammarIssueScope::InputSchema => "input_schema",
        GrammarIssueScope::NormalizedSchema => "normalized_schema",
    }
}

fn grammar_effect_label(effect: GrammarEffect) -> &'static str {
    match effect {
        GrammarEffect::Omitted => "omitted",
        GrammarEffect::Strengthened => "strengthened",
        GrammarEffect::Changed => "changed",
        GrammarEffect::AnnotationOmitted => "annotation_omitted",
        GrammarEffect::Refused => "refused",
    }
}

fn validate_against_original(
    original_schema: &Value,
    value: &Value,
    enabled: bool,
    subject: &str,
) -> Value {
    let mut evidence = json!({
        "subject": subject,
        "schema": original_schema,
        "dialect": SCHEMA_DIALECT,
        "validator": "jsonschema/0.49",
        "format_assertion": false,
        "status": "not_run",
    });
    if !enabled {
        evidence["reason"] = json!("policy_disabled");
        return evidence;
    }
    let validator = match jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .should_validate_formats(false)
        .build(original_schema)
    {
        Ok(validator) => validator,
        Err(error) => {
            evidence["status"] = json!("invalid_schema");
            evidence["error"] = json!(error.to_string());
            return evidence;
        }
    };
    let errors: Vec<Value> = validator
        .iter_errors(value)
        .map(|error| {
            json!({
                "instance_path": error.instance_path().to_string(),
                "schema_path": error.schema_path().to_string(),
                "message": error.to_string(),
            })
        })
        .collect();
    if errors.is_empty() {
        evidence["status"] = json!("passed");
    } else {
        evidence["status"] = json!("failed");
        evidence["errors"] = json!(errors);
    }
    evidence
}

/// SHA-256 over the canonical form of a schema.
///
/// Keys are sorted recursively before hashing so that two serializations of
/// the same schema cannot produce two binding identities.
#[must_use]
pub fn schema_digest(schema: &Value) -> String {
    let canonical = canonicalize(schema);
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string().as_bytes());
    format!("{:x}", hasher.finalize())
}

fn canonicalize(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted: Vec<(&String, &Value)> = map.iter().collect();
            sorted.sort_by(|left, right| left.0.cmp(right.0));
            Value::Object(
                sorted
                    .into_iter()
                    .map(|(key, value)| (key.clone(), canonicalize(value)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize).collect()),
        other => other.clone(),
    }
}

/// Read one fixture: a JSON array of SSE frame lines.
///
/// # Errors
///
/// Returns [`HostError::Fixture`] when the file is missing or is not an array
/// of strings.
pub fn load_fixture(name: &str) -> Result<Vec<String>, HostError> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| HostError::Fixture(format!("{}: {error}", path.display())))?;
    serde_json::from_str(&text)
        .map_err(|error| HostError::Fixture(format!("{}: {error}", path.display())))
}

/// The fixture file names, in case order.
pub const FIXTURES: [&str; 10] = [
    "case1_accepted.json",
    "case2_no_terminal.json",
    "case3_duplicate_key.json",
    "case4_schema_violation.json",
    "case5_ambiguous_candidates.json",
    "case9_prose_wrapped_trailing_comma.json",
    "case10_json_whitespace_around_value.json",
    "case11_prose_only_wrapper.json",
    "case12_trailing_comma_no_wrapper.json",
    "case13_two_values.json",
];

/// SHA-256 of a fixture file's bytes, for the manifest.
///
/// # Errors
///
/// Returns [`HostError::Fixture`] when the file cannot be read.
pub fn fixture_digest(name: &str) -> Result<String, HostError> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name);
    let bytes = std::fs::read(&path)
        .map_err(|error| HostError::Fixture(format!("{}: {error}", path.display())))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(format!("{:x}", hasher.finalize()))
}
