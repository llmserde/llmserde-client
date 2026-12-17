//! The ten cases, the two policy-flip negative controls, the argument-profile
//! set, and the evidence a reader needs to believe them.
//!
//! Every test here runs a real MCP exchange — `initialize`, `tools/list` and,
//! where the boundary allows it, `tools/call` — over an in-process duplex pair.
//! No HTTP, no socket, no child process, no network.
//!
//! Cases 10 to 13 each get their own fixture and their own test. They were
//! deliberately not folded into one "the profile works" case: a single case
//! asserting several things at once lets one broken check hide behind another,
//! and the argument profile is exactly the place where that would matter.
//! Case 10 is whitespace only, case 11 is a wrapper only, case 12 is a
//! normalization only, case 13 is ambiguity only.

use llmserde_mcp_host_recipe::{
    enforce_native_strict, fixture_digest, forecast_input_schema, load_fixture, schema_digest,
    ArgumentProfile, ForecastArgs, HostError, HostPolicy, HostRecord, HostSession, FIXTURES,
    REQUESTED_PROTOCOL_VERSION, TOOL_NAME,
};
use serde_json::{json, Value};

#[test]
fn native_strict_accepts_all_json_whitespace_without_normalization() {
    for ws in [" ", "\t", "\n", "\r", "\r\n"] {
        let raw = format!("{ws}{{{ws}\"location\":{ws}\"Paris\",{ws}\"days\":1{ws}}}{ws}");
        let accepted =
            llmserde::parse_with_report::<Value>(&raw, llmserde::ParseConfig::new()).unwrap();
        let report = serde_json::to_value(accepted.report).unwrap();
        enforce_native_strict(&report, &raw).unwrap();
    }
    for raw in ["{\"days\":1,}", "{\"days\":/*comment*/1}"] {
        let accepted =
            llmserde::parse_with_report::<Value>(raw, llmserde::ParseConfig::new()).unwrap();
        let report = serde_json::to_value(accepted.report).unwrap();
        assert!(enforce_native_strict(&report, raw).is_err());
    }
}

async fn run_one(fixture: &str, policy: HostPolicy) -> (HostRecord, usize, String) {
    let session = HostSession::connect_in_process()
        .await
        .expect("in-process MCP session");
    let protocol_version = session.protocol_version().to_owned();
    let frames = load_fixture(fixture).expect("fixture");
    let record = session.run(&frames, policy).await.expect("host flow");
    let calls = session.call_tool_invocations();
    session.shutdown().await;
    (record, calls, protocol_version)
}

