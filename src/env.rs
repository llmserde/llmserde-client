//! Provider-specific overrides use `LLMSERDE_` names so callers can keep
//! the vendor's usual environment variables for other tools.

// The generic client has no environment helpers when all providers are disabled.
#![allow(dead_code)]

use std::time::Duration;

/// Treat empty values as absent to avoid sending an empty API key.
pub(crate) fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Read whole seconds. A malformed override leaves the default timeout in effect.
pub(crate) fn timeout_from_env(name: &str) -> Option<Duration> {
    let raw = env_var(name)?;
    match raw.parse::<u64>() {
        Ok(seconds) => Some(Duration::from_secs(seconds)),
        Err(_) => {
            tracing::warn!(
                variable = name,
                "value is not a whole number of seconds; keeping the default timeout"
            );
            None
        }
    }
}
