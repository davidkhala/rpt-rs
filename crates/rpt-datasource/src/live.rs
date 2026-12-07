//! Live database connection resolution and scope fetching (native-only, feature-gated).

use crate::error::DatasourceError;
use crate::event::FetchObserver;
use crate::sources::{credential_sources, enumerate, scope_server_key, DataSource};
use rpt_data::{Column, EmptySource, Parameters, Row, RowSource, ScopeData};
use rpt_model::{Database, Report};
use rpt_query::SqlQuery;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

/// A live-database backend, selected by the connection URL's scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Driver {
    /// PostgreSQL (`postgres://` / `postgresql://`).
    Postgres,
    /// In-process SQLite (`sqlite://` / `sqlite3://`).
    Sqlite,
    /// SQL Server over TDS (`mssql://` / `sqlserver://`).
    MsSql,
}

impl Driver {
    /// Select the backend from a connection URL's scheme.
    ///
    /// # Errors
    ///
    /// Returns [`DatasourceError::Datasource`] if `url` has no `scheme://` prefix or uses an
    /// unsupported scheme.
    pub fn from_url(url: &str) -> Result<Driver, DatasourceError> {
        let scheme = match url.split_once("://") {
            Some((s, _)) if !s.is_empty() => s.to_ascii_lowercase(),
            _ => {
                return Err(DatasourceError::Datasource(format!(
                    "database URL must be scheme://… (e.g. postgres://user:pass@host:5432/db), got {url:?}"
                )))
            }
        };
        match scheme.as_str() {
            "postgres" | "postgresql" => Ok(Driver::Postgres),
            "sqlite" | "sqlite3" => Ok(Driver::Sqlite),
            "mssql" | "sqlserver" => Ok(Driver::MsSql),
            other => Err(DatasourceError::Datasource(format!(
                "unknown database URL scheme {other:?} (expected: postgres, sqlite, mssql)"
            ))),
        }
    }

    /// Canonical lowercase driver name.
    pub fn name(self) -> &'static str {
        match self {
            Driver::Postgres => "postgres",
            Driver::Sqlite => "sqlite",
            Driver::MsSql => "mssql",
        }
    }
}

/// The `"the <driver> driver is not available in this build"` message.
pub fn not_implemented(driver: Driver) -> String {
    format!(
        "the {} driver is not available in this build",
        driver.name()
    )
}

/// Redact passwords from a connection string for logging.
pub fn redacted_summary(conn: &str) -> String {
    conn.split_whitespace()
        .filter_map(redact_token)
        .collect::<Vec<_>>()
        .join(" ")
}

fn redact_token(tok: &str) -> Option<String> {
    if tok.to_ascii_lowercase().starts_with("password=") {
        return None;
    }
    if let Some(sep) = tok.find("://") {
        let (prefix, after) = tok.split_at(sep + 3);
        if let Some(at) = after.find('@') {
            let (userinfo, rest) = after.split_at(at);
            if let Some((user, _password)) = userinfo.split_once(':') {
                return Some(format!("{prefix}{user}:***{rest}"));
            }
        }
    }
    Some(tok.to_string())
}

const DB_URL_VARS: [&str; 2] = ["RPT_DB_URL", "DATABASE_URL"];

/// A resolved set of live connections: server `group_id` → `(Driver, connection URL)`. Built once
/// from the report + environment and validated up front before fetching or rendering.
#[derive(Debug)]
pub struct Resolver {
    by_server: HashMap<String, (Driver, String)>,
    query_seq: Cell<usize>,
}

impl Resolver {
    /// Resolve every credential-needing server in `report` to a connection URL from the environment
    /// (`RPT_DB_URL_<SERVER>`, plus `RPT_DB_URL`/`DATABASE_URL` when the report uses one server).
    ///
    /// # Errors
    ///
    /// Returns [`DatasourceError::Datasource`] when any required URL is missing or malformed.
    pub fn build(report: &Report) -> Result<Resolver, DatasourceError> {
        let needing = credential_sources(&enumerate(report));
        let allow_global = needing.len() == 1;
        let mut by_server = HashMap::new();
        let mut missing = Vec::new();
        for s in &needing {
            match env_url_for(s, allow_global)? {
                Some(entry) => {
                    by_server.insert(s.group_id(), entry);
                }
                None => missing.push(s.clone()),
            }
        }
        if !missing.is_empty() {
            return Err(DatasourceError::Datasource(missing_urls_error(
                &missing,
                allow_global,
            )));
        }
        Ok(Resolver {
            by_server,
            query_seq: Cell::new(0),
        })
    }

