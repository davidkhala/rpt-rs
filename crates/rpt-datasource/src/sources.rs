//! Unified report data-source and table enumeration across main and subreport scopes.

use rpt_model::{ConnectionInfo, Database, Report, Table};

/// A distinct data source (connection) a report reads from, grouped by server across main and
/// subreport scopes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataSource {
    /// Server description (`QE_ServerDescription`), when declared.
    pub server: Option<String>,
    /// Database name (`QE_DatabaseName`), when declared.
    pub database: Option<String>,
    /// `QE_DatabaseType` display string (e.g. `"PostgreSQL"`, `"ODBC (RDO)"`, `"Field Definitions Only"`).
    pub db_type: Option<String>,
    /// Driver DLL (`Database_DLL`), when declared.
    pub driver: Option<String>,
    /// Stored connection user name, when non-empty.
    pub user: Option<String>,
    /// Connection kind label (formatted [`ConnectionInfoKind`](rpt_model::ConnectionInfoKind)).
    pub kind: String,
    /// How many tables (across main + subreports) draw from this source.
    pub table_count: usize,
    /// Deduped table labels read through this source (`alias` in main, `alias @ <subreport>` in a subreport).
    pub tables: Vec<String>,
}

/// One table declared in the report or one of its subreports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableEntry {
    /// The table alias used in formulas and generated SQL.
    pub alias: String,
    /// The underlying table or command name.
    pub name: String,
    /// Schema/catalog-qualified name when recorded.
    pub qualified_name: Option<String>,
    /// `true` when the table is backed by a stored SQL Command (`Table.command_text`).
    pub is_command: bool,
    /// Name of the subreport owning this table, or `None` for the main report.
    pub subreport: Option<String>,
}

impl DataSource {
    /// Returns `true` when this source represents a live server/database requiring credentials
    /// (as opposed to a field-definitions-only or empty descriptor).
    pub fn needs_credentials(&self) -> bool {
        let is_field_defs = self
            .db_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("Field Definitions Only"));
        !is_field_defs && (self.server.is_some() || self.database.is_some())
    }

    /// A one-line human description for logs and listings.
    pub fn describe(&self) -> String {
        let server = self.server.as_deref().unwrap_or("?");
        let db = self.database.as_deref().unwrap_or("?");
        let ty = self.db_type.as_deref().unwrap_or("?");
        format!(
            "{server}/{db} [{ty}] ({} table{})",
            self.table_count,
            if self.table_count == 1 { "" } else { "s" }
        )
    }

    /// The environment variable that supplies this source's connection URL, keyed by server
    /// (e.g. `Sales DB` → `RPT_DB_URL_SALES_DB`).
    pub fn env_var(&self) -> String {
        format!("RPT_DB_URL_{}", self.env_key())
    }

    /// The server-based grouping identity: the server description, or the database name when there
    /// is no server. Sources sharing a `group_id` collapse into one connection.
    pub fn group_id(&self) -> String {
        self.server
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| self.database.clone().filter(|s| !s.is_empty()))
            .unwrap_or_default()
    }

    fn env_key(&self) -> String {
        let key = sanitize_env_key(&self.group_id());
        if key.is_empty() {
            "DEFAULT".to_string()
        } else {
            key
        }
    }
}

/// Uppercase, keep `[A-Z0-9]`, collapse every other run into a single `_`, and trim edge `_`.
fn sanitize_env_key(s: &str) -> String {
    let mut out = String::new();
    let mut pending_underscore = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_underscore && !out.is_empty() {
                out.push('_');
            }
            pending_underscore = false;
            out.push(ch.to_ascii_uppercase());
        } else {
            pending_underscore = true;
        }
    }
    out
}

/// Filter `sources` down to those requiring live database credentials.
pub fn credential_sources(sources: &[DataSource]) -> Vec<DataSource> {
    sources
        .iter()
        .filter(|s| s.needs_credentials())
        .cloned()
        .collect()
}

/// Read a non-empty connection attribute by key.
fn attr<'a>(conn: &'a ConnectionInfo, key: &str) -> Option<&'a str> {
    conn.attributes
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .filter(|s| !s.is_empty())
}

/// Whether a table is a stored SQL Command rather than a plain table.
pub(crate) fn is_command(t: &Table) -> bool {
    matches!(&t.command_text, Some(c) if !c.trim().is_empty())
}

fn table_label(alias: &str, subreport: Option<&str>) -> String {
    match subreport {
        Some(s) => format!("{alias} @ {s}"),
        None => alias.to_string(),
    }
}

fn identity(conn: &ConnectionInfo) -> DataSource {
    DataSource {
        server: attr(conn, "QE_ServerDescription").map(str::to_string),
        database: attr(conn, "QE_DatabaseName").map(str::to_string),
        db_type: attr(conn, "QE_DatabaseType").map(str::to_string),
        driver: attr(conn, "Database_DLL").map(str::to_string),
        user: conn.user_name.clone().filter(|s| !s.is_empty()),
        kind: format!("{:?}", conn.kind),
        table_count: 0,
        tables: Vec::new(),
    }
}

