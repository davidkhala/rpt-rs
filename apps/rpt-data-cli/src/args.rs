//! Command-line argument parsing for `rpt-data`.

use crate::util::{use_color, CliError};

/// How `fetch` acquires rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DataMode {
    /// Embedded saved data if present, else empty.
    Auto,
    /// `--saved`: embedded saved data.
    Saved,
    /// `--db`: live database URL from environment.
    Db,
}

/// A parsed `rpt-data` subcommand invocation.
#[derive(Debug)]
pub(crate) enum Command {
    Sources {
        file: String,
        json: bool,
    },
    Sql {
        file: String,
        json: bool,
        dialect: Option<String>,
        params: Vec<(String, String)>,
        selection: Option<String>,
        color: bool,
    },
    Formulas {
        file: String,
        json: bool,
        quiet: bool,
        source: bool,
    },
    Fetch {
        file: String,
        mode: DataMode,
        params: Vec<(String, String)>,
        selection: Option<String>,
        limit: Option<String>,
        raw: bool,
        json: bool,
        verbose: bool,
        quiet: bool,
    },
}

#[derive(Debug)]
pub(crate) enum ArgsError {
    Usage(CliError),
    Malformed,
}

impl ArgsError {
    fn usage(msg: impl Into<String>) -> Self {
        ArgsError::Usage(CliError::usage(msg))
    }
}

#[derive(Clone, Copy)]
enum Arity {
    Flag,
    Value,
}

use Arity::{Flag, Value};

