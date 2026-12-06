//! `rpt-data` — data-layer CLI for Crystal Reports (`.rpt`) files.
//!
//! Subcommands:
//! - `sources`: enumerate live data sources, tables, and required `RPT_DB_URL_*` env vars.
//! - `sql`: plan every SQL statement the report can issue (generated SELECT, stored commands, SQL expressions).
//! - `formulas`: validate every formula in the report without rendering it.
//! - `fetch`: fetch rows from saved data or a live database (`--db`) and run the record pipeline.

#[cfg(all(
    feature = "db",
    not(any(feature = "db-postgres", feature = "db-sqlite", feature = "db-mssql"))
))]
compile_error!(
    "the `db` feature is the shared live-DB machinery, not a build on its own: enable a driver \
     (`db-postgres`, `db-sqlite` and/or `db-mssql`), which turns `db` on, or none of them for a DB-free build"
);

mod args;
mod fetch;
mod formulas;
mod sources;
mod sql;
mod util;

use std::process::ExitCode;

use args::{parse, ArgsError, Command};
use util::{run, CliError};

const VERSION: &str = concat!("rpt-data ", env!("CARGO_PKG_VERSION"));

const USAGE: &str = concat!(
    "rpt-data ",
    env!("CARGO_PKG_VERSION"),
    " — data sources, SQL planning, formula checking, and fetching for .rpt files

Target-agnostic data-layer tool for Crystal Reports (.rpt) files. Inspects data sources and
tables, plans SQL queries, validates formulas, and fetches rows from saved data or a live
database without invoking any rendering backend.

USAGE:
    rpt-data <COMMAND> <file.rpt> [OPTIONS]
    rpt-data <COMMAND> --help
    rpt-data -h | --help

COMMANDS:
    sources    enumerate data sources, tables, and required RPT_DB_URL_* variables
    sql        plan the SQL statements the report can issue (generated + stored commands)
    formulas   check every formula in the report for syntax and semantic errors
    fetch      fetch rows from saved data or a live database (--db) and print the result

OPTIONS:
    -h, --help     show help (per command: `rpt-data <COMMAND> --help`)
    -V, --version  show the version and exit

ABOUT:
    Part of the rpt-rs project — https://github.com/MrSrsen/rpt-rs
"
);

fn help_for(cmd: &str) -> Option<&'static str> {
    match cmd {
        "sources" => Some(sources::HELP),
        "sql" => Some(sql::HELP),
        "formulas" => Some(formulas::HELP),
        "fetch" => Some(fetch::HELP),
        _ => None,
    }
}

fn main() -> ExitCode {
    util::install_panic_hook();
    let argv: Vec<String> = std::env::args().skip(1).collect();

    let help = argv.iter().any(|a| a == "-h" || a == "--help");
    let cmd_idx = argv.iter().position(|a| help_for(a).is_some());

    if help {
        match cmd_idx.and_then(|i| help_for(&argv[i])) {
            Some(scoped) => print!("{scoped}"),
            None => print!("{USAGE}"),
        }
        return ExitCode::SUCCESS;
    }

    if argv.iter().any(|a| a == "-V" || a == "--version") {
        println!("{VERSION}");
        return ExitCode::SUCCESS;
    }

    let Some(idx) = cmd_idx else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    let cmd = &argv[idx];
    let mut rest: Vec<String> = Vec::with_capacity(argv.len() - 1);
    rest.extend_from_slice(&argv[..idx]);
    rest.extend_from_slice(&argv[idx + 1..]);

    match parse(cmd, &rest) {
        Ok(command) => dispatch(command),
        Err(ArgsError::Usage(e)) => run(Err(e)),
        Err(ArgsError::Malformed) => {
            if let Some(scoped) = help_for(cmd) {
                eprint!("{scoped}");
            }
            ExitCode::from(2)
        }
    }
}

fn dispatch(command: Command) -> ExitCode {
    match command {
        Command::Sources { file, json } => run(sources::run(&file, json)),
        Command::Sql {
            file,
            json,
            dialect,
            params,
            selection,
            color,
        } => run(
            match rpt_datasource::plan::parse_dialect(dialect.as_deref()) {
                Ok(d) => sql::run(&file, json, d, &params, selection.as_deref(), color),
                Err(e) => Err(CliError::from(e)),
            },
        ),
        Command::Formulas {
            file,
            json,
            quiet,
            source,
        } => run(formulas::run(&file, json, quiet, source)),
        Command::Fetch {
            file,
            mode,
            params,
            selection,
            limit,
            raw,
            json,
            verbose,
            quiet,
        } => run(fetch::run(fetch::FetchOpts {
            file: &file,
            mode,
            params: &params,
            selection: selection.as_deref(),
            limit: limit.as_deref(),
            raw,
            json,
            verbose,
            quiet,
        })),
    }
}