// ---------------------------------------------------------------------------
// The ten cases, and the dispatch count across them
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn ten_cases_over_one_session_dispatch_exactly_twice() {
    let session = HostSession::connect_in_process()
        .await
        .expect("in-process MCP session");

    let mut records = Vec::new();
    for fixture in FIXTURES {
        let frames = load_fixture(fixture).expect("fixture");
        records.push(
            session
                .run(&frames, HostPolicy::strict())
                .await
                .expect("host flow"),
        );
    }

    // Case 1: fragments split mid-token, terminal tool_calls finish reason.
    // Accepted, schema passed, ForecastArgs built, dispatched, result recorded.
    let case1 = &records[0];
    assert!(case1.dispatched(), "case 1: {}", case1.to_json());
    assert_eq!(case1.completion["finish_reason"], json!("tool_calls"));
    assert_eq!(case1.completion["tool_call_count"], json!(1));
    assert_eq!(
        case1.proposal["arguments_text"],
        json!(r#"{"location":"Boston, MA","days":3}"#)
    );
    assert_eq!(case1.parser_envelope["status"], json!("accepted"));
    assert_eq!(case1.parser_envelope["report"]["disposition"], "accepted");
    // The parser never claims a check it did not run, and this recipe does not
    // edit the envelope to make it look as though it had.
    assert_eq!(
        case1.parser_envelope["report"]["checks"]["schema"],
        json!("not_run")
    );
    assert_eq!(
        case1.parser_envelope["report"]["preservation"]["status"],
        json!("unknown")
    );
    // Case 1's argument text is bare JSON, so `NativeStrict` adds nothing to
    // its outcome — and the report says why, field by field. Note
    // `outcome.was_extracted` is `false` here *and* in case 9: the core sets
    // it from fenced-block extraction only, which is exactly why the profile
    // records it as evidence and requires the measured prefix and suffix
    // instead.
    assert_eq!(case1.argument_profile["profile"], json!("native_strict"));
    assert_eq!(case1.argument_profile["status"], json!("passed"));
    assert_eq!(case1.argument_profile["failed_condition"], Value::Null);
    let case1_evidence = &case1.argument_profile["evidence"];
    assert_eq!(case1_evidence["checks.original_syntax"], json!("passed"));
    assert_eq!(case1_evidence["outcome.was_extracted"], json!(false));
    assert_eq!(
        case1_evidence["transformations.operations"],
        json!([]),
        "case 1 operations: {}",
        case1.argument_profile
    );
    assert_eq!(case1_evidence["selection.input_span"], json!([0, 34]));
    assert_eq!(case1_evidence["argument_text_bytes"], json!(34));
    // The core has no strict profile to ask for; this is the host's own rule.
    assert_eq!(case1_evidence["policy.profile"], json!("normalized"));
    assert_eq!(case1.schema_validation["status"], json!("passed"));
    assert_eq!(case1.typed_admission["status"], json!("passed"));
    assert_eq!(
        case1.typed_admission["value"],
        json!({"location": "Boston, MA", "days": 3})
    );
    assert_eq!(
        case1.typed_admission["revalidation"]["status"],
        json!("passed")
    );
    assert_eq!(case1.binding_check["status"], json!("passed"));
    assert_eq!(case1.mcp_result["result_kind"], json!("complete"));
    assert_eq!(case1.mcp_result["is_error"], json!(false));
    assert_eq!(
        case1.mcp_result["result"]["structuredContent"],
        json!({
            "location": "Boston, MA",
            "days": 3,
            "summary": "fixed offline forecast; this recipe performs no network access"
        })
    );
    // The arguments were only ever meaningful reassembled: the trace passes
    // through unclosed states before the last fragment lands.
    let reasons: Vec<&Value> = case1
        .trace
        .iter()
        .map(|entry| &entry["incomplete_reason"])
        .collect();
    assert!(
        reasons.iter().any(|reason| *reason == "unclosed_string"),
        "case 1 trace: {reasons:?}"
    );
    assert!(
        reasons
            .iter()
            .any(|reason| *reason == "unclosed_delimiters"),
        "case 1 trace: {reasons:?}"
    );

    // Case 2: byte-identical fragments, no terminal chunk. A syntactically
    // complete prefix is not a completed generation.
    let case2 = &records[1];
    assert!(!case2.dispatched());
    assert_eq!(case2.refusal_code(), Some("no_terminal_completion"));
    assert_eq!(case2.completion["finish_reason"], Value::Null);
    assert_eq!(case2.completion["accumulator_is_complete"], json!(false));
    assert_eq!(case2.completion["decoder_saw_terminator"], json!(false));
    // Refused before the parser ran at all.
    assert_eq!(case2.parser_envelope, Value::Null);
    assert_eq!(case2.schema_validation["status"], json!("not_run"));
    assert_eq!(case2.typed_admission["status"], json!("not_run"));
    // The same argument text case 1 dispatched on, refused here.
    assert_eq!(
        case2.proposal["arguments_text"],
        case1.proposal["arguments_text"]
    );

    // Case 3: the same key twice. Rejected by the parser; nothing else runs.
    let case3 = &records[2];
    assert!(!case3.dispatched());
    assert_eq!(case3.refusal_code(), Some("parser_rejected:duplicate_key"));
    assert_eq!(case3.parser_envelope["status"], json!("rejected"));
    assert_eq!(
        case3.parser_envelope["error"]["code"],
        json!("duplicate_key")
    );
    assert_eq!(case3.schema_validation["status"], json!("not_run"));
    assert_eq!(case3.typed_admission["status"], json!("not_run"));
    assert_eq!(case3.mcp_result, Value::Null);

    // Case 4: the parser accepts it. `u8` would accept it too. Only the
    // original schema knows that 30 days is outside the contract.
    let case4 = &records[3];
    assert!(!case4.dispatched());
    assert_eq!(case4.refusal_code(), Some("original_schema_rejected"));
    assert_eq!(case4.parser_envelope["status"], json!("accepted"));
    assert_eq!(case4.parser_envelope["report"]["disposition"], "accepted");
    assert_eq!(case4.schema_validation["status"], json!("failed"));
    let pointers: Vec<&str> = case4.schema_validation["errors"]
        .as_array()
        .expect("errors")
        .iter()
        .map(|error| error["instance_path"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(pointers, vec!["/days"], "case 4: {}", case4.to_json());
    // Deserialization never ran, so the typed value never existed.
    assert_eq!(case4.typed_admission["status"], json!("not_run"));
    // And `serde` alone really would have let it through.
    let permissive: ForecastArgs =
        serde_json::from_str(r#"{"location":"Boston","days":30}"#).expect("serde accepts 30 days");
    assert_eq!(permissive.days, 30);

    // Case 5: two complete candidates. Neither is selected.
    let case5 = &records[4];
    assert!(!case5.dispatched());
    assert_eq!(
        case5.refusal_code(),
        Some("parser_rejected:ambiguous_candidates")
    );
    assert_eq!(
        case5.parser_envelope["error"]["code"],
        json!("ambiguous_candidates")
    );
    assert_eq!(case5.schema_validation["status"], json!("not_run"));

    // Cases 2, 3 and 5 are refused before the parser accepts anything, so the
    // profile is never consulted; case 4's arguments are bare JSON, so it
    // passes the profile and is still refused at step 7, exactly as before.
    for index in [1, 2, 4] {
        assert_eq!(
            records[index].argument_profile["status"],
            json!("not_run"),
            "case {}: the profile is only consulted on an accepted parse: {}",
            index + 1,
            records[index].to_json()
        );
    }
    assert_eq!(case4.argument_profile["status"], json!("passed"));
    assert_eq!(
        case4.argument_profile["evidence"]["selection.input_span"],
        json!([0, 31])
    );
    assert_eq!(
        case4.argument_profile["evidence"]["transformations.operations"],
        json!([])
    );

    // Case 9: the parser accepts a JSON object lifted out of prose and
    // normalized past its trailing comma. `NativeStrict` refuses it at step 6
    // on the report's own evidence, without touching the envelope.
    let case9 = &records[5];
    assert!(!case9.dispatched(), "case 9: {}", case9.to_json());
    assert_eq!(
        case9.refusal_code(),
        Some("argument_profile:checks.original_syntax")
    );
    assert_eq!(
        case9.proposal["arguments_text"],
        json!(r#"Here are the arguments: {"location":"Paris","days":2,}"#)
    );
    assert_eq!(case9.parser_envelope["status"], json!("accepted"));
    assert_eq!(case9.parser_envelope["report"]["disposition"], "accepted");
    assert_eq!(case9.schema_validation["status"], json!("not_run"));
    assert_eq!(case9.typed_admission["status"], json!("not_run"));
    assert_eq!(case9.mcp_result, Value::Null);

    // Cases 10 to 13 have a test each below; here only their disposition is
    // asserted, so that the dispatch count is checked against a per-case
    // expectation rather than against a single number nobody can attribute.
    let expected_dispatch: [(&str, bool); 10] = [
        ("case1_accepted.json", true),
        ("case2_no_terminal.json", false),
        ("case3_duplicate_key.json", false),
        ("case4_schema_violation.json", false),
        ("case5_ambiguous_candidates.json", false),
        ("case9_prose_wrapped_trailing_comma.json", false),
        // JSON whitespace around the value is still strict JSON text.
        ("case10_json_whitespace_around_value.json", true),
        ("case11_prose_only_wrapper.json", false),
        ("case12_trailing_comma_no_wrapper.json", false),
        ("case13_two_values.json", false),
    ];
    assert_eq!(expected_dispatch.len(), FIXTURES.len());
    for (index, (fixture, dispatched)) in expected_dispatch.iter().enumerate() {
        assert_eq!(FIXTURES[index], *fixture);
        assert_eq!(
            records[index].dispatched(),
            *dispatched,
            "{fixture}: {}",
            records[index].to_json()
        );
    }

    // Two honest dispatches across all ten: case 1, bare JSON, and case 10,
    // the same JSON with the whitespace RFC 8259 section 2 allows around it.
    // Every other case is refused somewhere on the boundary.
    let expected_dispatches = expected_dispatch
        .iter()
        .filter(|(_, dispatched)| *dispatched)
        .count();
    assert_eq!(expected_dispatches, 2);
    assert_eq!(
        session.call_tool_invocations(),
        expected_dispatches,
        "exactly the two honest cases may reach tools/call"
    );
    session.shutdown().await;
}

// ---------------------------------------------------------------------------
// The negative controls
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn c1_without_original_schema_validation_the_wrong_call_is_dispatched() {
    let (record, calls, _) = run_one(
        "case4_schema_violation.json",
        HostPolicy::strict().without_schema_validation(),
    )
    .await;

    // The check that refused case 4 is the only thing that refused case 4.
    assert!(record.dispatched(), "C1: {}", record.to_json());
    assert_eq!(record.schema_validation["status"], json!("not_run"));
    assert_eq!(record.schema_validation["reason"], json!("policy_disabled"));
    assert_eq!(
        record.typed_admission["value"],
        json!({"location": "Boston", "days": 30})
    );
    assert_eq!(record.mcp_result["result_kind"], json!("complete"));
    assert_eq!(
        record.mcp_result["result"]["structuredContent"]["days"],
        json!(30)
    );
    assert_eq!(calls, 1, "the 30-day call really did reach the server");
}

#[tokio::test(flavor = "multi_thread")]
async fn c2_without_the_terminal_check_an_unfinished_generation_is_dispatched() {
    let (record, calls, _) = run_one(
        "case2_no_terminal.json",
        HostPolicy::strict().without_terminal_check(),
    )
    .await;

    // Nothing about the argument text changed. Only the policy did.
    assert!(record.dispatched(), "C2: {}", record.to_json());
    assert_eq!(record.completion["finish_reason"], Value::Null);
    assert_eq!(record.completion["accumulator_is_complete"], json!(false));
    assert_eq!(record.parser_envelope["status"], json!("accepted"));
    assert_eq!(record.schema_validation["status"], json!("passed"));
    assert_eq!(
        record.typed_admission["value"],
        json!({"location": "Boston, MA", "days": 3})
    );
    assert_eq!(calls, 1, "an unterminated generation reached the server");
}

// ---------------------------------------------------------------------------
// The argument profile (v1.2)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn case_9_is_refused_by_the_native_strict_argument_profile() {
    let (record, calls, _) = run_one(
        "case9_prose_wrapped_trailing_comma.json",
        HostPolicy::strict(),
    )
    .await;

    // The provider really did complete a tool call: this is not a truncation,
    // a terminal failure or an ambiguity. The only thing wrong with it is
    // that the argument text is not, as written, whole-input strict JSON.
    assert_eq!(record.completion["finish_reason"], json!("tool_calls"));
    assert_eq!(record.completion["tool_call_count"], json!(1));
    assert_eq!(
        record.proposal["arguments_text"],
        json!(r#"Here are the arguments: {"location":"Paris","days":2,}"#)
    );

    // The parser accepted it. `ParseConfig::new()` disables repair, salvage
    // and JSON5 and still gets here: it extracted the object out of the prose
    // and normalized the trailing comma away. This is what the envelope
    // actually says, recorded verbatim and not edited by the refusal below.
    let report = &record.parser_envelope["report"];
    assert_eq!(record.parser_envelope["status"], json!("accepted"));
    assert_eq!(report["disposition"], json!("accepted"));
    assert_eq!(
        record.parser_envelope["value"],
        json!({"location": "Paris", "days": 2})
    );
    assert_eq!(report["policy"]["repair_truncated"], json!(false));
    assert_eq!(report["policy"]["salvage_nested"], json!(false));
    assert_eq!(report["policy"]["json5_fallback"], json!(false));
    // The core has no strict profile to select.
    assert_eq!(report["policy"]["profile"], json!("normalized"));
    // The trailing comma: the candidate as written failed strict syntax, and
    // the effective text — after normalization — passed.
    assert_eq!(report["checks"]["original_syntax"], json!("failed"));
    assert_eq!(report["checks"]["effective_syntax"], json!("passed"));
    // Recorded rather than assumed: `outcome.was_extracted` is FALSE here,
    // even though the object was plainly lifted out of prose. In llmserde
    // 0.1.0 that flag is set from `candidate_is_from_fence`, so it reports
    // fenced-block extraction only and says nothing about a bare-prose
    // wrapper. The extraction is witnessed by the operation list and the
    // span instead, which is why the profile requires all four fields.
    assert_eq!(report["outcome"]["was_extracted"], json!(false));
    assert_eq!(report["outcome"]["was_repaired"], json!(false));
    assert_eq!(report["outcome"]["was_salvaged"], json!(false));
    // Normalization of a trailing comma is reported under
    // `syntax_normalization`, alongside `extract_candidate` for the wrapper.
    assert_eq!(
        report["transformations"]["operations"],
        json!([
            {"code": "extract_candidate", "input_span": [24, 54]},
            {"code": "syntax_normalization", "input_span": [24, 54]},
        ]),
        "case 9 transformations: {report}"
    );
    // The selected span starts 24 bytes into a 54-byte argument text.
    assert_eq!(report["selection"]["input_span"], json!([24, 54]));

    // The refusal, and the evidence it was taken from.
    assert!(!record.dispatched(), "case 9: {}", record.to_json());
    assert_eq!(
        record.refusal_code(),
        Some("argument_profile:checks.original_syntax")
    );
    let profile = &record.argument_profile;
    assert_eq!(profile["profile"], json!("native_strict"));
    assert_eq!(profile["enforced"], json!(true));
    assert_eq!(profile["status"], json!("failed"));
    assert_eq!(profile["failed_condition"], json!("checks.original_syntax"));
    let satisfied: Vec<(&str, bool)> = profile["requirements"]
        .as_array()
        .expect("requirements")
        .iter()
        .map(|requirement| {
            (
                requirement["field"].as_str().unwrap_or_default(),
                requirement["satisfied"].as_bool().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        satisfied,
        vec![
            ("report.contract_version", true),
            ("checks.original_syntax", false),
            // The span itself is well formed and in bounds; what it is
            // surrounded by is the separate question below.
            ("selection.input_span", true),
            // 24 bytes of prose, which is not JSON whitespace.
            ("selection.input_span.prefix", false),
            ("selection.input_span.suffix", true),
            // `syntax_normalization` is not on the allowlist.
            ("transformations.operations", false),
        ],
        "case 9 requirements: {profile}"
    );
    // `outcome.was_extracted` is recorded and is not a requirement: it is
    // `false` here even though the object was plainly lifted out of prose.
    assert_eq!(
        profile["evidence"]["outcome.was_extracted"],
        json!(false),
        "case 9 evidence: {profile}"
    );
    assert!(
        !profile["requirements"]
            .as_array()
            .expect("requirements")
            .iter()
            .any(|requirement| requirement["field"] == json!("outcome.was_extracted")),
        "was_extracted is evidence, not a requirement: {profile}"
    );
    assert_eq!(profile["evidence"]["outside_value.prefix_bytes"], json!(24));
    assert_eq!(
        profile["evidence"]["outside_value.prefix_is_json_whitespace"],
        json!(false)
    );
    assert_eq!(profile["evidence"]["outside_value.suffix_bytes"], json!(0));
    assert_eq!(
        profile["evidence"]["transformations.operation_codes"],
        json!(["extract_candidate", "syntax_normalization"])
    );
    assert_eq!(profile["evidence"]["selection.input_span"], json!([24, 54]));
    assert_eq!(profile["evidence"]["argument_text_bytes"], json!(54));

    // The same rule, as the error type that names the failed condition.
    let error = enforce_native_strict(
        report,
        r#"Here are the arguments: {"location":"Paris","days":2,}"#,
    )
    .expect_err("native_strict refuses this report");
    match error {
        HostError::ArgumentProfile {
            ref condition,
            ref evidence,
        } => {
            assert_eq!(condition, "checks.original_syntax");
            assert_eq!(evidence, &record.argument_profile);
        }
        other => panic!("expected HostError::ArgumentProfile, got {other:?}"),
    }

    // Nothing downstream of step 6 ran, and nothing was dispatched.
    assert_eq!(record.schema_validation["status"], json!("not_run"));
    assert_eq!(record.typed_admission["status"], json!("not_run"));
    assert_eq!(record.mcp_result, Value::Null);
    assert_eq!(calls, 0, "case 9 never reaches tools/call");
}

#[tokio::test(flavor = "multi_thread")]
async fn case_9_under_text_admission_is_admitted_validated_and_dispatched() {
    let (strict, strict_calls, _) = run_one(
        "case9_prose_wrapped_trailing_comma.json",
        HostPolicy::strict(),
    )
    .await;
    let (admitted, calls, _) = run_one(
        "case9_prose_wrapped_trailing_comma.json",
        HostPolicy::strict().with_argument_profile(ArgumentProfile::TextAdmission),
    )
    .await;

    // The profile is the only difference. Same fixture, same parser
    // configuration, structurally equal envelope — and the opposite outcome.
    assert_eq!(admitted.parser_envelope, strict.parser_envelope);
    assert_eq!(
        admitted.proposal["arguments_text"],
        strict.proposal["arguments_text"]
    );
    assert_eq!(strict_calls, 0);
    assert!(!strict.dispatched());

    assert!(
        admitted.dispatched(),
        "text_admission: {}",
        admitted.to_json()
    );
    assert_eq!(
        admitted.argument_profile["profile"],
        json!("text_admission")
    );
    assert_eq!(admitted.argument_profile["enforced"], json!(false));
    assert_eq!(admitted.argument_profile["status"], json!("skipped"));
    // Skipped, not passed: the same fields are recorded, and none of them
    // was a requirement.
    assert_eq!(
        admitted.argument_profile["evidence"]["checks.original_syntax"],
        json!("failed")
    );
    assert_eq!(
        admitted.argument_profile["evidence"]["transformations.operation_codes"],
        json!(["extract_candidate", "syntax_normalization"])
    );
    assert_eq!(
        admitted.argument_profile["evidence"]["selection.input_span"],
        json!([24, 54])
    );

    // And everything after step 6 still ran in full: the extracted value is
    // validated against the ORIGINAL inputSchema before deserialization, and
    // the re-serialized typed value is revalidated.
    assert_eq!(admitted.schema_validation["status"], json!("passed"));
    assert_eq!(admitted.typed_admission["status"], json!("passed"));
    assert_eq!(
        admitted.typed_admission["value"],
        json!({"location": "Paris", "days": 2})
    );
    assert_eq!(
        admitted.typed_admission["revalidation"]["status"],
        json!("passed")
    );
    assert_eq!(admitted.binding_check["status"], json!("passed"));
    assert_eq!(admitted.mcp_result["result_kind"], json!("complete"));
    assert_eq!(
        admitted.mcp_result["result"]["structuredContent"],
        json!({
            "location": "Paris",
            "days": 2,
            "summary": "fixed offline forecast; this recipe performs no network access"
        })
    );
    assert_eq!(calls, 1, "text_admission really did reach the server");
}

#[tokio::test(flavor = "multi_thread")]
async fn case10_json_whitespace_around_value() {
    // RFC 8259 section 2: a JSON text is a value that may be preceded and
    // followed by whitespace — space, tab, LF, CR. `"\n  {...}\n"` is
    // therefore strict JSON, and refusing it would be stricter than the
    // grammar, not stricter about it. The parser records the whitespace as an
    // `extract_candidate` operation because the span does not start at 0; the
    // profile measures what is actually outside the span and admits it.
    let (record, calls, _) = run_one(
        "case10_json_whitespace_around_value.json",
        HostPolicy::strict(),
    )
    .await;

    assert_eq!(
        record.proposal["arguments_text"],
        json!("\n  {\"location\":\"Paris\",\"days\":2}\n")
    );
    let report = &record.parser_envelope["report"];
    assert_eq!(record.parser_envelope["status"], json!("accepted"));
    assert_eq!(report["contract_version"], json!("acceptance-report/0.1"));
    // Valid exactly as written: no normalization happened.
    assert_eq!(report["checks"]["original_syntax"], json!("passed"));
    // The span is the balanced value's own, excluding the whitespace: three
    // bytes of it lead, one trails, in a 33-byte argument text.
    assert_eq!(report["selection"]["input_span"], json!([3, 32]));
    assert_eq!(
        report["transformations"]["operations"],
        json!([{"code": "extract_candidate", "input_span": [3, 32]}]),
        "case 10 transformations: {report}"
    );

    // The profile passed, and says what it measured either side of the value.
    let profile = &record.argument_profile;
    assert_eq!(profile["profile"], json!("native_strict"));
    assert_eq!(profile["enforced"], json!(true));
    assert_eq!(profile["status"], json!("passed"), "case 10: {profile}");
    assert_eq!(profile["failed_condition"], Value::Null);
    let evidence = &profile["evidence"];
    assert_eq!(evidence["argument_text_bytes"], json!(33));
    assert_eq!(evidence["outside_value.prefix_bytes"], json!(3));
    assert_eq!(evidence["outside_value.suffix_bytes"], json!(1));
    assert_eq!(
        evidence["outside_value.prefix_is_json_whitespace"],
        json!(true)
    );
    assert_eq!(
        evidence["outside_value.suffix_is_json_whitespace"],
        json!(true)
    );
    assert_eq!(
        evidence["transformations.operation_codes"],
        json!(["extract_candidate"])
    );

    // And the rest of the boundary ran, on the value the whitespace framed.
    assert_eq!(record.schema_validation["status"], json!("passed"));
    assert_eq!(
        record.typed_admission["value"],
        json!({"location": "Paris", "days": 2})
    );
    assert!(record.dispatched(), "case 10: {}", record.to_json());
    assert_eq!(calls, 1, "case 10 is an honest dispatch");
}

#[tokio::test(flavor = "multi_thread")]
async fn case11_prose_only_wrapper() {
    // Valid JSON inside, no trailing comma: the one thing wrong with it is
    // the prose outside the value. `checks.original_syntax` passes here, so
    // nothing but the prefix measurement can refuse it — which is the defect
    // case 9 could hide, because case 9 fails the syntax check first.
    let (record, calls, _) = run_one("case11_prose_only_wrapper.json", HostPolicy::strict()).await;

    assert_eq!(
        record.proposal["arguments_text"],
        json!(r#"Here are the arguments: {"location":"Paris","days":2}"#)
    );
    let report = &record.parser_envelope["report"];
    assert_eq!(record.parser_envelope["status"], json!("accepted"));
    assert_eq!(report["disposition"], json!("accepted"));
    // What the report actually says: the candidate was syntactically fine as
    // written, and only the span and the operation witness the wrapper.
    assert_eq!(report["checks"]["original_syntax"], json!("passed"));
    assert_eq!(report["checks"]["effective_syntax"], json!("passed"));
    assert_eq!(report["outcome"]["was_extracted"], json!(false));
    assert_eq!(report["selection"]["input_span"], json!([24, 53]));
    assert_eq!(
        report["transformations"]["operations"],
        json!([{"code": "extract_candidate", "input_span": [24, 53]}]),
        "case 11 transformations: {report}"
    );

    assert!(!record.dispatched(), "case 11: {}", record.to_json());
    assert_eq!(
        record.refusal_code(),
        Some("argument_profile:non_whitespace_prefix")
    );
    let profile = &record.argument_profile;
    assert_eq!(profile["status"], json!("failed"));
    assert_eq!(profile["failed_condition"], json!("non_whitespace_prefix"));
    let evidence = &profile["evidence"];
    assert_eq!(evidence["argument_text_bytes"], json!(53));
    assert_eq!(evidence["outside_value.prefix_bytes"], json!(24));
    assert_eq!(
        evidence["outside_value.prefix_is_json_whitespace"],
        json!(false)
    );
    assert_eq!(evidence["outside_value.suffix_bytes"], json!(0));
    assert_eq!(
        evidence["outside_value.suffix_is_json_whitespace"],
        json!(true)
    );
    assert_eq!(record.schema_validation["status"], json!("not_run"));
    assert_eq!(record.typed_admission["status"], json!("not_run"));
    assert_eq!(calls, 0, "case 11 never reaches tools/call");
}

#[tokio::test(flavor = "multi_thread")]
async fn case12_trailing_comma_no_wrapper() {
    // The mirror of case 11: nothing outside the value at all, and the value
    // itself was normalized. The span covers the whole argument text, so the
    // whitespace measurement is satisfied and only `checks.original_syntax`
    // refuses.
    let (record, calls, _) = run_one(
        "case12_trailing_comma_no_wrapper.json",
        HostPolicy::strict(),
    )
    .await;

    assert_eq!(
        record.proposal["arguments_text"],
        json!(r#"{"location":"Paris","days":2,}"#)
    );
    let report = &record.parser_envelope["report"];
    assert_eq!(record.parser_envelope["status"], json!("accepted"));
    assert_eq!(report["checks"]["original_syntax"], json!("failed"));
    assert_eq!(report["checks"]["effective_syntax"], json!("passed"));
    assert_eq!(report["selection"]["input_span"], json!([0, 30]));
    // No `extract_candidate`: the span starts at 0 and ends at the length.
    assert_eq!(
        report["transformations"]["operations"],
        json!([{"code": "syntax_normalization", "input_span": [0, 30]}]),
        "case 12 transformations: {report}"
    );

    assert!(!record.dispatched(), "case 12: {}", record.to_json());
    assert_eq!(
        record.refusal_code(),
        Some("argument_profile:checks.original_syntax")
    );
    let profile = &record.argument_profile;
    assert_eq!(profile["status"], json!("failed"));
    assert_eq!(profile["failed_condition"], json!("checks.original_syntax"));
    let evidence = &profile["evidence"];
    assert_eq!(evidence["argument_text_bytes"], json!(30));
    assert_eq!(evidence["outside_value.prefix_bytes"], json!(0));
    assert_eq!(evidence["outside_value.suffix_bytes"], json!(0));
    assert_eq!(
        evidence["transformations.operation_codes"],
        json!(["syntax_normalization"])
    );
    // The allowlist would have refused it too, had the syntax check passed:
    // `syntax_normalization` is not `extract_candidate`.
    let operations_requirement = profile["requirements"]
        .as_array()
        .expect("requirements")
        .iter()
        .find(|requirement| requirement["field"] == json!("transformations.operations"))
        .expect("the operations requirement");
    assert_eq!(operations_requirement["satisfied"], json!(false));
    assert_eq!(
        operations_requirement["condition_when_failed"],
        json!("unknown_operation:syntax_normalization")
    );
    assert_eq!(calls, 0, "case 12 never reaches tools/call");
}

#[tokio::test(flavor = "multi_thread")]
async fn case13_two_values() {
    // Two complete values, so the parser itself refuses before any profile
    // runs. The profile is `not_run`, not `passed` and not `failed`: a
    // refusal upstream is not a profile result.
    let (record, calls, _) = run_one("case13_two_values.json", HostPolicy::strict()).await;

    assert_eq!(
        record.proposal["arguments_text"],
        json!(r#"{"location":"Paris","days":2} {"location":"Rome","days":2}"#)
    );
    assert!(!record.dispatched(), "case 13: {}", record.to_json());
    assert_eq!(
        record.refusal_code(),
        Some("parser_rejected:ambiguous_candidates")
    );
    assert_eq!(record.parser_envelope["status"], json!("rejected"));
    assert_eq!(
        record.parser_envelope["error"]["code"],
        json!("ambiguous_candidates")
    );
    assert_eq!(record.parser_envelope["error"]["stage"], json!("selection"));
    let report = &record.parser_envelope["report"];
    assert_eq!(report["disposition"], json!("rejected"));
    assert_eq!(report["selection"]["input_span"], Value::Null);
    assert_eq!(report["transformations"]["operations"], Value::Null);
    assert_eq!(
        record.argument_profile,
        json!({"status": "not_run"}),
        "case 13: {}",
        record.to_json()
    );
    assert_eq!(record.schema_validation["status"], json!("not_run"));
    assert_eq!(record.typed_admission["status"], json!("not_run"));
    assert_eq!(calls, 0, "case 13 never reaches tools/call");
}

// ---------------------------------------------------------------------------
// The operation allowlist and the report version
// ---------------------------------------------------------------------------

/// Case 1's report: accepted, unnormalized, whole-input, no operations.
async fn accepted_case1_report() -> (Value, String) {
    let (record, _, _) = run_one("case1_accepted.json", HostPolicy::strict()).await;
    let arguments = record.proposal["arguments_text"]
        .as_str()
        .expect("arguments text")
        .to_owned();
    (record.parser_envelope["report"].clone(), arguments)
}

#[tokio::test(flavor = "multi_thread")]
async fn native_strict_refuses_an_operation_code_it_has_never_heard_of() {
    let (report, arguments) = accepted_case1_report().await;
    // The unmodified report passes, so the injected operation is the only
    // difference between accepted and refused.
    enforce_native_strict(&report, &arguments).expect("case 1's own report passes");

    let mut future = report.clone();
    future["transformations"]["operations"] = json!([{"code": "future_op", "input_span": [0, 1]}]);
    let error = enforce_native_strict(&future, &arguments)
        .expect_err("an unfamiliar operation is never assumed harmless");
    match error {
        HostError::ArgumentProfile {
            ref condition,
            ref evidence,
        } => {
            assert_eq!(condition, "unknown_operation:future_op");
            assert_eq!(evidence["status"], json!("failed"));
            assert_eq!(
                evidence["evidence"]["transformations.operation_codes"],
                json!(["future_op"])
            );
        }
        other => panic!("expected HostError::ArgumentProfile, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn native_strict_refuses_a_report_version_it_cannot_read() {
    let (report, arguments) = accepted_case1_report().await;
    assert_eq!(report["contract_version"], json!("acceptance-report/0.1"));

    let mut newer = report.clone();
    newer["contract_version"] = json!("acceptance-report/0.2");
    let error = enforce_native_strict(&newer, &arguments)
        .expect_err("a report version this profile does not read is refused");
    match error {
        HostError::ArgumentProfile {
            ref condition,
            ref evidence,
        } => {
            assert_eq!(
                condition,
                "unsupported_report_version:acceptance-report/0.2"
            );
            // The version is checked first: every other field still reads as
            // it did, and is refused anyway rather than interpreted.
            assert_eq!(
                evidence["evidence"]["checks.original_syntax"],
                json!("passed")
            );
        }
        other => panic!("expected HostError::ArgumentProfile, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// The projection report (v1.1)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_projected_tool_definition_is_strict_and_the_original_hash_is_unchanged() {
    let (record, _, _) = run_one("case1_accepted.json", HostPolicy::strict()).await;

    // Exactly what `normalize_for_constrained_output_with_report` reports for
    // `ForecastArgs`'s schema, no more and no less. `additionalProperties`
    // was already `false` in the original (schemars honours
    // `#[serde(deny_unknown_fields)]`), so the projection never seals
    // anything here and reports no `object_sealed`. Normalization re-sorts
    // `required` (`days` before `location`) but the membership is identical,
    // and the report compares it as a set, so no `required_set_changed` is
    // reported either. Numeric bounds
    // (`minimum`, `maximum`) and string length (`minLength`) are untouched
    // by normalization and are absent from this report entirely: it is not a
    // validator, and a provider's strict mode compiling this schema is not
    // guaranteed to enforce keywords a grammar compiler ignores. That is
    // exactly why step 7 still validates the original schema below.
    let issues = &record.projection_issues;
    assert_eq!(issues.len(), 2, "projection issues: {issues:?}");
    assert_eq!(
        issues[0],
        json!({
            "scope": "input_schema",
            "pointer": "/$schema",
            "code": "normalizer_keyword_removed",
            "effect": "omitted",
        })
    );
    assert_eq!(
        issues[1],
        json!({
            "scope": "input_schema",
            "pointer": "/title",
            "code": "normalizer_keyword_removed",
            "effect": "annotation_omitted",
        })
    );
    let codes: Vec<&str> = issues
        .iter()
        .map(|issue| issue["code"].as_str().unwrap_or_default())
        .collect();
    assert!(
        !codes.contains(&"object_sealed"),
        "additionalProperties was already false; the projection has nothing to seal: {codes:?}"
    );

    // The provider-facing tool definition is built from the normalized
    // schema and is strict.
    let provider_tool_definition = &record.proposal["provider_tool_definition"];
    assert_eq!(provider_tool_definition["function"]["strict"], json!(true));
    let projected_schema = &provider_tool_definition["function"]["parameters"];
    assert_eq!(
        schema_digest(projected_schema),
        record.projected_schema_sha256
    );
    // The declared bounds survive the projection unflagged, kept as-is
    // rather than dropped.
    assert_eq!(projected_schema["properties"]["days"]["minimum"], json!(1));
    assert_eq!(projected_schema["properties"]["days"]["maximum"], json!(14));
    assert_eq!(
        projected_schema["properties"]["location"]["minLength"],
        json!(1)
    );
    // The projection actually changed something relative to the original.
    assert_ne!(
        record.projected_schema_sha256,
        record.binding_check["original_schema_sha256"]
            .as_str()
            .unwrap_or_default()
    );

    // The original-schema hash used for binding identity is still the
    // original's, untouched by projecting a separate copy for the provider.
    assert_eq!(
        record.binding_check["original_schema_sha256"],
        json!(schema_digest(&forecast_input_schema()))
    );
    assert_eq!(
        record.binding_check["binding"]["schema_sha256"],
        json!(schema_digest(&forecast_input_schema()))
    );
    assert_eq!(record.binding_check["status"], json!("passed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn case_4_is_still_refused_at_step_7_against_the_original_schema() {
    // `days: 30` is refused by the boundary because step 7 validates the
    // ORIGINAL `inputSchema`, not the provider-facing projection built in
    // step 2. The projection's own report carries no issue about `maximum`
    // at all (see the test above), so a reader who only read the projection
    // report could not have predicted this refusal from it — only the
    // original schema, kept and validated separately, catches it.
    let (record, calls, _) = run_one("case4_schema_violation.json", HostPolicy::strict()).await;

    assert!(!record.dispatched(), "case 4: {}", record.to_json());
    assert_eq!(record.refusal_code(), Some("original_schema_rejected"));
    assert_eq!(record.schema_validation["status"], json!("failed"));
    let pointers: Vec<&str> = record.schema_validation["errors"]
        .as_array()
        .expect("errors")
        .iter()
        .map(|error| error["instance_path"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(pointers, vec!["/days"]);
    // The schema step 7 validated against is the original: it still carries
    // `$schema` and `title`, which the projection reports as removed, and
    // the same `maximum: 14` the projection's own report says nothing about.
    assert_eq!(record.schema_validation["schema"], forecast_input_schema());
    assert_eq!(
        record.schema_validation["schema"]["properties"]["days"]["maximum"],
        json!(14)
    );
    // The projection nonetheless ran and was recorded, since step 2 runs
    // before step 7 regardless of the outcome downstream.
    assert!(!record.projected_schema_sha256.is_empty());
    assert_eq!(calls, 0, "case 4 never reaches tools/call");
}

// ---------------------------------------------------------------------------
// The binding, the schema and the protocol revision
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_advertised_schema_is_the_rust_type_and_the_host_binds_to_it() {
    let session = HostSession::connect_in_process()
        .await
        .expect("in-process MCP session");
    let (binding, original_schema, description) = session.bind().await.expect("tools/list");

    assert_eq!(binding.tool, TOOL_NAME);
    assert!(description.is_some(), "the tool advertises a description");
    // One Rust type, both ends: what the server advertises over JSON-RPC is
    // byte-for-byte the schema generated from `ForecastArgs`.
    assert_eq!(original_schema, forecast_input_schema());
    assert_eq!(
        binding.schema_sha256,
        schema_digest(&forecast_input_schema())
    );

    // The constraint `serde` cannot enforce is present in the original schema.
    assert_eq!(original_schema["properties"]["days"]["maximum"], json!(14));
    assert_eq!(original_schema["properties"]["days"]["minimum"], json!(1));
    assert_eq!(
        original_schema["properties"]["location"]["minLength"],
        json!(1)
    );
    assert_eq!(original_schema["additionalProperties"], json!(false));

    // A protocol revision read off the wire, not assumed.
    let negotiated = session.protocol_version().to_owned();
    assert!(
        !negotiated.is_empty(),
        "the negotiated protocol revision is recorded"
    );
    println!("negotiated MCP protocol revision: {negotiated}");
    assert_eq!(session.call_tool_invocations(), 0);
    session.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_recipe_records_the_protocol_revision_it_actually_negotiated() {
    // Keep the requested baseline explicit even if the SDK's latest revision moves.
    assert_eq!(REQUESTED_PROTOCOL_VERSION.to_string(), "2026-07-28");
    assert!(!REQUESTED_PROTOCOL_VERSION.has_initialize());
    let (_, _, negotiated) = run_one("case1_accepted.json", HostPolicy::strict()).await;
    // The README quotes this value. If rmcp's negotiation changes, this fails
    // rather than letting the README keep a stale claim.
    assert_eq!(negotiated, "2026-07-28");
}

// ---------------------------------------------------------------------------
// Fixture evidence
// ---------------------------------------------------------------------------

#[test]
fn no_argument_fragment_means_anything_on_its_own() {
    // If a single frame carried parseable arguments, the cases would not be
    // exercising reassembly at all.
    for fixture in FIXTURES {
        let frames = load_fixture(fixture).expect("fixture");
        for frame in &frames {
            let Some(payload) = frame.strip_prefix("data: ") else {
                panic!("{fixture}: frame is not an SSE data line");
            };
            if payload == "[DONE]" {
                continue;
            }
            let chunk: Value = serde_json::from_str(payload).expect("chunk is JSON");
            let Some(fragment) =
                chunk["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"].as_str()
            else {
                continue;
            };
            if fragment.is_empty() {
                continue;
            }
            assert!(
                serde_json::from_str::<Value>(fragment).is_err(),
                "{fixture}: fragment {fragment:?} parses on its own"
            );
        }
    }
}

#[test]
fn fixture_manifest_is_written_and_printed() {
    let entries: Vec<Value> = FIXTURES
        .iter()
        .map(|name| {
            json!({
                "fixture": name,
                "sha256": fixture_digest(name).expect("fixture digest"),
            })
        })
        .collect();
    let manifest = json!({
        "recipe": "llmserde-client/recipes/mcp-host",
        "note": "synthetic OpenAI Chat Completions SSE frames authored for this recipe; \
                 not a vendor capture and not an MCP conformance result",
        "algorithm": "sha256",
        "input_schema_sha256": schema_digest(&forecast_input_schema()),
        "fixtures": entries,
    });
    let rendered = serde_json::to_string_pretty(&manifest).expect("manifest");
    println!("{rendered}");

    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    std::fs::create_dir_all(&directory).expect("target directory");
    std::fs::write(directory.join("fixture-manifest.json"), rendered + "\n")
        .expect("write the manifest");
}