    /// Allocate the next 1-based query id for logging across main and subreport fetches.
    pub fn next_query_id(&self) -> usize {
        let n = self.query_seq.get() + 1;
        self.query_seq.set(n);
        n
    }

    fn get(&self, server_key: &str) -> Option<&(Driver, String)> {
        self.by_server.get(server_key)
    }
}

fn env_url_for(
    source: &DataSource,
    allow_global: bool,
) -> Result<Option<(Driver, String)>, DatasourceError> {
    let mut keys = vec![source.env_var()];
    if allow_global {
        keys.extend(DB_URL_VARS.iter().map(|s| (*s).to_string()));
    }
    for key in keys {
        if let Ok(url) = std::env::var(&key) {
            let url = url.trim();
            if !url.is_empty() {
                let driver = Driver::from_url(url)?;
                return Ok(Some((driver, url.to_string())));
            }
        }
    }
    Ok(None)
}

fn missing_urls_error(missing: &[DataSource], allow_global: bool) -> String {
    let mut msg = format!(
        "missing a database connection URL for {} data source(s). Set each in the environment \
         (the URL scheme selects the backend):\n",
        missing.len()
    );
    for s in missing {
        msg.push_str(&format!(
            "  {}\n    export {}='postgres://user:pass@host:5432/dbname'\n",
            s.describe(),
            s.env_var()
        ));
    }
    if allow_global {
        msg.push_str(
            "(this single-source report also accepts the generic RPT_DB_URL / DATABASE_URL.)\n",
        );
    }
    msg.push_str("Run `rpt-data sources <file>` to see this list.");
    msg
}

/// Build the SQL tracking comment for a report scope.
pub fn scope_comment(report_label: &str, scope: &str) -> String {
    format!("rpt-rs report={report_label:?} scope={scope}")
}

/// Report-derived inputs that shape a scope's fetch query.
#[derive(Debug)]
pub struct FetchInputs<'a> {
    /// Optional record-selection formula pushed into `WHERE` where translatable.
    pub selection: Option<&'a str>,
    /// SQL Expression fields (`(name, text)`) projected into the query.
    pub sql_exprs: &'a [(String, String)],
    /// Bound parameter values for the pushed-down `WHERE`.
    pub params: &'a Parameters,
}

/// Fetch one report scope's rows from its live connection (resolved by the scope's server).
///
/// # Errors
///
/// Returns [`DatasourceError`] if the connection is missing, the query cannot be built, the
/// required driver feature is not enabled, or the database query fails.
pub fn fetch_scope(
    report: &Report,
    inputs: &FetchInputs,
    resolver: &Resolver,
    observer: &dyn FetchObserver,
    comment: Option<&str>,
) -> Result<Box<dyn RowSource>, DatasourceError> {
    let database =
        rpt_query::prune_database(&report.database, &rpt_query::used_database_fields(report));
    let database = &database;
    let Some(server_key) = scope_server_key(database) else {
        observer.warn("no live datasource in this scope; using an empty dataset");
        return Ok(Box::new(EmptySource));
    };
    let (driver, url) = resolver.get(&server_key).ok_or_else(|| {
        DatasourceError::Datasource(format!(
            "internal: no resolved connection for server {server_key:?}"
        ))
    })?;

    observer.info(&format!(
        "datasource: {} ({})",
        driver.name(),
        redacted_summary(url)
    ));
    let fetched = match driver {
        #[cfg(feature = "db-postgres")]
        Driver::Postgres => {
            fetch_scope_postgres(database, inputs, url, resolver, observer, comment)
        }
        #[cfg(feature = "db-sqlite")]
        Driver::Sqlite => fetch_scope_sqlite(database, inputs, url, resolver, observer, comment),
        #[cfg(feature = "db-mssql")]
        Driver::MsSql => fetch_scope_mssql(database, inputs, url, resolver, observer, comment),
        #[allow(unreachable_patterns)]
        other => Err(DatasourceError::Datasource(not_implemented(*other))),
    };
    fetched.map_err(|e| e.against_source(&server_key))
}

