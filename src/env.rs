//! Reading configuration out of the environment.
//!
//! Every `from_env` in this crate reads an `LLMSERDE_`-prefixed name first and
//! the vendor's own conventional name second. The prefix is what lets a process
//! point this crate at a gateway without moving the `OPENAI_API_KEY` that some
//! other tool in the same shell is also reading.

// Every caller of these is behind a provider feature, so with none enabled the
// crate compiles down to the generic client -- configured explicitly -- and
// neither helper is reachable. Allowing that here beats repeating the provider
// feature list in a `cfg` that has to be edited every time one is added.
#![allow(dead_code)]

use std::time::Duration;

/// Read a variable, treating empty as unset.
///
/// An exported-but-empty variable is how a shell says "I tried to unset this",
/// and taking it as a configured empty API key produces a 401 that looks like a
/// revoked credential instead of a missing one.
pub(crate) fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Read a timeout in whole seconds.
///
/// A value that is not a number is ignored with a warning rather than taken as
/// zero. Zero would be a timeout that fires immediately, and silently turning a
/// typo into "every request fails" is the worst of the available behaviours.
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
