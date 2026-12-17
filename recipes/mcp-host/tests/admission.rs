//! Mutation-based admission controls, separate from the unchanged hashed fixtures.
//! All calls use the real recipe's in-process MCP peer, never a network endpoint.
use llmserde_mcp_host_recipe::{load_fixture, HostPolicy, HostRecord, HostSession};
use serde_json::{json, Value};

fn baseline() -> Vec<String> {
    load_fixture("case1_accepted.json").expect("accepted fixture")
}

fn append_choice(frames: &mut Vec<String>, choice: Value) {
    let end = frames
        .iter()
        .position(|frame| frame == "data: [DONE]")
        .unwrap();
    frames.insert(
        end,
        format!("data: {}", json!({"model":"audit", "choices":[choice]})),
    );
}

fn with_refusal(refusal: Value) -> Vec<String> {
    let mut frames = baseline();
    append_choice(&mut frames, json!({"index":0, "delta":{"refusal":refusal}}));
    frames
}

fn identity(field: &str, value: Option<&str>) -> Vec<String> {
    let mut frames = baseline();
    let mut event: Value = serde_json::from_str(frames[0].strip_prefix("data: ").unwrap()).unwrap();
    let call = &mut event["choices"][0]["delta"]["tool_calls"][0];
    let object = if field == "id" {
        call
    } else {
        &mut call["function"]
    };
    match value {
        Some(value) => {
            object[field] = json!(value);
        }
        None => {
            object.as_object_mut().unwrap().remove(field);
        }
    }
    frames[0] = format!("data: {event}");
    frames
}

async fn run(frames: &[String], policy: HostPolicy, expected_calls: usize) -> HostRecord {
    let session = HostSession::connect_in_process().await.unwrap();
    let record = session.run(frames, policy).await.unwrap();
    let calls = session.call_tool_invocations();
    session.shutdown().await;
    assert_eq!(calls, expected_calls, "dispatch: {}", record.dispatch);
    assert_eq!(record.dispatched(), expected_calls == 1);
    record
}

fn refused_before_parse(record: &HostRecord, code: &str) {
    assert_eq!(record.refusal_code(), Some(code));
    assert_eq!(record.completion["status"], "rejected");
    assert_eq!(record.parser_envelope, Value::Null);
    for stage in [
        &record.schema_validation,
        &record.typed_admission,
        &record.binding_check,
    ] {
        assert_eq!(stage["status"], "not_run");
    }
    assert_eq!(record.mcp_result, Value::Null);
}

#[tokio::test]
async fn absent_and_null_refusal_controls_dispatch() {
    run(&baseline(), HostPolicy::strict(), 1).await;
    run(&with_refusal(Value::Null), HostPolicy::strict(), 1).await;
}

#[tokio::test]
async fn every_string_refusal_blocks_before_parsing() {
    for value in ["Cannot comply", "", " "] {
        let record = run(&with_refusal(json!(value)), HostPolicy::strict(), 0).await;
        refused_before_parse(&record, "provider_refusal");
        assert_eq!(record.completion["observed_refusals"], json!([value]));
        assert_eq!(record.completion["terminal_tool_calls"], true);
        assert_eq!(
            record.proposal["provider_tool_call_id"],
            "call_recipe_forecast_1"
        );
    }
}

#[tokio::test]
async fn malformed_non_null_refusal_is_not_erased_by_assembly() {
    for value in [json!(true), json!({"reason":"refused"})] {
        let record = run(&with_refusal(value.clone()), HostPolicy::strict(), 0).await;
        refused_before_parse(&record, "provider_refusal");
        assert_eq!(record.completion["observed_refusals"], json!([value]));
    }
}

#[tokio::test]
async fn a_later_null_cannot_clear_refusal_evidence() {
    let mut frames = with_refusal(json!("Cannot"));
    append_choice(&mut frames, json!({"index":0,"delta":{"refusal":null}}));
    append_choice(
        &mut frames,
        json!({"index":0,"delta":{"refusal":" comply"}}),
    );
    let record = run(&frames, HostPolicy::strict(), 0).await;
    refused_before_parse(&record, "provider_refusal");
    assert_eq!(
        record.completion["observed_refusals"],
        json!(["Cannot", null, " comply"])
    );
    assert_eq!(record.completion["assembled_refusal"], "Cannot comply");
}

#[tokio::test]
async fn completed_identity_requires_nonblank_id_and_name() {
    for field in ["id", "name"] {
        for value in [None, Some(""), Some(" \t")] {
            let record = run(&identity(field, value), HostPolicy::strict(), 0).await;
            refused_before_parse(&record, "incomplete_tool_call_identity");
            assert_eq!(record.completion["tool_identity_complete"], false);
        }
    }
}

#[tokio::test]
async fn opaque_nonblank_id_is_not_trimmed_or_rewritten() {
    let record = run(&identity("id", Some(" call_1 ")), HostPolicy::strict(), 1).await;
    assert_eq!(record.proposal["provider_tool_call_id"], " call_1 ");
}

#[tokio::test]
async fn a_wrong_nonblank_name_still_fails_the_exact_binding_check() {
    for name in ["other_tool", " get_forecast "] {
        let record = run(&identity("name", Some(name)), HostPolicy::strict(), 0).await;
        assert_eq!(record.refusal_code(), Some("binding_mismatch"));
        assert_eq!(record.completion["status"], "passed");
        assert_eq!(record.parser_envelope["status"], "accepted");
        assert_eq!(record.proposal["proposed_name"], name);
    }
}

