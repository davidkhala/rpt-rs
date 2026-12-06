//! Observer trait for diagnostic and operational messages produced by data-layer operations.

/// Receives operational logs, warnings, and errors from parameter binding and live fetching.
pub trait FetchObserver {
    /// Whether detailed diagnostic messages (e.g. generated SQL) should be formatted and emitted.
    fn is_verbose(&self) -> bool {
        false
    }
    /// Operational status message.
    fn info(&self, _msg: &str) {}
    /// Verbose/debug detail message.
    fn detail(&self, _msg: &str) {}
    /// Non-fatal warning (e.g. unpushed predicates or fallback to saved data).
    fn warn(&self, _msg: &str) {}
    /// Error-severity diagnostic where execution may continue with a fallback.
    fn error(&self, _msg: &str) {}
}

/// A silent [`FetchObserver`] that discards all messages.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopObserver;

impl FetchObserver for NoopObserver {}
