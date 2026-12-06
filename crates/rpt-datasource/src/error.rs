//! Typed errors for data-layer orchestration.

/// A failure in datasource enumeration, parameter coercion, selection validation, or live DB
/// fetching.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DatasourceError {
    /// Resolving a datasource failed: malformed URL/scheme, missing connection URL, unimplemented
    /// driver, or invalid query build.
    #[error("datasource error: {0}")]
    Datasource(String),
    /// A report parameter value could not be coerced to its declared type or cardinality.
    #[error("parameter error: {0}")]
    Params(String),
    /// A record-selection formula is empty or not valid Crystal syntax.
    #[error("selection error: {0}")]
    Selection(String),
    /// A database driver failed (connection, healthcheck, or query).
    #[cfg(feature = "db")]
    #[error("{context}")]
    Db {
        /// What was being attempted.
        context: String,
        /// The driver's own error.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
        /// Extra lines a reporter prints beneath the message (e.g. failing SQL statement).
        hint: Option<String>,
    },
}

impl DatasourceError {
    /// Tag a database error with the data source label it occurred against.
    #[cfg(feature = "db")]
    #[must_use]
    pub fn against_source(mut self, label: &str) -> DatasourceError {
        if let DatasourceError::Db { context, .. } = &mut self {
            *context = format!("{context} from data source `{label}`");
        }
        self
    }

    /// Extra lines a reporter may print beneath this error's message, if available.
    pub fn hint(&self) -> Option<&str> {
        match self {
            #[cfg(feature = "db")]
            DatasourceError::Db { hint, .. } => hint.as_deref(),
            _ => None,
        }
    }
}

#[cfg(feature = "db-postgres")]
impl From<rpt_db_postgres::DbError> for DatasourceError {
    fn from(e: rpt_db_postgres::DbError) -> DatasourceError {
        DatasourceError::Db {
            context: "database error".to_string(),
            hint: e.hint(),
            source: Box::new(e),
        }
    }
}

#[cfg(feature = "db-mssql")]
impl From<rpt_db_mssql::DbError> for DatasourceError {
    fn from(e: rpt_db_mssql::DbError) -> DatasourceError {
        DatasourceError::Db {
            context: "database error".to_string(),
            hint: e.hint(),
            source: Box::new(e),
        }
    }
}

#[cfg(feature = "db-sqlite")]
impl From<rpt_db_sqlite::DbError> for DatasourceError {
    fn from(e: rpt_db_sqlite::DbError) -> DatasourceError {
        DatasourceError::Db {
            context: "database error".to_string(),
            hint: e.hint(),
            source: Box::new(e),
        }
    }
}
