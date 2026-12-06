//! Integration tests for the `rpt-data` binary.
#![allow(missing_docs)]

use std::process::Command;

const RPT_DATA: &str = env!("CARGO_BIN_EXE_rpt-data");

fn stdout_of(args: &[&str]) -> String {
    let out = Command::new(RPT_DATA)
        .args(args)
        .output()
        .expect("run rpt-data");
    assert!(
        out.status.success(),
        "`rpt-data {args:?}` exited {}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf-8 output")
}

#[test]
fn version_and_help_carry_manifest_version() {
    let expected = format!("rpt-data {}", env!("CARGO_PKG_VERSION"));
    for flag in ["-V", "--version"] {
        assert_eq!(stdout_of(&[flag]).trim_end(), expected);
    }
    assert_ne!(env!("CARGO_PKG_VERSION"), "0.0.0");

    let help = stdout_of(&["--help"]);
    assert!(
        help.starts_with(&expected),
        "{:?}",
        help.lines().next().unwrap_or_default()
    );
}

#[test]
fn offline_subcommands_run_on_saved_fixture() {
    let path = rpt_test_support::fixture("tests/fixtures/reports/worrall/AlphaISOsByCountry.rpt");
    if !path.is_file() {
        eprintln!("skipping: fixture not present");
        return;
    }
    let p = path.to_str().unwrap();

    let sources: serde_json::Value =
        serde_json::from_str(&stdout_of(&["sources", p, "--json"])).unwrap();
    assert!(sources["tables"].as_array().is_some());

    let sql: serde_json::Value = serde_json::from_str(&stdout_of(&["sql", p, "--json"])).unwrap();
    assert!(sql["queries"].as_array().is_some());

    let formulas: serde_json::Value =
        serde_json::from_str(&stdout_of(&["formulas", p, "--json"])).unwrap();
    assert!(formulas["formulas"].as_array().is_some());

    let fetched: serde_json::Value =
        serde_json::from_str(&stdout_of(&["fetch", p, "--saved", "--json"])).unwrap();
    assert_eq!(fetched["mode"], "saved");
    assert!(fetched["fetchedRows"].as_u64().unwrap_or(0) > 0);
}

#[cfg(feature = "db-sqlite")]
#[test]
fn fetch_db_executes_against_sqlite_without_renderer() {
    let path = rpt_test_support::fixture("tests/meridian/reports/probes/20_basic_syntax.rpt");
    if !path.is_file() {
        eprintln!("skipping: meridian fixture not present");
        return;
    }
    let rpt = rpt_reader::Rpt::open(&path).expect("open meridian probe fixture");
    let report = rpt.report();
    assert!(
        !report.database.tables.is_empty(),
        "fixture must declare database tables"
    );

    let db_path = std::env::temp_dir().join(format!(
        "rpt-data-cli-sqlite-test-{}.db",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&db_path);
    {
        let conn = rusqlite::Connection::open(&db_path).expect("create temp sqlite db");
        for table in &report.database.tables {
            if table
                .command_text
                .as_deref()
                .is_some_and(|c| !c.trim().is_empty())
            {
                continue;
            }
            let cols: Vec<String> = table
                .data_fields
                .iter()
                .map(|f| {
                    let sql_ty = if f.value_type.is_numeric() {
                        "REAL"
                    } else if matches!(f.value_type, rpt_reader::model::FieldValueType::Boolean) {
                        "INTEGER"
                    } else {
                        "TEXT"
                    };
                    format!("\"{}\" {sql_ty}", f.name.replace('"', "\"\""))
                })
                .collect();
            if cols.is_empty() {
                continue;
            }
            let ddl = format!(
                "CREATE TABLE \"{}\" ({});",
                table.name.replace('"', "\"\""),
                cols.join(", ")
            );
            conn.execute_batch(&ddl).expect("create table");

            let col_names: Vec<String> = table
                .data_fields
                .iter()
                .map(|f| format!("\"{}\"", f.name.replace('"', "\"\"")))
                .collect();
            let col_vals: Vec<&'static str> = table
                .data_fields
                .iter()
                .map(|f| {
                    if f.value_type.is_numeric()
                        || matches!(f.value_type, rpt_reader::model::FieldValueType::Boolean)
                    {
                        "1"
                    } else {
                        "'sample'"
                    }
                })
                .collect();
            let ins = format!(
                "INSERT INTO \"{}\" ({}) VALUES ({});",
                table.name.replace('"', "\"\""),
                col_names.join(", "),
                col_vals.join(", ")
            );
            conn.execute_batch(&ins).expect("insert seed row");
        }
    }

    // Use two slashes (`sqlite://`) so Windows drive paths (`C:\...`) and POSIX paths (`/tmp/...`)
    // both resolve cleanly after `crates/rpt-db-sqlite` strips `//`.
    let url = format!("sqlite://{}", db_path.display());
    let out = Command::new(RPT_DATA)
        .args(["fetch", path.to_str().unwrap(), "--db", "--json", "--raw"])
        .env("RPT_DB_URL", &url)
        .output()
        .expect("run rpt-data fetch --db");
    let _ = std::fs::remove_file(&db_path);

    assert!(
        out.status.success(),
        "rpt-data fetch --db failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("valid JSON output from fetch");
    assert_eq!(parsed["mode"], "db");
    assert!(
        parsed["fetchedRows"].as_u64().unwrap_or(0) >= 1,
        "expected >= 1 fetched row, got {parsed}"
    );
}
