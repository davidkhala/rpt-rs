//! Shared CLI helpers for `rpt-data`: errors, exit plumbing, panic hook, color, and observer.

use std::io::IsTerminal as _;
use std::process::ExitCode;

use rpt_datasource::{DatasourceError, FetchObserver};
use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub(crate) enum CliError {
    #[error("{0}")]
    Usage(String),
    #[error(transparent)]
    Report(#[from] rpt_reader::Error),
    #[error(transparent)]
    Datasource(#[from] DatasourceError),
    #[error("{0}")]
    Strict(String),
}

impl CliError {
    pub(crate) fn usage(msg: impl Into<String>) -> Self {
        CliError::Usage(msg.into())
    }

    fn hint(&self) -> Option<&str> {
        match self {
            CliError::Datasource(e) => e.hint(),
            _ => None,
        }
    }
}

pub(crate) fn run(r: Result<(), CliError>) -> ExitCode {
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {}", rpt_reader::error_chain(&e));
            if let Some(hint) = e.hint() {
                eprintln!("{hint}");
            }
            match e {
                CliError::Usage(_) => ExitCode::from(2),
                _ => ExitCode::FAILURE,
            }
        }
    }
}

pub(crate) fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let info = info.to_string();
        if info.contains("failed printing to std") {
            std::process::exit(0);
        }
        let backtrace = std::backtrace::Backtrace::force_capture();
        eprintln!("{info}");
        eprintln!("\nstack backtrace:\n{backtrace}");
    }));
}

pub(crate) fn print_json<T: Serialize>(value: &T) {
    println!(
        "{}",
        serde_json::to_string(value).expect("JSON serialization cannot fail here")
    );
}

pub(crate) fn use_color(force_color: bool, no_color: bool) -> bool {
    let no_color_env = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    if no_color || no_color_env {
        return false;
    }
    let force_env = std::env::var_os("CLICOLOR_FORCE").is_some_and(|v| !v.is_empty() && v != "0");
    force_color || force_env || std::io::stdout().is_terminal()
}

pub(crate) const RESET: &str = "\x1b[0m";
pub(crate) const DIM: &str = "\x1b[2m";
pub(crate) const BOLD: &str = "\x1b[1m";
pub(crate) const CYAN: &str = "\x1b[36m";
pub(crate) const YELLOW: &str = "\x1b[33m";
pub(crate) const BOLD_GREEN: &str = "\x1b[1;32m";

pub(crate) fn paint(on: bool, code: &str, s: &str) -> String {
    if on {
        format!("{code}{s}{RESET}")
    } else {
        s.to_string()
    }
}

/// [`FetchObserver`] that writes operational messages to stderr according to verbosity.
pub(crate) struct StderrObserver {
    pub(crate) verbose: bool,
    pub(crate) quiet: bool,
}

impl FetchObserver for StderrObserver {
    fn is_verbose(&self) -> bool {
        self.verbose
    }

    fn info(&self, msg: &str) {
        if !self.quiet {
            eprintln!("INFO   data    {msg}");
        }
    }

    fn detail(&self, msg: &str) {
        if self.verbose && !self.quiet {
            eprintln!("DEBUG  data    {msg}");
        }
    }

    fn warn(&self, msg: &str) {
        if !self.quiet {
            eprintln!("WARN   data    {msg}");
        }
    }

    fn error(&self, msg: &str) {
        eprintln!("ERROR  data    {msg}");
    }
}