#[allow(dead_code)]
fn log_query(qid: usize, query: &SqlQuery, selection: Option<&str>, observer: &dyn FetchObserver) {
    if observer.is_verbose() {
        observer.detail(&format!("[query {qid}] SQL: {}", query.sql));
        observer.detail(&format!("[query {qid}] columns: {}", query.columns.len()));
        if selection.is_some() {
            observer.detail(&format!(
                "[query {qid}] record-selection formula present: whatever the dialect can \
                 translate is in the SQL WHERE (see SQL), the rest is applied per-row in-engine"
            ));
        }
    }
    if !query.not_pushed.is_empty() {
        observer.warn(&format!(
            "[query {qid}] {} of the record selection's condition(s) could not be pushed to SQL \
             and are applied locally after the fetch, so the query reads more rows than the \
             report shows: {}",
            query.not_pushed.len(),
            query.not_pushed.join("; ")
        ));
    }
}

#[cfg(feature = "db-postgres")]
fn fetch_scope_postgres(
    database: &Database,
    inputs: &FetchInputs,
    url: &str,
    resolver: &Resolver,
    observer: &dyn FetchObserver,
    comment: Option<&str>,
) -> Result<Box<dyn RowSource>, DatasourceError> {
    use rpt_db_postgres::PostgresConn;
    use rpt_query::{build_query_full, Dialect};
    use std::time::Instant;

    let selection = inputs.selection;
    let param_pairs: Vec<(String, rpt_query::Value)> = inputs
        .params
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut query = build_query_full(
        database,
        inputs.sql_exprs,
        selection,
        &param_pairs,
        Dialect::Postgres,
    )
    .map_err(|e| DatasourceError::Datasource(e.to_string()))?;
    if let Some(c) = comment {
        query = query.with_comment(c);
    }
    let qid = resolver.next_query_id();
    let t0 = Instant::now();
    observer.info("connecting to PostgreSQL (blocks until the server responds)…");
    let mut conn = PostgresConn::connect(url)?;
    conn.ping().map_err(|e| DatasourceError::Db {
        context: "healthcheck (SELECT 1) failed".to_string(),
        hint: e.hint(),
        source: Box::new(e),
    })?;
    let ping_ms = t0.elapsed().as_millis();
    let version = conn
        .server_version()
        .unwrap_or_else(|| "unknown".to_string());
    observer.info(&format!(
        "healthcheck OK: PostgreSQL {version} ({ping_ms} ms)"
    ));
    log_query(qid, &query, selection, observer);
    observer.info(&format!(
        "[query {qid}] executing SQL query ({} column(s) across {} table(s)) — waiting for the \
         server; this blocks until every row is returned",
        query.columns.len(),
        database.tables.len(),
    ));

    let t1 = Instant::now();
    let source = conn.run_typed(&query, database)?;
    observer.info(&format!(
        "[query {qid}] fetched {} row(s) in {} ms",
        source.rows().len(),
        t1.elapsed().as_millis()
    ));
    Ok(Box::new(source))
}

#[cfg(feature = "db-sqlite")]
fn fetch_scope_sqlite(
    database: &Database,
    inputs: &FetchInputs,
    url: &str,
    resolver: &Resolver,
    observer: &dyn FetchObserver,
    comment: Option<&str>,
) -> Result<Box<dyn RowSource>, DatasourceError> {
    use rpt_db_sqlite::{DbError, SqliteConn};
    use rpt_query::{build_query_full, Dialect};
    use std::time::Instant;

    let param_pairs: Vec<(String, rpt_query::Value)> = inputs
        .params
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let conn = SqliteConn::open(url)?;
    let mut query = build_query_full(
        database,
        inputs.sql_exprs,
        inputs.selection,
        &param_pairs,
        Dialect::Sqlite,
    )
    .map_err(|e| DbError::no_query(e.to_string()))?;
    if let Some(c) = comment {
        query = query.with_comment(c);
    }
    let qid = resolver.next_query_id();
    log_query(qid, &query, inputs.selection, observer);
    observer.info(&format!(
        "[query {qid}] executing SQL query ({} column(s) across {} table(s)) — reading rows",
        query.columns.len(),
        database.tables.len(),
    ));
    let t1 = Instant::now();
    let source = conn.run(&query)?;
    observer.info(&format!(
        "[query {qid}] fetched {} row(s) in {} ms",
        source.rows().len(),
        t1.elapsed().as_millis()
    ));
    Ok(Box::new(source))
}

