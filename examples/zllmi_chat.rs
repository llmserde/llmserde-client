//! Send one bounded user turn and emit the checked native receipt for zllmi-accept.
use std::io::{self, Write};
use std::time::Duration;

use llmserde_client::types::{ChatRequest, Content, Message, Role};
use llmserde_client::{ProviderClient, ZllmiClient};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [port, model, revision, max_tokens, timeout_ms, prompt] = args.as_slice() else {
        return Err("usage: zllmi_chat PORT MODEL REVISION MAX_TOKENS TIMEOUT_MS USER_TEXT".into());
    };
    let client = ZllmiClient::new(
        port.parse()?,
        model,
        revision,
        Duration::from_millis(timeout_ms.parse()?),
    )?;
    let provider: &dyn ProviderClient = &client;
    let request = ChatRequest {
        model: model.clone(),
        messages: vec![Message {
            role: Role::User,
            content: Content::Text(prompt.clone()),
            ..Default::default()
        }],
        max_tokens: Some(max_tokens.parse()?),
        ..Default::default()
    };
    let response = provider.chat(&request).await?;
    let receipt = response
        .extra
        .get("zllmi_receipt")
        .ok_or("missing native receipt")?;
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, receipt)?;
    writeln!(out)?;
    Ok(())
}
