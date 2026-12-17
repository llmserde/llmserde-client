//! Application-owned composition, not a new client API or authorization policy.
use llmserde::{parse_with_report, CandidateSelection, ParseConfig};
use llmserde_client::responses::{OutputContent, OutputItem, Response, ResponseStatus};
use serde_json::{json, Value};

// This application accepts one completed assistant message with one text part.
// Other output items stay native protocol data: they are never executed here.
fn inspect(response: Response, original_schema: &Value, repair: bool) -> Value {
    let mut evidence = json!({
        "native_response": response,
        "generation": {"status":"not_checked"},
        "parser": null,
        "original_schema_validation": {"status":"not_run", "schema": original_schema,
            "dialect":"https://json-schema.org/draft/2020-12/schema",
            "validator":"jsonschema/0.49.9", "format_assertion":false},
        "application_decision": {"status":"rejected", "code":"generation_not_completed"}
    });
    if response.status != Some(ResponseStatus::Completed)
        || response.error.is_some()
        || response.incomplete_details.is_some()
        || response.refusal().is_some()
    {
        evidence["generation"] =
            json!({"status":"rejected", "policy":"completed_without_refusal_or_error"});
        return evidence;
    }
    evidence["generation"] =
        json!({"status":"passed", "policy":"completed_without_refusal_or_error"});
    let messages: Vec<_> = response
        .output
        .iter()
        .filter_map(|item| match item {
            OutputItem::Message(message) => Some(message),
            _ => None,
        })
        .collect();
    let text = match messages.as_slice() {
        [message]
            if message.status.as_deref() == Some("completed")
                && message.role.as_deref() == Some("assistant") =>
        {
            match message.content.as_slice() {
                [OutputContent::OutputText { text, .. }] => text,
                _ => return reject(evidence, "expected_single_text_part"),
            }
        }
        _ => return reject(evidence, "expected_single_completed_assistant_message"),
    };
    let parsed = match parse_with_report::<Value>(
        text,
        ParseConfig::default()
            .with_candidate_selection(CandidateSelection::RejectAmbiguous)
            .with_repair_truncated(repair)
            .with_salvage_nested(false),
    ) {
        Ok(parsed) => parsed,
        Err(rejection) => {
            evidence["parser"] = serde_json::to_value(rejection).unwrap();
            return reject(evidence, "parser_rejected");
        }
    };
    evidence["parser"] = serde_json::to_value(&parsed).unwrap();
    // A consumer rejection never rewrites the upstream parser disposition.
    if parsed.report.disposition == "recovered" {
        return reject(evidence, "application_refuses_recovery");
    }
    let validator = match jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .should_validate_formats(false)
        .build(original_schema)
    {
        Ok(validator) => validator,
        Err(error) => {
            evidence["original_schema_validation"]["status"] = json!("invalid_schema");
            evidence["original_schema_validation"]["error"] = json!(error.to_string());
            return reject(evidence, "invalid_original_schema");
        }
    };
    let errors: Vec<_> = validator
        .iter_errors(&parsed.value)
        .map(|error| {
            json!({
                "instance_path":error.instance_path().to_string(),
                "schema_path":error.schema_path().to_string(),
                "message":error.to_string()
            })
        })
        .collect();
    if !errors.is_empty() {
        evidence["original_schema_validation"]["status"] = json!("failed");
        evidence["original_schema_validation"]["errors"] = json!(errors);
        return reject(evidence, "original_schema_rejected");
    }
    evidence["original_schema_validation"]["status"] = json!("passed");
    evidence["application_decision"] = json!({"status":"accepted", "scope":"this_example_only"});
    evidence
}

fn reject(mut evidence: Value, code: &str) -> Value {
    evidence["application_decision"] = json!({"status":"rejected", "code":code});
    evidence
}

fn original_schema() -> Value {
    json!({"$schema":"https://json-schema.org/draft/2020-12/schema",
        "type":"object", "properties":{"count":{"type":"integer", "minimum":1, "maximum":3}},
        "required":["count"], "additionalProperties":false})
}

fn synthetic(text: &str) -> Response {
    serde_json::from_value(json!({"id":"resp_offline_synthetic", "status":"completed",
        "output":[{"type":"message", "id":"msg_example", "status":"completed",
            "role":"assistant", "content":[{"type":"output_text","text":text,"annotations":[]}]}],
        "error":null, "incomplete_details":null}))
    .unwrap()
}

