//! `sql` — plan every SQL statement a report can issue against its database, with provenance.

use rpt_datasource::plan::{dialect_name, plan_queries, QueryKind, QueryPlan};
use rpt_datasource::selection::{check_selection, with_selection};
use rpt_datasource::{params, Dialect};
use rpt_reader::Rpt;
use serde::Serialize;

use crate::util::{
    paint, print_json, CliError, StderrObserver, BOLD, BOLD_GREEN, CYAN, DIM, YELLOW,
};

pub(crate) const HELP: &str = "\
rpt-data sql — plan every SQL statement the report can issue against its database

Lists every statement the report would issue — the generated join SELECT (built from the table/link
graph, pruned to referenced tables, with parameters and selection formula pushed into WHERE where
supported), each stored SQL Command, and each SQL Expression field — tagged with provenance and any
conditions that cannot be pushed down to SQL. Subreports are included recursively. No database
connection is made.

USAGE:
    rpt-data sql <file.rpt> [--dialect <d>] [-p Name=Value ...] [--selection <formula>]
                 [--json] [--color | --no-color]

OPTIONS:
    --dialect <d>          SQL dialect for the generated query: postgres (default), sqlite, mssql
    -p, --param Name=Val   bind a parameter value into the pushed-down WHERE (repeatable)
    --selection <formula>  extra Crystal record-selection formula ANDed onto the report's own
    --json                 emit as JSON
    --color                force coloring on even when piped
    --no-color             force coloring off
";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QueryJson {
    source: String,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    dialect: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tables: Vec<String>,
    sql: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    not_pushed: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConnectionJson {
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
    tables: Vec<String>,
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
struct SqlReport<'a> {
    file: &'a str,
    connections: Vec<ConnectionJson>,
    tables: Vec<TableJson>,
    queries: Vec<QueryJson>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    errors: Vec<String>,
}

pub(crate) fn run(
    file: &str,
    json: bool,
    dialect: Dialect,
    raw_params: &[(String, String)],
    selection: Option<&str>,
    color: bool,
) -> Result<(), CliError> {
    let checked_sel = selection.map(check_selection).transpose()?;
    let rpt = Rpt::open(file)?;
    let selected_report;
    let report = match checked_sel.as_deref() {
        Some(sel) => {
            selected_report = with_selection(rpt.report(), sel);
            &selected_report
        }
        None => rpt.report(),
    };

    let observer = StderrObserver {
        verbose: false,
        quiet: json,
    };
    let (resolved_params, _) = params::build(report, raw_params, &observer)?;
    let plan = plan_queries(report, &resolved_params, dialect);

    if json {
        let connections = plan
            .sources
            .iter()
            .map(|c| ConnectionJson {
                server: c.server.clone(),
                database: c.database.clone(),
                database_type: c.db_type.clone(),
                driver: c.driver.clone(),
                user: c.user.clone(),
                kind: c.kind.clone(),
                tables: c.tables.clone(),
            })
            .collect();
        let tables = plan
            .tables
            .iter()
            .map(|t| TableJson {
                alias: t.alias.clone(),
                name: t.name.clone(),
                qualified_name: t.qualified_name.clone(),
                kind: if t.is_command { "command" } else { "table" },
                subreport: t.subreport.clone(),
            })
            .collect();
        let queries = plan
            .queries
            .iter()
            .map(|q| QueryJson {
                source: q.source.clone(),
                kind: match q.kind {
                    QueryKind::Generated => "generated",
                    QueryKind::Command => "command",
                    QueryKind::SqlExpression => "sqlExpression",
                },
                dialect: q.dialect.map(|d| dialect_name(d).to_string()),
                tables: q.tables.clone(),
                sql: q.sql.clone(),
                not_pushed: q.not_pushed.clone(),
            })
            .collect();
        print_json(&SqlReport {
            file,
            connections,
            tables,
            queries,
            errors: plan.errors,
        });
        return Ok(());
    }

    print_text(file, &plan, color);
    Ok(())
}

fn print_text(file: &str, plan: &QueryPlan, color: bool) {
    let dim = |s: &str| paint(color, DIM, s);
    println!("{}\n", paint(color, BOLD, file));

    println!(
        "{}",
        paint(
            color,
            BOLD,
            &format!("Connections ({})", plan.sources.len())
        )
    );
    if plan.sources.is_empty() {
        println!(
            "  {}",
            dim("(none — the report references no database tables)")
        );
    }
    for c in &plan.sources {
        let driver = c.driver.as_deref().unwrap_or("?");
        println!(
            "  {} {} {} {}",
            paint(color, CYAN, "●"),
            paint(color, CYAN, &c.kind),
            dim("·"),
            paint(color, CYAN, driver),
        );
        let field = |label: &str, value: &str| {
            println!(
                "      {} {}",
                dim(&format!("{label:<9}=")),
                paint(color, YELLOW, value)
            );
        };
        if let Some(s) = &c.server {
            field("server", s);
        }
        if let Some(d) = &c.database {
            field("database", d);
        }
        if let Some(t) = &c.db_type {
            field("type", t);
        }
        if let Some(u) = &c.user {
            field("user", u);
        }
        field("tables", &c.tables.join(", "));
    }
    println!();

    println!(
        "{}",
        paint(color, BOLD, &format!("Tables ({})", plan.tables.len()))
    );
    for t in &plan.tables {
        let name = if t.name == t.alias {
            paint(color, BOLD_GREEN, &t.alias)
        } else {
            format!(
                "{} {} {}",
                paint(color, BOLD_GREEN, &t.alias),
                dim("→"),
                t.name
            )
        };
        let kind = if t.is_command {
            format!(" {}", paint(color, CYAN, "(SQL command)"))
        } else {
            String::new()
        };
        let qualified = match &t.qualified_name {
            Some(q) if *q != t.name => format!("  {}", dim(&format!("({q})"))),
            _ => String::new(),
        };
        let src = match &t.subreport {
            Some(s) => format!("  {}", dim(&format!("[sub: {s}]"))),
            None => String::new(),
        };
        println!("  {name}{kind}{qualified}{src}");
    }
    println!();

    println!(
        "{}",
        paint(color, BOLD, &format!("SQL ({})", plan.queries.len()))
    );
    for (i, q) in plan.queries.iter().enumerate() {
        let mut descriptor = match q.dialect {
            Some(d) => format!(" · generated ({})", dialect_name(d)),
            None => match q.kind {
                QueryKind::Command => " · stored SQL command".to_string(),
                QueryKind::SqlExpression => " · SQL expression".to_string(),
                QueryKind::Generated => String::new(),
            },
        };
        if !q.tables.is_empty() {
            descriptor.push_str(&format!(" · tables: {}", q.tables.join(", ")));
        }
        println!(
            "\n  {} {}{}",
            dim(&format!("[{}]", i + 1)),
            paint(color, BOLD_GREEN, &q.source),
            dim(&descriptor),
        );
        for line in q.sql.lines() {
            println!("      {line}");
        }
        if !q.not_pushed.is_empty() {
            println!(
                "      {} {}",
                paint(color, YELLOW, "not pushed to WHERE:"),
                q.not_pushed.join("; ")
            );
        }
    }
    for err in &plan.errors {
        eprintln!("warning: {err}");
    }
}
