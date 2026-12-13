//! One shared HTTP agent for every network call (sync backends, AI).
//!
//! `ureq`'s free functions have no timeouts, so a stalled server would hang a
//! sync or an AI request forever. The agent also reuses connections.

use std::{sync::OnceLock, time::Duration};

/// The process-wide agent: 15 s to connect, 120 s per read or write.
pub fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| agent_builder().build())
}

pub(crate) fn agent_builder() -> ureq::AgentBuilder {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(120))
        .timeout_write(Duration::from_secs(120))
        .user_agent(concat!("Plumo/", env!("CARGO_PKG_VERSION")))
}

/// Formats a `ureq` error without echoing response bodies, which may be long
/// HTML pages. URLs never carry credentials here (they travel in headers).
pub fn describe(err: &ureq::Error) -> String {
    match err {
        ureq::Error::Status(code, resp) => format!("HTTP {code} {}", resp.status_text()),
        ureq::Error::Transport(t) => t.to_string(),
    }
}
