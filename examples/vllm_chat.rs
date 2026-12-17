//! vLLM endpoint configuration over the shared Chat transport and vLLM codec.
//! The acceptance policy below belongs to this example, not the client API.
//! Unit tests use project-authored loopback responses, never a model server.
use llmserde::{parse_with_report, ParseConfig};
use llmserde_client::types::{
    ChatRequest, ChatResponse, Content, FinishReason, JsonSchemaSpec, Message, ResponseFormat, Role,
};
use llmserde_client::{vllm_config, ClientError, ProviderClient, VllmClient};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

// Deployment settings are the only vLLM-specific part of this example.
fn client(base_url: &str, api_key: Option<String>) -> Result<VllmClient, ClientError> {
    let mut config = vllm_config(base_url);
    if let Some(key) = api_key.filter(|key| !key.is_empty()) {
        config = config.with_api_key(key);
    }
    VllmClient::new(config)
}

fn original_schema() -> Value {
    json!({"type":"object", "properties":{
        "location":{"type":"string","minLength":1},
        "days":{"type":"integer","minimum":1,"maximum":14}},
        "required":["location","days"],"additionalProperties":false})
}

fn request(model: &str, original: &Value) -> ChatRequest {
    ChatRequest {
        model: model.to_owned(),
        messages: vec![Message {
            role: Role::User,
            content: Content::Text(
                "Return forecast request JSON for Boston, MA over three days: location and days."
                    .into(),
            ),
            ..Default::default()
        }],
        response_format: Some(ResponseFormat::JsonSchema {
            json_schema: JsonSchemaSpec {
                name: "forecast_args".into(),
                description: None,
                schema: original.clone(), // No projection or normalization in this example.
                strict: true,
            },
        }),
        ..Default::default()
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ForecastArgs {
    location: String,
    days: u8,
}

// This application accepts one completed assistant text response. Tool calls
// stay recorded data for a separate host boundary, never actions here.
fn inspect(response: &ChatResponse, original: &Value) -> Value {
    let mut record = json!({
        "response": response,
        // `raw` is skipped by ChatResponse's serializer; retain it explicitly.
        "provider_response_json": response.raw,
        "completion": "not_accepted", "parser": null,
        "original_schema": original,
        "schema_validation": {"status":"not_run", "validator":"jsonschema/0.49.9",
            "dialect":"https://json-schema.org/draft/2020-12/schema", "format_assertion":false},
        "typed_object": null, "dispatch_value_validation":"not_run",
        "application_decision":"rejected_completion"
    });
    let [choice] = response.choices.as_slice() else {
        return record;
    };
    if choice.finish_reason != Some(FinishReason::Stop)
        || choice.message.role != Role::Assistant
        || !choice.message.tool_calls.is_empty()
        || choice
            .message
            .extra
            .get("refusal")
            .is_some_and(|value| !value.is_null())
    {
        return record;
    }
    let Content::Text(text) = &choice.message.content else {
        return record;
    };
    record["completion"] = json!("accepted_text");
    let parsed = match parse_with_report::<Value>(text, ParseConfig::new()) {
        Ok(parsed) => parsed,
        Err(rejected) => {
            record["parser"] = serde_json::to_value(rejected).unwrap();
            record["application_decision"] = json!("rejected_parsing");
            return record;
        }
    };
    record["parser"] = serde_json::to_value(&parsed).unwrap();
    if parsed.report.disposition != "accepted" {
        record["application_decision"] = json!("rejected_recovery");
        return record;
    }
    // This bounded, authored schema has no external references. The validator
    // is an existing dev dependency; no validator enters the client library.
    let validator = jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .should_validate_formats(false)
        .build(original)
        .expect("the example's authored schema is valid");
    let errors: Vec<_> = validator
        .iter_errors(&parsed.value)
        .map(|error| error.instance_path().to_string())
        .collect();
    if !errors.is_empty() {
        record["schema_validation"]["status"] = json!("failed");
        record["schema_validation"]["instance_paths"] = json!(errors);
        record["application_decision"] = json!("rejected_schema");
        return record;
    }
    record["schema_validation"]["status"] = json!("passed");
    let args: ForecastArgs = match serde_json::from_value(parsed.value) {
        Ok(args) => args,
        Err(_) => {
            record["application_decision"] = json!("rejected_type");
            return record;
        }
    };
    let object = serde_json::to_value(args).unwrap();
    if !validator.is_valid(&object) {
        record["dispatch_value_validation"] = json!("failed");
        record["application_decision"] = json!("rejected_converted_object");
        return record;
    }
    record["typed_object"] = object;
    record["dispatch_value_validation"] = json!("passed");
    record["application_decision"] = json!("accepted_object_no_dispatch");
    record
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let base_url = std::env::var("VLLM_BASE_URL")?;
    let model = std::env::var("VLLM_MODEL")?;
    let client = client(&base_url, std::env::var("VLLM_API_KEY").ok())?;
    let original = original_schema();
    let response = client.chat(&request(&model, &original)).await?;
    let record = inspect(&response, &original);
    println!("{}", serde_json::to_string_pretty(&record)?);
    if record["application_decision"] != "accepted_object_no_dispatch" {
        return Err("application refused this response; inspect the recorded decision".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod tests {
    use super::*;
    use common::{json_response, sse_response, TestServer};
    use llmserde_client::convert::{
        FromProviderResponse, FromProviderStreamEvent, IntoProviderRequest,
    };
    use llmserde_client::providers::vllm::Vllm;
    use llmserde_client::stream::StreamAccumulator;

    // Test-only assembly of known text/tool/refusal fields. The runnable
    // example is non-streaming; this helper is not a complete capture API.
    async fn stream_response(
        client: &VllmClient,
        request: &ChatRequest,
    ) -> Result<ChatResponse, ClientError> {
        let mut stream = client.chat_stream(request).await?;
        let mut accumulated = StreamAccumulator::new();
        while let Some(chunk) = stream.recv().await {
            accumulated.push(&chunk?);
        }
        Ok(accumulated.finish())
    }

    fn reply(text: &str, finish: Value, refusal: Value) -> Value {
        json!({"id":"synthetic-vllm", "model":"served-model-alias",
            "choices":[{"index":0, "finish_reason":finish,
                "message":{"role":"assistant","content":text,"refusal":refusal}}]})
    }

    #[tokio::test]
    async fn configured_endpoint_model_auth_and_original_schema_reach_the_wire() {
        for key in [None, Some("synthetic-vllm-key".to_owned())] {
            let raw = reply(
                r#"{"location":"Boston, MA","days":3}"#,
                json!("stop"),
                Value::Null,
            );
            let server = TestServer::serve(json_response("200 OK", &raw.to_string())).await;
            let client = client(&format!("{}/v1", server.base_url()), key.clone()).unwrap();
            assert_eq!(client.name(), "vllm");
            assert_eq!(client.wire_surface(), "vllm");
            assert!(!format!("{client:?}").contains("synthetic-vllm-key"));
            let original = original_schema();
            let response = client
                .chat(&request("served-model-alias", &original))
                .await
                .unwrap();
            let sent = server.captured();
            assert_eq!(sent.path(), "/v1/chat/completions");
            let authorization = key.map(|key| format!("Bearer {key}"));
            assert_eq!(sent.header("authorization"), authorization.as_deref());
            assert_eq!(sent.json()["model"], "served-model-alias");
            assert_eq!(sent.json()["stream"], false);
            assert_eq!(
                sent.json()["response_format"]["json_schema"]["schema"],
                original
            );
            let record = inspect(&response, &original);
            assert_eq!(record["provider_response_json"], raw);
            assert_eq!(
                record["typed_object"],
                json!({"location":"Boston, MA","days":3})
            );
            assert_eq!(record["schema_validation"]["status"], "passed");
            assert_eq!(record["dispatch_value_validation"], "passed");
            assert_eq!(record["parser"]["report"]["checks"]["schema"], "not_run");
            assert_eq!(
                record["parser"]["report"]["preservation"]["status"],
                "unknown"
            );
        }
    }

    #[tokio::test]
    async fn original_schema_rejection_retains_the_parser_acceptance() {
        let raw = reply(
            r#"{"location":"Boston, MA","days":30}"#,
            json!("stop"),
            Value::Null,
        );
        let server = TestServer::serve(json_response("200 OK", &raw.to_string())).await;
        let client = client(&format!("{}/v1", server.base_url()), None).unwrap();
        let original = original_schema();
        let response = client
            .chat(&request("served-model-alias", &original))
            .await
            .unwrap();
        let record = inspect(&response, &original);
        assert_eq!(record["application_decision"], "rejected_schema");
        assert_eq!(
            record["schema_validation"]["instance_paths"],
            json!(["/days"])
        );
        assert_eq!(record["parser"]["status"], "accepted");
        assert_eq!(record["typed_object"], Value::Null);
    }

    #[tokio::test]
    async fn refusal_and_unsuccessful_completion_do_not_reach_parsing() {
        for (finish, refusal) in [
            (json!("length"), Value::Null),
            (json!("content_filter"), Value::Null),
            (Value::Null, Value::Null),
            (json!("future_reason"), Value::Null),
            (json!("stop"), json!("declined")),
        ] {
            let raw = reply(r#"{"location":"Boston, MA","days":3}"#, finish, refusal);
            let server = TestServer::serve(json_response("200 OK", &raw.to_string())).await;
            let client = client(&format!("{}/v1", server.base_url()), None).unwrap();
            let original = original_schema();
            let response = client
                .chat(&request("served-model-alias", &original))
                .await
                .unwrap();
            let record = inspect(&response, &original);
            assert_eq!(record["application_decision"], "rejected_completion");
            assert_eq!(record["parser"], Value::Null);
            assert_eq!(record["provider_response_json"], raw);
        }
    }

    #[tokio::test]
    async fn streaming_checks_transport_termination_and_application_completion_separately() {
        for (finish, done, refusal, accepted) in [
            (json!("stop"), true, Value::Null, true),
            (json!("stop"), false, Value::Null, false),
            (Value::Null, true, Value::Null, false),
            (json!("length"), true, Value::Null, false),
            (json!("stop"), true, json!("declined"), false),
        ] {
            let event = json!({"id":"synthetic-vllm","model":"served-model-alias",
                "choices":[{"index":0,"delta":{"role":"assistant","refusal":refusal,
                    "content":"{\"location\":\"Boston, MA\",\"days\":3}"},"finish_reason":finish}]});
            let mut body = format!("data: {event}\n\n");
            if done {
                body.push_str("data: [DONE]\n\n");
            }
            let server = TestServer::serve(sse_response(&[&body])).await;
            let client = client(&format!("{}/v1", server.base_url()), None).unwrap();
            let original = original_schema();
            let response =
                stream_response(&client, &request("served-model-alias", &original)).await;
            assert_eq!(server.captured().json()["stream"], true);
            if !done {
                assert!(matches!(response, Err(ClientError::Stream(_))));
            } else {
                let record = inspect(&response.unwrap(), &original);
                assert_eq!(
                    record["application_decision"] == "accepted_object_no_dispatch",
                    accepted
                );
                assert_eq!(record["provider_response_json"], Value::Null);
            }
        }
    }

    #[tokio::test]
    async fn fragmented_tool_arguments_remain_a_proposal_for_the_host() {
        let first = json!({"id":"synthetic-vllm","model":"served-model-alias","choices":[{
            "index":0,"delta":{"role":"assistant","reasoning":"Plan ","tool_calls":[{"index":0,"id":"call_7",
                "type":"function","function":{"name":"get_forecast","arguments":"{\"location\":\"Bos"}}]},
            "finish_reason":null}]});
        let last = json!({"id":"synthetic-vllm","model":"served-model-alias","choices":[{
            "index":0,"delta":{"reasoning":"forecast","tool_calls":[{"index":0,
                "function":{"arguments":"ton, MA\",\"days\":3}"}}]},"finish_reason":"tool_calls"}]});
        let first = format!("data: {first}\n\n");
        let last = format!("data: {last}\n\ndata: [DONE]\n\n");
        let server = TestServer::serve(sse_response(&[&first, &last])).await;
        let client = client(&format!("{}/v1", server.base_url()), None).unwrap();
        let original = original_schema();
        let request: ChatRequest = serde_json::from_value(json!({"model":"served-model-alias",
            "messages":[{"role":"user","content":"Forecast for Boston, MA over three days"}],
            "tools":[{"type":"function","function":{"name":"get_forecast","strict":true,
                "parameters":original}}],"tool_choice":"required"}))
        .unwrap();
        let response = stream_response(&client, &request).await.unwrap();
        assert_eq!(
            response.choices[0].message.reasoning_content.as_deref(),
            Some("Plan forecast")
        );
        let call = &response.choices[0].message.tool_calls[0];
        assert_eq!(call.id, "call_7");
        assert_eq!(call.function.name, "get_forecast");
        assert_eq!(
            call.function.arguments,
            r#"{"location":"Boston, MA","days":3}"#
        );
        assert_eq!(
            response.choices[0].finish_reason,
            Some(FinishReason::ToolCalls)
        );
        assert_eq!(
            server.captured().json()["tools"][0]["function"]["parameters"],
            original
        );
        let record = inspect(&response, &original);
        assert_eq!(record["application_decision"], "rejected_completion");
        assert_eq!(record["parser"], Value::Null);
        assert_eq!(
            record["response"]["choices"][0]["message"]["tool_calls"][0]["id"],
            "call_7"
        );

        // Continuing a conversation reverses the provider mapping without
        // adding a second reasoning spelling or changing tool identity.
        let mut continuation = request;
        continuation
            .messages
            .push(response.choices[0].message.clone());
        continuation.messages.push(Message {
            role: Role::Tool,
            content: Content::Text("synthetic fixture result; no tool executed".into()),
            tool_call_id: Some("call_7".into()),
            ..Default::default()
        });
        let body = reply("done", json!("stop"), Value::Null);
        let next = TestServer::serve(json_response("200 OK", &body.to_string())).await;
        let next_client = super::client(&format!("{}/v1", next.base_url()), None).unwrap();
        next_client.chat(&continuation).await.unwrap();
        let sent = next.captured().json();
        assert_eq!(sent["messages"][1]["reasoning"], "Plan forecast");
        assert!(sent["messages"][1].get("reasoning_content").is_none());
        assert_eq!(sent["messages"][1]["tool_calls"][0]["id"], "call_7");
        assert_eq!(sent["messages"][2]["tool_call_id"], "call_7");
    }

    #[tokio::test]
    async fn native_legacy_and_conflicting_reasoning_use_the_provider_codec() {
        for fields in [
            json!({"reasoning":"analysis"}),
            json!({"reasoning_content":"analysis"}),
            json!({"reasoning":"analysis","reasoning_content":"analysis"}),
        ] {
            let mut raw = reply(
                r#"{"location":"Boston, MA","days":3}"#,
                json!("stop"),
                Value::Null,
            );
            raw["choices"][0]["message"]
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            let server = TestServer::serve(json_response("200 OK", &raw.to_string())).await;
            let client = client(&format!("{}/v1", server.base_url()), None).unwrap();
            let response = client
                .chat(&request("served-model-alias", &original_schema()))
                .await
                .unwrap();
            assert_eq!(
                response.choices[0].message.reasoning_content.as_deref(),
                Some("analysis")
            );
            assert_eq!(response.raw, Some(raw));
        }
        for fields in [
            json!({"reasoning":"native","reasoning_content":"different"}),
            json!({"reasoning":{"malformed":true}}),
        ] {
            let mut raw = reply("{}", json!("stop"), Value::Null);
            raw["choices"][0]["message"]
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            let server = TestServer::serve(json_response("200 OK", &raw.to_string())).await;
            let client = client(&format!("{}/v1", server.base_url()), None).unwrap();
            let error = client
                .chat(&request("served-model-alias", &original_schema()))
                .await
                .unwrap_err();
            assert!(matches!(error, ClientError::Conversion(_)));
        }
    }

    #[tokio::test]
    async fn server_error_stays_a_transport_error() {
        let server = TestServer::serve(json_response(
            "401 Unauthorized",
            r#"{"error":{"message":"invalid API key","type":"authentication_error"}}"#,
        ))
        .await;
        let client = client(&format!("{}/v1", server.base_url()), None).unwrap();
        let error = client
            .chat(&request("served-model-alias", &original_schema()))
            .await
            .unwrap_err();
        assert_eq!(error.status(), Some(401));
    }

    #[test]
    fn provider_codec_retains_top_level_extensions_but_not_unknown_typed_members() {
        let original = original_schema();
        let mut document = serde_json::to_value(request("served-model-alias", &original)).unwrap();
        document["chat_template_kwargs"] = json!({"enable_thinking":false});
        document["response_format"]["json_schema"]["unknown_envelope_member"] = json!(true);
        document["tools"] = json!([{"type":"function","function":{"name":"get_forecast",
            "parameters":original,"strict":true,"unknown_function_member":true}}]);
        let canonical: ChatRequest = serde_json::from_value(document).unwrap();
        let wire = serde_json::to_value(Vllm::into_provider_request(&canonical).unwrap()).unwrap();
        assert_eq!(
            wire["chat_template_kwargs"],
            json!({"enable_thinking":false})
        );
        assert_eq!(wire["response_format"]["json_schema"]["schema"], original);
        assert!(wire["response_format"]["json_schema"]
            .get("unknown_envelope_member")
            .is_none());
        assert!(wire["tools"][0]["function"]
            .get("unknown_function_member")
            .is_none());
    }

    #[test]
    fn named_provider_codec_maps_reasoning_into_the_existing_accumulator() {
        let mut raw = reply(
            r#"{"location":"Boston, MA","days":3}"#,
            json!("stop"),
            Value::Null,
        );
        raw["choices"][0]["message"]["reasoning"] = json!("synthetic reasoning");
        let decoded = Vllm::from_provider_response(serde_json::from_value(raw).unwrap()).unwrap();
        assert_eq!(
            decoded.choices[0].message.extra["reasoning"],
            "synthetic reasoning"
        );
        assert_eq!(
            decoded.choices[0].message.reasoning_content.as_deref(),
            Some("synthetic reasoning")
        );

        let event = json!({"model":"served-model-alias","choices":[{"index":0,
            "delta":{"reasoning":"synthetic reasoning","refusal":"declined"},"finish_reason":"stop"}]});
        let chunk = Vllm::from_stream_event(serde_json::from_value(event).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            chunk.choices[0].delta.extra["reasoning"],
            "synthetic reasoning"
        );
        assert_eq!(
            chunk.choices[0].delta.reasoning_content.as_deref(),
            Some("synthetic reasoning")
        );
        let mut accumulated = StreamAccumulator::new();
        accumulated.push(&chunk);
        let response = accumulated.finish();
        assert!(response.choices[0].message.extra.get("reasoning").is_none());
        assert_eq!(
            response.choices[0].message.reasoning_content.as_deref(),
            Some("synthetic reasoning")
        );
        assert_eq!(response.choices[0].message.extra["refusal"], "declined");
        assert_eq!(
            inspect(&response, &original_schema())["parser"],
            Value::Null
        );
    }
}