#[cfg(feature = "db-mssql")]
fn fetch_scope_mssql(
    database: &Database,
    inputs: &FetchInputs,
    url: &str,
    resolver: &Resolver,
    observer: &dyn FetchObserver,
    comment: Option<&str>,
) -> Result<Box<dyn RowSource>, DatasourceError> {
    use rpt_db_mssql::MssqlConn;
    use rpt_query::{build_query_full, Dialect};
    use std::time::Instant;

    let selection = inputs.selection;
    let param_pairs: Vec<(String, rpt_query::Value)> = inputs
        .params
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut query = build_query_full(
        database,
        inputs.sql_exprs,
        selection,
        &param_pairs,
        Dialect::MsSql,
    )
    .map_err(|e| DatasourceError::Datasource(e.to_string()))?;
    if let Some(c) = comment {
        query = query.with_comment(c);
    }
    let qid = resolver.next_query_id();
    let t0 = Instant::now();
    observer.info("connecting to SQL Server (blocks until the server responds)…");
    let mut conn = MssqlConn::open(url)?;
    conn.ping().map_err(|e| DatasourceError::Db {
        context: "healthcheck (SELECT 1) failed".to_string(),
        hint: e.hint(),
        source: Box::new(e),
    })?;
    let version = conn
        .server_version()
        .unwrap_or_else(|| "unknown".to_string());
    observer.info(&format!(
        "healthcheck OK: {version} ({} ms)",
        t0.elapsed().as_millis()
    ));
    log_query(qid, &query, selection, observer);
    observer.info(&format!(
        "[query {qid}] executing SQL query ({} column(s) across {} table(s)) — waiting for the \
         server; this blocks until every row is returned",
        query.columns.len(),
        database.tables.len(),
    ));
    let t1 = Instant::now();
    let source = conn.run(&query)?;
    observer.info(&format!(
        "[query {qid}] fetched {} row(s) in {} ms",
        source.rows().len(),
        t1.elapsed().as_millis()
    ));
    Ok(Box::new(source))
}

/// An in-memory [`RowSource`] backing the subreport fetch cache.
#[derive(Debug, Clone)]
pub struct CachedRows {
    columns: Arc<Vec<Column>>,
    rows: Arc<Vec<Row>>,
}

impl CachedRows {
    fn capture(src: &dyn RowSource) -> CachedRows {
        CachedRows {
            columns: Arc::new(src.columns().to_vec()),
            rows: Arc::new(src.rows()),
        }
    }
}

impl RowSource for CachedRows {
    fn columns(&self) -> &[Column] {
        &self.columns
    }

    fn rows(&self) -> Vec<Row> {
        (*self.rows).clone()
    }
}

/// A [`ScopeData`] that fetches each subreport scope's rows from its own live connection, memoizing
/// identical queries across repeated subreport instances.
pub struct LiveScopeData<'a> {
    /// Pre-validated connection resolver.
    pub resolver: &'a Resolver,
    /// Observer receiving connection, SQL, and fallback logs.
    pub observer: &'a dyn FetchObserver,
    /// Parameter values bound into each subreport's pushed-down `WHERE`.
    pub params: &'a Parameters,
    /// Report label used in SQL tracking comments.
    pub report_label: &'a str,
    /// Per-run fetch memo keyed by scope query fingerprint.
    pub cache: RefCell<HashMap<u64, CachedRows>>,
}

impl std::fmt::Debug for LiveScopeData<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveScopeData")
            .field("resolver", &self.resolver)
            .field("params", &self.params)
            .field("report_label", &self.report_label)
            .finish_non_exhaustive()
    }
}

