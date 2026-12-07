//! `fetch` — fetch rows from saved data or a live database (`--db`) and inspect the result.

use rpt_data::{
    build_dataset_opts, CollectingSink, DatasetOptions, EmptySource, Row, RowSource,
    SavedDataSource,
};
use rpt_datasource::selection::{check_selection, with_selection};
use rpt_datasource::{params, FetchObserver};
use rpt_formula::eval::Value;
use rpt_reader::Rpt;
use serde::Serialize;

use crate::args::DataMode;
use crate::util::{print_json, CliError, StderrObserver};

pub(crate) const HELP: &str = "\
rpt-data fetch — fetch rows from saved data or a live database without rendering

Resolves parameters, optionally fetches live rows via --db (using RPT_DB_URL / RPT_DB_URL_<SERVER>
from the environment), runs the record pipeline (selection, sort, grouping), and prints the
resulting schema and rows.

USAGE:
    rpt-data fetch <file.rpt> [--db | --saved] [-p Name=Value ...]
                   [--selection <formula>] [--limit <N|all>] [--raw] [--json] [-v | -q]

OPTIONS:
    --db                   fetch live rows from the database URL(s) in the environment
    --saved                use the report's embedded saved data
    -p, --param Name=Val   supply a parameter value (repeatable)
    --selection <formula>  extra Crystal record-selection formula ANDed onto the report's own
    --limit <N|all>        cap printed rows (default: 20; `all` prints every row)
    --raw                  print raw fetched rows before record selection / sorting / grouping
    --json                 emit as JSON
    -v, --verbose          log generated SQL and connection details to stderr
    -q, --quiet            suppress informational stderr logs
";

