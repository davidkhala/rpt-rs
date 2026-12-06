//! # rpt-datasource — data-layer orchestration
//!
//! Target-agnostic data-layer facade over [`rpt_model`], [`rpt_formula`], [`rpt_query`], and
//! [`rpt_data`]:
//! - [`sources`]: enumerate and deduplicate report data sources and tables across scopes.
//! - [`params`]: parse and coerce `Name=Value` parameters against declared report parameters.
//! - [`selection`]: validate and combine record-selection formulas.
//! - [`plan`]: plan every SQL query a report can issue (generated `SELECT`, stored SQL Commands,
//!   and SQL Expression fields) with parameter binding and push-down reporting.
//! - [`live`] (enabled by `db` via `db-postgres` / `db-sqlite` / `db-mssql`): resolve environment
//!   connection URLs and fetch live [`RowSource`](rpt_data::RowSource)s across main and subreport
//!   scopes.

#[cfg(all(
    feature = "db",
    not(any(feature = "db-postgres", feature = "db-sqlite", feature = "db-mssql"))
))]
compile_error!(
    "the `db` feature is the shared live-DB machinery, not a build on its own: enable a driver \
     (`db-postgres`, `db-sqlite` and/or `db-mssql`), which turns `db` on, or none of them for a DB-free build"
);

pub mod error;
pub mod event;
#[cfg(feature = "db")]
pub mod live;
pub mod params;
pub mod plan;
pub mod selection;
pub mod sources;

pub use error::DatasourceError;
pub use event::{FetchObserver, NoopObserver};
pub use rpt_query::Dialect;