impl ScopeData for LiveScopeData<'_> {
    fn rows_for(&self, report: &Report) -> Option<Box<dyn RowSource>> {
        let server_key = scope_server_key(&report.database)?;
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
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            server_key.hash(&mut h);
            selection.hash(&mut h);
            sql_exprs.hash(&mut h);
            format!("{:?}", report.database).hash(&mut h);
            h.finish()
        };
        if let Some(hit) = self.cache.borrow().get(&key) {
            self.observer
                .detail("subreport datasource: reusing a cached fetch (identical query)");
            return Some(Box::new(hit.clone()));
        }
        let title = report.summary_info.title.trim();
        let scope = if title.is_empty() {
            "subreport".to_string()
        } else {
            format!("subreport:{title}")
        };
        let comment = scope_comment(self.report_label, &scope);
        let inputs = FetchInputs {
            selection,
            sql_exprs: &sql_exprs,
            params: self.params,
        };
        match fetch_scope(
            report,
            &inputs,
            self.resolver,
            self.observer,
            Some(&comment),
        ) {
            Ok(src) => {
                let cached = CachedRows::capture(src.as_ref());
                self.cache.borrow_mut().insert(key, cached.clone());
                Some(Box::new(cached))
            }
            Err(e) => {
                self.observer.warn(&format!(
                    "subreport datasource unavailable ({e}); using saved data"
                ));
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_from_url_scheme() {
        assert_eq!(
            Driver::from_url("postgres://u:p@h:5432/db").unwrap(),
            Driver::Postgres
        );
        assert_eq!(
            Driver::from_url("postgresql://h/db").unwrap(),
            Driver::Postgres
        );
        assert_eq!(
            Driver::from_url("sqlite:///tmp/x.db").unwrap(),
            Driver::Sqlite
        );
        assert_eq!(Driver::from_url("sqlserver://h/db").unwrap(), Driver::MsSql);
        assert!(Driver::from_url("mysql://h/db").is_err());
        assert!(Driver::from_url("mariadb://h/db").is_err());
        assert!(Driver::from_url("oracle://h/db").is_err());
        assert!(Driver::from_url("host=h dbname=db").is_err());
    }

    #[test]
    fn unavailable_driver_message_names_the_driver() {
        assert!(not_implemented(Driver::MsSql).contains("not available in this build"));
        assert!(not_implemented(Driver::MsSql).contains("mssql"));
    }

    #[test]
    fn sqlite_pushes_translatable_selection_and_reports_untranslatable_conjuncts() {
        use rpt_query::{build_query_full, Dialect};
        let database = Database {
            tables: vec![rpt_model::Table {
                name: "countries".into(),
                alias: "countries".into(),
                data_fields: vec![rpt_model::DbFieldDef {
                    name: "id".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let pushed_only = build_query_full(
            &database,
            &[],
            Some("{countries.id} > 1"),
            &[],
            Dialect::Sqlite,
        )
        .unwrap();
        assert!(pushed_only.sql.contains("WHERE"), "{}", pushed_only.sql);
        assert!(pushed_only.not_pushed.is_empty());

        let partial = build_query_full(
            &database,
            &[],
            Some("{countries.id} > 1 and {@flag} = 1"),
            &[],
            Dialect::Sqlite,
        )
        .unwrap();
        assert!(partial.sql.contains("WHERE"), "{}", partial.sql);
        assert_eq!(partial.not_pushed, vec!["{@flag} = 1".to_string()]);
    }

    #[test]
    fn redaction_hides_password_in_both_forms() {
        let libpq = redacted_summary("host=db user=rpt password=secret dbname=sales");
        assert_eq!(libpq, "host=db user=rpt dbname=sales");
        assert!(!libpq.contains("secret"));

        let url = redacted_summary("postgres://rpt:secret@db.internal:5432/sales");
        assert_eq!(url, "postgres://rpt:***@db.internal:5432/sales");
        assert!(!url.contains("secret"));

        assert_eq!(
            redacted_summary("postgres://rpt@db/sales"),
            "postgres://rpt@db/sales"
        );
    }
}