struct Bag {
    bools: Vec<&'static str>,
    values: Vec<(&'static str, String)>,
    positionals: Vec<String>,
}

impl Bag {
    fn has(&self, name: &str) -> bool {
        self.bools.contains(&name)
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    fn get_all(&self, name: &str) -> Vec<String> {
        self.values
            .iter()
            .filter(|(n, _)| *n == name)
            .map(|(_, v)| v.clone())
            .collect()
    }
}

// Flag token classification for `collect`.
enum FlagToken {
    Known(&'static str),
    Unknown(String),
}

fn classify_flag(token: &str) -> Option<(FlagToken, Option<String>)> {
    if let Some(body) = token.strip_prefix("--") {
        let (name, inline) = match body.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (body, None),
        };
        let tok = match name {
            "json" => FlagToken::Known("--json"),
            "dialect" => FlagToken::Known("--dialect"),
            "param" => FlagToken::Known("--param"),
            "selection" => FlagToken::Known("--selection"),
            "color" => FlagToken::Known("--color"),
            "no-color" => FlagToken::Known("--no-color"),
            "quiet" => FlagToken::Known("--quiet"),
            "source" => FlagToken::Known("--source"),
            "db" => FlagToken::Known("--db"),
            "saved" => FlagToken::Known("--saved"),
            "limit" => FlagToken::Known("--limit"),
            "raw" => FlagToken::Known("--raw"),
            "verbose" => FlagToken::Known("--verbose"),
            other => FlagToken::Unknown(format!("--{other}")),
        };
        return Some((tok, inline));
    }
    if token.starts_with('-') && token.len() > 1 {
        let body = &token[1..];
        let (short, inline) = match body.split_once('=') {
            Some((s, v)) => (s, Some(v.to_string())),
            None => (body, None),
        };
        let tok = match short {
            "p" => FlagToken::Known("--param"),
            "v" => FlagToken::Known("--verbose"),
            "q" => FlagToken::Known("--quiet"),
            other => FlagToken::Unknown(format!("-{other}")),
        };
        return Some((tok, inline));
    }
    None
}

fn collect(cmd: &str, specs: &[(&'static str, Arity)], args: &[String]) -> Result<Bag, ArgsError> {
    let mut bag = Bag {
        bools: Vec::new(),
        values: Vec::new(),
        positionals: Vec::new(),
    };
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        i += 1;
        let Some((tok, inline)) = classify_flag(arg) else {
            bag.positionals.push(arg.clone());
            continue;
        };
        let name = match tok {
            FlagToken::Known(n) => n,
            FlagToken::Unknown(u) => {
                return Err(ArgsError::usage(format!(
                    "unknown option '{u}' for '{cmd}'"
                )))
            }
        };
        match specs.iter().find(|(n, _)| *n == name) {
            Some((n, Flag)) => {
                if inline.is_some() {
                    return Err(ArgsError::usage(format!("option '{n}' takes no value")));
                }
                bag.bools.push(n);
            }
            Some((n, Value)) => {
                let value = match inline {
                    Some(v) => v,
                    None => match args.get(i).cloned() {
                        Some(v) => {
                            i += 1;
                            v
                        }
                        None => {
                            return Err(ArgsError::usage(format!("option '{n}' needs a value")))
                        }
                    },
                };
                bag.values.push((n, value));
            }
            None => {
                return Err(ArgsError::usage(format!(
                    "unknown option '{name}' for '{cmd}'"
                )))
            }
        }
    }
    Ok(bag)
}

fn one_file(bag: &Bag) -> Result<String, ArgsError> {
    match bag.positionals.as_slice() {
        [file] => Ok(file.clone()),
        _ => Err(ArgsError::Malformed),
    }
}

fn parse_params(raw: Vec<String>) -> Result<Vec<(String, String)>, ArgsError> {
    raw.into_iter()
        .map(|p| match p.split_once('=') {
            Some((k, v)) => Ok((k.to_string(), v.to_string())),
            None => Err(ArgsError::usage(format!(
                "--param must be Name=Value, got {p:?}"
            ))),
        })
        .collect()
}

pub(crate) fn parse(cmd: &str, args: &[String]) -> Result<Command, ArgsError> {
    match cmd {
        "sources" => {
            let bag = collect(cmd, &[("--json", Flag)], args)?;
            Ok(Command::Sources {
                file: one_file(&bag)?,
                json: bag.has("--json"),
            })
        }
        "sql" => {
            let bag = collect(
                cmd,
                &[
                    ("--json", Flag),
                    ("--dialect", Value),
                    ("--param", Value),
                    ("--selection", Value),
                    ("--color", Flag),
                    ("--no-color", Flag),
                ],
                args,
            )?;
            Ok(Command::Sql {
                file: one_file(&bag)?,
                json: bag.has("--json"),
                dialect: bag.get("--dialect").map(str::to_string),
                params: parse_params(bag.get_all("--param"))?,
                selection: bag.get("--selection").map(str::to_string),
                color: use_color(bag.has("--color"), bag.has("--no-color")),
            })
        }
        "formulas" => {
            let bag = collect(
                cmd,
                &[("--json", Flag), ("--quiet", Flag), ("--source", Flag)],
                args,
            )?;
            Ok(Command::Formulas {
                file: one_file(&bag)?,
                json: bag.has("--json"),
                quiet: bag.has("--quiet"),
                source: bag.has("--source"),
            })
        }
        "fetch" => {
            let bag = collect(
                cmd,
                &[
                    ("--db", Flag),
                    ("--saved", Flag),
                    ("--param", Value),
                    ("--selection", Value),
                    ("--limit", Value),
                    ("--raw", Flag),
                    ("--json", Flag),
                    ("--verbose", Flag),
                    ("--quiet", Flag),
                ],
                args,
            )?;
            let mode_db = bag.has("--db");
            let mode_saved = bag.has("--saved");
            if mode_db && mode_saved {
                return Err(ArgsError::usage("--saved and --db are mutually exclusive"));
            }
            let verbose = bag.has("--verbose");
            let quiet = bag.has("--quiet");
            if verbose && quiet {
                return Err(ArgsError::usage(
                    "--verbose and --quiet are mutually exclusive",
                ));
            }
            let mode = match (mode_db, mode_saved) {
                (true, _) => DataMode::Db,
                (false, true) => DataMode::Saved,
                (false, false) => DataMode::Auto,
            };
            Ok(Command::Fetch {
                file: one_file(&bag)?,
                mode,
                params: parse_params(bag.get_all("--param"))?,
                selection: bag.get("--selection").map(str::to_string),
                limit: bag.get("--limit").map(str::to_string),
                raw: bag.has("--raw"),
                json: bag.has("--json"),
                verbose,
                quiet,
            })
        }
        other => Err(ArgsError::usage(format!("unknown command '{other}'"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| (*s).to_string()).collect()
    }

    fn usage_msg(err: ArgsError) -> String {
        match err {
            ArgsError::Usage(e) => e.to_string(),
            ArgsError::Malformed => panic!("expected usage error, got Malformed"),
        }
    }

    #[test]
    fn sources_parses() {
        let cmd = parse("sources", &argv(&["r.rpt", "--json"])).unwrap();
        match cmd {
            Command::Sources { file, json } => {
                assert_eq!(file, "r.rpt");
                assert!(json);
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn sql_collects_repeatable_params_and_selection() {
        let cmd = parse(
            "sql",
            &argv(&[
                "r.rpt",
                "-p",
                "Region=West",
                "--param=Region=East",
                "--selection",
                "{t.x} = 1",
                "--dialect",
                "sqlite",
            ]),
        )
        .unwrap();
        match cmd {
            Command::Sql {
                file,
                dialect,
                params,
                selection,
                ..
            } => {
                assert_eq!(file, "r.rpt");
                assert_eq!(dialect.as_deref(), Some("sqlite"));
                assert_eq!(
                    params,
                    vec![
                        ("Region".into(), "West".into()),
                        ("Region".into(), "East".into()),
                    ]
                );
                assert_eq!(selection.as_deref(), Some("{t.x} = 1"));
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn formulas_accepts_short_q() {
        let cmd = parse("formulas", &argv(&["r.rpt", "-q", "--source"])).unwrap();
        match cmd {
            Command::Formulas { quiet, source, .. } => {
                assert!(quiet);
                assert!(source);
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn fetch_rejects_conflicting_modes_and_verbosity() {
        let err = parse("fetch", &argv(&["r.rpt", "--db", "--saved"])).unwrap_err();
        assert!(usage_msg(err).contains("mutually exclusive"));

        let err = parse("fetch", &argv(&["r.rpt", "-v", "-q"])).unwrap_err();
        assert!(usage_msg(err).contains("mutually exclusive"));
    }

    #[test]
    fn unknown_flag_is_rejected() {
        let err = parse("sources", &argv(&["r.rpt", "--dialect", "postgres"])).unwrap_err();
        assert_eq!(usage_msg(err), "unknown option '--dialect' for 'sources'");
    }
}