/// Enumerate the distinct data sources a report uses, across the main report and all subreports.
pub fn enumerate(report: &Report) -> Vec<DataSource> {
    let mut acc: Vec<DataSource> = Vec::new();
    collect_sources(report, None, &mut acc);
    acc
}

fn collect_sources(report: &Report, subreport: Option<&str>, acc: &mut Vec<DataSource>) {
    for t in &report.database.tables {
        let id = identity(&t.connection);
        let gid = id.group_id();
        let label = table_label(&t.alias, subreport);
        match acc.iter_mut().find(|d| d.group_id() == gid) {
            Some(existing) => {
                existing.table_count += 1;
                if existing.database.as_deref().unwrap_or("").is_empty() && id.database.is_some() {
                    existing.database = id.database;
                }
                if existing.driver.as_deref().unwrap_or("").is_empty() && id.driver.is_some() {
                    existing.driver = id.driver;
                }
                if existing.user.as_deref().unwrap_or("").is_empty() && id.user.is_some() {
                    existing.user = id.user;
                }
                if !existing
                    .tables
                    .iter()
                    .any(|existing_label| existing_label == &label)
                {
                    existing.tables.push(label);
                }
            }
            None => acc.push(DataSource {
                table_count: 1,
                tables: vec![label],
                ..id
            }),
        }
    }
    for sr in &report.subreports {
        collect_sources(&sr.report, Some(&sr.name), acc);
    }
}

/// Enumerate every table across the main report and all nested subreports.
pub fn enumerate_tables(report: &Report) -> Vec<TableEntry> {
    let mut out = Vec::new();
    collect_tables(report, None, &mut out);
    out
}

fn collect_tables(report: &Report, subreport: Option<&str>, out: &mut Vec<TableEntry>) {
    for t in &report.database.tables {
        out.push(TableEntry {
            alias: t.alias.clone(),
            name: t.name.clone(),
            qualified_name: t.qualified_name.clone(),
            is_command: is_command(t),
            subreport: subreport.map(str::to_string),
        });
    }
    for sr in &report.subreports {
        collect_tables(&sr.report, Some(&sr.name), out);
    }
}

/// The server key of a report scope (its first credential-needing table's server), or `None` when
/// the scope has no live tables.
pub fn scope_server_key(database: &Database) -> Option<String> {
    database.tables.iter().find_map(|t| {
        let id = identity(&t.connection);
        id.needs_credentials().then(|| id.group_id())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(server: &str, db: &str, ty: &str) -> ConnectionInfo {
        ConnectionInfo {
            attributes: vec![
                ("QE_ServerDescription".into(), server.into()),
                ("QE_DatabaseName".into(), db.into()),
                ("QE_DatabaseType".into(), ty.into()),
            ],
            ..Default::default()
        }
    }

    fn report_with(conns: &[ConnectionInfo]) -> Report {
        Report {
            database: Database {
                tables: conns
                    .iter()
                    .enumerate()
                    .map(|(i, c)| Table {
                        name: format!("t{i}"),
                        alias: format!("t{i}"),
                        connection: c.clone(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn sources_grouped_by_server_across_scopes() {
        let mut report = report_with(&[
            conn("db1", "app", "PostgreSQL"),
            conn("db2", "app", "PostgreSQL"),
        ]);
        report.subreports = vec![rpt_model::Subreport {
            name: "s".into(),
            report: Box::new(report_with(&[conn("db1", "", "PostgreSQL")])),
            ..Default::default()
        }];

        let sources = enumerate(&report);
        assert_eq!(sources.len(), 2, "grouped by server, not server+db");
        let db1 = sources
            .iter()
            .find(|s| s.server.as_deref() == Some("db1"))
            .unwrap();
        assert_eq!(db1.table_count, 2, "main + subreport table on db1");
        assert_eq!(db1.tables, vec!["t0", "t0 @ s"]);
    }

    #[test]
    fn env_var_is_server_keyed() {
        let sources = enumerate(&report_with(&[conn("Sales DB", "sales", "ODBC (RDO)")]));
        assert_eq!(sources[0].env_var(), "RPT_DB_URL_SALES_DB");
    }

    #[test]
    fn credential_sources_excludes_field_definitions() {
        let sources = enumerate(&report_with(&[conn("", "", "Field Definitions Only")]));
        assert!(credential_sources(&sources).is_empty());
    }

    #[test]
    fn scope_server_key_reads_first_live_table() {
        let report = report_with(&[conn("Sales DB", "sales", "ODBC (RDO)")]);
        assert_eq!(
            scope_server_key(&report.database).as_deref(),
            Some("Sales DB")
        );
    }
}
