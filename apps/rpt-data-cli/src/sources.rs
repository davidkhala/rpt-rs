//! `sources` — enumerate the report's data sources, tables, and required `RPT_DB_URL_*` vars.

use rpt_datasource::sources::{credential_sources, enumerate, enumerate_tables};
use rpt_reader::Rpt;
use serde::Serialize;

use crate::util::{print_json, CliError};

pub(crate) const HELP: &str = "\
rpt-data sources — enumerate data sources, tables, and connection env vars

Lists every data source the report reads from (main report + subreports, grouped by server), the
exact RPT_DB_URL_<SERVER> environment variable to set for live fetching, and every declared table.
No database connection is made.

USAGE:
    rpt-data sources <file.rpt> [--json]

OPTIONS:
    --json    emit as JSON
";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceJson {
    #[serde(skip_serializing_if = "Option::is_none")]
    server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    database: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    database_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    driver: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user: Option<String>,
    kind: String,
    table_count: usize,
    tables: Vec<String>,
    needs_credentials: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    env_var: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TableJson {
    alias: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    qualified_name: Option<String>,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    subreport: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SourcesReport<'a> {
    file: &'a str,
    sources: Vec<SourceJson>,
    tables: Vec<TableJson>,
}

pub(crate) fn run(file: &str, json: bool) -> Result<(), CliError> {
    let rpt = Rpt::open(file)?;
    let report = rpt.report();
    let all_sources = enumerate(report);
    let tables = enumerate_tables(report);

    if json {
        let sources = all_sources
            .iter()
            .map(|s| SourceJson {
                server: s.server.clone(),
                database: s.database.clone(),
                database_type: s.db_type.clone(),
                driver: s.driver.clone(),
                user: s.user.clone(),
                kind: s.kind.clone(),
                table_count: s.table_count,
                tables: s.tables.clone(),
                needs_credentials: s.needs_credentials(),
                env_var: s.needs_credentials().then(|| s.env_var()),
            })
            .collect();
        let tables = tables
            .iter()
            .map(|t| TableJson {
                alias: t.alias.clone(),
                name: t.name.clone(),
                qualified_name: t.qualified_name.clone(),
                kind: if t.is_command { "command" } else { "table" },
                subreport: t.subreport.clone(),
            })
            .collect();
        print_json(&SourcesReport {
            file,
            sources,
            tables,
        });
        return Ok(());
    }

    let live = credential_sources(&all_sources);
    if live.is_empty() {
        println!("{file}: no live database sources (saved-data / field-definitions only).");
    } else {
        println!(
            "{file}: reads from {} live data source(s). Set a connection URL for each in the environment:\n",
            live.len()
        );
        for s in &live {
            println!("  {}", s.describe());
            println!(
                "    export {}='postgres://user:pass@host:5432/dbname'",
                s.env_var()
            );
        }
        if live.len() == 1 {
            println!(
                "\n(a single-source report also accepts the generic RPT_DB_URL / DATABASE_URL.)"
            );
        }
    }

    if !tables.is_empty() {
        println!("\nTables ({}):", tables.len());
        for t in &tables {
            let alias_name = if t.name == t.alias {
                t.alias.clone()
            } else {
                format!("{} → {}", t.alias, t.name)
            };
            let kind = if t.is_command { " (SQL command)" } else { "" };
            let qual = match &t.qualified_name {
                Some(q) if *q != t.name => format!("  ({q})"),
                _ => String::new(),
            };
            let sub = match &t.subreport {
                Some(s) => format!("  [sub: {s}]"),
                None => String::new(),
            };
            println!("  {alias_name}{kind}{qual}{sub}");
        }
    }

    if !live.is_empty() {
        println!("\nThen fetch with:   rpt-data fetch {file} --db");
        println!("Or render with:    rpt-render {file} --db -o out.pdf");
    }
    Ok(())
}