#[tokio::test]
async fn a_later_name_change_cannot_hide_behind_first_name_assembly() {
    let mut frames = baseline();
    append_choice(
        &mut frames,
        json!({"index":0,"delta":{"tool_calls":[
            {"index":0,"function":{"name":"other_tool"}}
        ]}}),
    );
    let record = run(&frames, HostPolicy::strict(), 0).await;
    refused_before_parse(&record, "conflicting_tool_call_name");
    assert_eq!(
        record.completion["observed_tool_names"],
        json!(["get_forecast", "other_tool"])
    );
}

#[tokio::test]
async fn a_later_unsuccessful_finish_cannot_hide_behind_first_finish_assembly() {
    let mut frames = baseline();
    append_choice(
        &mut frames,
        json!({"index":0,"delta":{},"finish_reason":"content_filter"}),
    );
    let record = run(&frames, HostPolicy::strict(), 0).await;
    refused_before_parse(&record, "conflicting_terminal_completion");
    assert_eq!(record.completion["terminal_tool_calls"], true);
    assert_eq!(
        record.completion["observed_finish_reasons"],
        json!(["tool_calls", "content_filter"])
    );
    // This unsupported negative-control policy still disables terminal checks,
    // not identity or refusal checks.
    run(&frames, HostPolicy::strict().without_terminal_check(), 1).await;
}

#[tokio::test]
async fn terminal_negative_control_cannot_disable_refusal_or_identity() {
    let policy = HostPolicy::strict().without_terminal_check();
    let record = run(&with_refusal(json!("Cannot comply")), policy, 0).await;
    refused_before_parse(&record, "provider_refusal");
    let record = run(&identity("id", None), policy, 0).await;
    refused_before_parse(&record, "incomplete_tool_call_identity");
}

#[tokio::test]
async fn lowest_observed_choice_selection_is_retained_and_identified() {
    let mut frames = baseline();
    for frame in &mut frames {
        if frame == "data: [DONE]" {
            continue;
        }
        let mut event: Value = serde_json::from_str(frame.strip_prefix("data: ").unwrap()).unwrap();
        event["choices"][0]["index"] = json!(7);
        *frame = format!("data: {event}");
    }
    // Arrival order is not selection order. Refusal in an unselected choice
    // must not silently become a whole-response veto in this bounded fix.
    frames.insert(
        0,
        format!(
            "data: {}",
            json!({"model":"audit","choices":[
                {"index":9,"delta":{"refusal":"Not selected"},"finish_reason":"stop"}
            ]})
        ),
    );
    let record = run(&frames, HostPolicy::strict(), 1).await;
    assert_eq!(record.completion["selected_choice_index"], 7);
    assert_eq!(record.completion["choice_count"], 2);
    assert_eq!(
        record.completion["selection_policy"],
        "lowest_observed_index"
    );
    assert_eq!(record.completion["observed_refusals"], json!([]));
}

#[tokio::test]
async fn a_tool_call_in_an_unselected_choice_is_not_silently_dropped() {
    let mut frames = baseline();
    append_choice(
        &mut frames,
        json!({"index":1, "delta":{"tool_calls":[{"index":0, "id":"call_other", "type":"function",
            "function":{"name":"get_forecast", "arguments":"{\"location\":\"Paris\",\"days\":2}"}}]},
            "finish_reason":"tool_calls"}),
    );
    let record = run(&frames, HostPolicy::strict(), 0).await;
    refused_before_parse(&record, "competing_tool_proposals");
    assert_eq!(record.completion["selected_choice_index"], 0);
    assert_eq!(record.completion["other_choices_with_tool_calls"], 1);
    assert_eq!(record.completion["status"], "rejected");

    // The unchanged single-choice fixture still dispatches.
    let record = run(&baseline(), HostPolicy::strict(), 1).await;
    assert_eq!(record.completion["other_choices_with_tool_calls"], 0);
}

#[tokio::test]
async fn terminator_requirement_is_not_silently_changed() {
    let mut frames = baseline();
    frames.pop();
    let record = run(&frames, HostPolicy::strict(), 1).await;
    assert_eq!(record.completion["decoder_saw_terminator"], false);
    let mut frames = baseline();
    frames.remove(frames.len() - 2);
    let record = run(&frames, HostPolicy::strict(), 0).await;
    refused_before_parse(&record, "no_terminal_completion");
    assert_eq!(record.completion["decoder_saw_terminator"], true);
}

#[tokio::test]
async fn an_identity_completed_by_a_later_delta_is_admitted() {
    let mut frames = identity("id", None);
    append_choice(
        &mut frames,
        json!({"index":0,"delta":{"tool_calls":[
            {"index":0,"id":"late_call_id"}
        ]}}),
    );
    let record = run(&frames, HostPolicy::strict(), 1).await;
    assert_eq!(record.proposal["provider_tool_call_id"], "late_call_id");
}

#[tokio::test]
async fn repeated_consistent_name_and_finish_remain_valid() {
    let mut frames = baseline();
    append_choice(
        &mut frames,
        json!({"index":0,"delta":{"tool_calls":[
        {"index":0,"function":{"name":"get_forecast"}}
    ]},"finish_reason":"tool_calls"}),
    );
    let record = run(&frames, HostPolicy::strict(), 1).await;
    assert_eq!(record.completion["terminal_observations_consistent"], true);
    assert_eq!(record.completion["tool_name_consistent"], true);
}