pub(crate) struct FetchOpts<'a> {
    pub(crate) file: &'a str,
    pub(crate) mode: DataMode,
    pub(crate) params: &'a [(String, String)],
    pub(crate) selection: Option<&'a str>,
    pub(crate) limit: Option<&'a str>,
    pub(crate) raw: bool,
    pub(crate) json: bool,
    pub(crate) verbose: bool,
    pub(crate) quiet: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ColumnJson {
    name: String,
    value_type: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DiagnosticJson {
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    message: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FetchJson<'a> {
    file: &'a str,
    mode: &'static str,
    raw: bool,
    fetched_rows: usize,
    selected_rows: usize,
    columns: Vec<ColumnJson>,
    rows: Vec<Vec<serde_json::Value>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diagnostics: Vec<DiagnosticJson>,
}

fn parse_limit(limit: Option<&str>) -> Result<Option<usize>, CliError> {
    match limit {
        None => Ok(Some(20)),
        Some(s) if s.eq_ignore_ascii_case("all") => Ok(None),
        Some(s) => s
            .parse::<usize>()
            .map(Some)
            .map_err(|_| CliError::usage(format!("--limit expects a number or 'all', got '{s}'"))),
    }
}

pub(crate) fn run(opts: FetchOpts<'_>) -> Result<(), CliError> {
    let limit = parse_limit(opts.limit)?;
    let checked_sel = opts.selection.map(check_selection).transpose()?;
    let rpt = Rpt::open(opts.file)?;
    let selected_report;
    let report = match checked_sel.as_deref() {
        Some(sel) => {
            selected_report = with_selection(rpt.report(), sel);
            &selected_report
        }
        None => rpt.report(),
    };

    let observer = StderrObserver {
        verbose: opts.verbose,
        quiet: opts.quiet || opts.json,
    };
    let (parameters, resolved) = params::build(report, opts.params, &observer)?;
    if resolved.is_empty() {
        let declared = params::declared(report);
        if !declared.is_empty() {
            observer.warn(&params::missing_values_warning(&declared));
        }
    }

    let (source, mode_label): (Box<dyn RowSource>, &'static str) = match opts.mode {
        DataMode::Db => {
            #[cfg(feature = "db")]
            {
                let resolver = rpt_datasource::live::Resolver::build(report)?;
                let selection = report
                    .data_definition
                    .record_selection
                    .as_ref()
                    .map(|f| f.0.as_str());
                let sql_exprs: Vec<(String, String)> = report
                    .data_definition
                    .sql_expression_fields()
                    .map(|(f, x)| (f.name.clone(), x.text.clone()))
                    .collect();
                let report_label = std::path::Path::new(opts.file)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| opts.file.to_string());
                let inputs = rpt_datasource::live::FetchInputs {
                    selection,
                    sql_exprs: &sql_exprs,
                    params: &parameters,
                };
                let comment = rpt_datasource::live::scope_comment(&report_label, "main");
                let src = rpt_datasource::live::fetch_scope(
                    report,
                    &inputs,
                    &resolver,
                    &observer,
                    Some(&comment),
                )?;
                (src, "db")
            }
            #[cfg(not(feature = "db"))]
            {
                let _ = &parameters;
                return Err(CliError::from(rpt_datasource::DatasourceError::Datasource(
                    "--db requested, but this build has no database drivers compiled in \
                     (rebuild with --features db-postgres, db-sqlite and/or db-mssql)"
                        .to_string(),
                )));
            }
        }
        DataMode::Saved | DataMode::Auto => match &report.saved_data {
            Some(sd) => {
                observer.info("datasource: embedded saved data");
                (
                    Box::new(SavedDataSource::from_report(sd, report)),
                    if matches!(opts.mode, DataMode::Saved) {
                        "saved"
                    } else {
                        "auto-saved"
                    },
                )
            }
            None => {
                if matches!(opts.mode, DataMode::Saved) {
                    observer.warn("--saved given, but the report has no saved data");
                } else {
                    observer.info("datasource: none (no saved data)");
                }
                (Box::new(EmptySource), "empty")
            }
        },
    };

    let raw_rows = source.rows();
    let fetched_rows = raw_rows.len();

    let (columns, out_rows, selected_rows, diagnostics) = if opts.raw {
        let cols: Vec<ColumnJson> = source
            .columns()
            .iter()
            .map(|c| ColumnJson {
                name: c.name.clone(),
                value_type: format!("{:?}", c.value_type),
            })
            .collect();
        (cols, raw_rows, fetched_rows, Vec::new())
    } else {
        let sink = CollectingSink::new();
        let dataset = build_dataset_opts(
            source.as_ref(),
            &report.data_definition,
            DatasetOptions {
                params: Some(&parameters),
                sink: Some(&sink),
                convert_null_fields: report.report_options.convert_null_field_to_default,
                ..Default::default()
            },
        );
        let cols: Vec<ColumnJson> = dataset
            .columns
            .iter()
            .map(|c| ColumnJson {
                name: c.name.clone(),
                value_type: format!("{:?}", c.value_type),
            })
            .collect();
        let rows: Vec<Row> = dataset.iter_detail_rows().into_iter().cloned().collect();
        let selected_rows = rows.len();
        let diags = sink.into_diagnostics();
        (cols, rows, selected_rows, diags)
    };

    let cap = limit.unwrap_or(out_rows.len());
    let shown = &out_rows[..cap.min(out_rows.len())];

    if opts.json {
        let json_rows = shown
            .iter()
            .map(|row| {
                columns
                    .iter()
                    .map(|c| {
                        row.get(&c.name)
                            .map(value_to_json)
                            .unwrap_or(serde_json::Value::Null)
                    })
                    .collect()
            })
            .collect();
        let diag_json = diagnostics
            .iter()
            .map(|d| DiagnosticJson {
                kind: format!("{:?}", d.kind),
                source: d.source.clone(),
                message: d.detail.clone(),
            })
            .collect();
        print_json(&FetchJson {
            file: opts.file,
            mode: mode_label,
            raw: opts.raw,
            fetched_rows,
            selected_rows,
            columns,
            rows: json_rows,
            diagnostics: diag_json,
        });
        return Ok(());
    }

    if !opts.quiet {
        for d in &diagnostics {
            eprintln!("WARN   data    {:?}: {}", d.kind, d.detail);
        }
    }

    println!(
        "{} ({mode_label}) — fetched {fetched_rows} row(s), selected {selected_rows} row(s), {} column(s)",
        opts.file,
        columns.len()
    );
    if columns.is_empty() {
        return Ok(());
    }
    let header: Vec<&str> = columns.iter().map(|c| c.name.as_str()).collect();
    println!("{}", header.join("\t"));
    for row in shown {
        let cells: Vec<String> = columns
            .iter()
            .map(|c| row.get(&c.name).map(value_to_text).unwrap_or_default())
            .collect();
        println!("{}", cells.join("\t"));
    }
    if shown.len() < out_rows.len() {
        println!(
            "… showing {} of {} row(s) (pass --limit all for every row)",
            shown.len(),
            out_rows.len()
        );
    }
    Ok(())
}

fn value_to_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) | Value::Currency(n) => n.to_string(),
        Value::Str(s) => s.clone(),
        Value::Date(d) => format!("{:04}-{:02}-{:02}", d.year, d.month, d.day),
        Value::Time(t) => format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second),
        Value::DateTime(d, t) => format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            d.year, d.month, d.day, t.hour, t.minute, t.second
        ),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(value_to_text)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Range {
            lo,
            hi,
            lo_incl,
            hi_incl,
        } => format!(
            "{}{}..{}{}",
            if *lo_incl { '[' } else { '(' },
            value_to_text(lo),
            value_to_text(hi),
            if *hi_incl { ']' } else { ')' },
        ),
        Value::Bytes(b) => format!("<{} bytes>", b.len()),
    }
}

fn value_to_json(v: &Value) -> serde_json::Value {
    match v {
        Value::Null => serde_json::Value::Null,
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::Number(n) | Value::Currency(n) => serde_json::Number::from_f64(*n)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        Value::Str(s) => serde_json::Value::String(s.clone()),
        Value::Date(_) | Value::Time(_) | Value::DateTime(_, _) | Value::Range { .. } => {
            serde_json::Value::String(value_to_text(v))
        }
        Value::Array(items) => serde_json::Value::Array(items.iter().map(value_to_json).collect()),
        Value::Bytes(b) => serde_json::Value::String(format!("<{} bytes>", b.len())),
    }
}