fn main() {
    let schema = original_schema();
    let mut incomplete = synthetic(r#"{"count":2}"#);
    incomplete.status = Some(ResponseStatus::Incomplete);
    let evidence = json!({
        "provenance":"offline synthetic integration examples; no model request performed",
        "accepted":inspect(synthetic(r#"{"count":2}"#), &schema, false),
        "generation_rejected":inspect(incomplete, &schema, false),
        "schema_rejected":inspect(synthetic(r#"{"count":9}"#), &schema, false),
        "recovery_refused":inspect(synthetic(r#"{"count":2"#), &schema, true),
        "parser_rejected":inspect(synthetic(r#"{"count":1,"count":2}"#), &schema, false)
    });
    println!("{}", serde_json::to_string_pretty(&evidence).unwrap());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_is_independent_of_valid_json() {
        for status in [
            None,
            Some(ResponseStatus::Incomplete),
            Some(ResponseStatus::Failed),
            Some(ResponseStatus::Cancelled),
            Some(ResponseStatus::Other("future".into())),
        ] {
            let mut response = synthetic(r#"{"count":2}"#);
            response.status = status;
            let expected = serde_json::to_value(&response).unwrap();
            let result = inspect(response, &original_schema(), false);
            assert_eq!(result["native_response"], expected);
            assert_eq!(result["parser"], Value::Null);
            assert_eq!(
                result["application_decision"]["code"],
                "generation_not_completed"
            );
        }
        let mut wire = serde_json::to_value(synthetic(r#"{"count":2}"#)).unwrap();
        wire["output"][0]["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"refusal","refusal":"declined"}));
        assert_eq!(
            inspect(
                serde_json::from_value(wire).unwrap(),
                &original_schema(),
                false
            )["parser"],
            Value::Null
        );
    }

    #[test]
    fn full_parser_envelopes_survive_every_consumer_decision() {
        for (text, repair, code) in [
            (r#"{"count":2}"#, false, None),
            (r#"{"count":9}"#, false, Some("original_schema_rejected")),
            (r#"{"count":2"#, true, Some("application_refuses_recovery")),
            (r#"{"count":1,"count":2}"#, false, Some("parser_rejected")),
            (r#"{"count":1} {"count":2}"#, false, Some("parser_rejected")),
        ] {
            let config = ParseConfig::default()
                .with_candidate_selection(CandidateSelection::RejectAmbiguous)
                .with_repair_truncated(repair)
                .with_salvage_nested(false);
            let expected = match parse_with_report::<Value>(text, config) {
                Ok(value) => serde_json::to_value(value).unwrap(),
                Err(error) => serde_json::to_value(error).unwrap(),
            };
            let result = inspect(synthetic(text), &original_schema(), repair);
            assert_eq!(result["parser"], expected);
            assert_eq!(result["parser"]["report"]["checks"]["schema"], "not_run");
            assert_eq!(
                result["parser"]["report"]["preservation"]["status"],
                "unknown"
            );
            assert_eq!(result["application_decision"]["code"], json!(code));
            if repair {
                assert_eq!(result["parser"]["report"]["disposition"], "recovered");
            }
            if code == Some("original_schema_rejected") {
                assert_eq!(result["original_schema_validation"]["status"], "failed");
                assert_eq!(result["parser"]["status"], "accepted");
            }
        }
    }

    #[test]
    fn competing_messages_are_not_concatenated_and_tools_remain_data() {
        let mut response = synthetic(r#"{"count":2}"#);
        response.output.push(response.output[0].clone());
        assert_eq!(
            inspect(response, &original_schema(), false)["parser"],
            Value::Null
        );
        let mut wire = serde_json::to_value(synthetic(r#"{"count":2}"#)).unwrap();
        wire["output"].as_array_mut().unwrap().extend([
            json!({"type":"function_call","id":"fc_1","call_id":"call_1","name":"caller_tool","arguments":"{}"}),
            json!({"type":"web_search_call","id":"ws_1","status":"completed"})]);
        let result = inspect(
            serde_json::from_value(wire).unwrap(),
            &original_schema(),
            false,
        );
        assert_eq!(result["application_decision"]["status"], "accepted");
        assert_eq!(result["native_response"]["output"][1]["call_id"], "call_1");
        assert_eq!(
            result["native_response"]["output"][2]["type"],
            "web_search_call"
        );
    }
}
