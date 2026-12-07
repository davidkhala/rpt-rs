//! SQL query planning: build every SQL statement a report can issue against its database, with
//! provenance, parameter binding, and push-down reporting.

use crate::error::DatasourceError;
use crate::sources::{self, DataSource, TableEntry};
use rpt_data::Parameters;
use rpt_model::Report;
use rpt_query::{build_query_for_report, Dialect, SqlQuery};

/// The provenance category of a planned SQL statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryKind {
    /// Engine-generated join `SELECT` (built from tables + links + pushed-down selection).
    Generated,
    /// Stored SQL Command (`Table.command_text`) written verbatim by the report author.
    Command,
    /// SQL Expression field (`ISQLExpressionField`) evaluated on the database server.
    SqlExpression,
}

/// One SQL statement in a [`QueryPlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedQuery {
    /// Where this SQL comes from (e.g. `"Main data query"`, `"Command table: sales"`).
    pub source: String,
    /// Provenance category.
    pub kind: QueryKind,
    /// SQL dialect rendered for generated queries (`None` for verbatim stored SQL).
    pub dialect: Option<Dialect>,
    /// Table aliases projected by a generated query; empty for stored commands and expressions.
    pub tables: Vec<String>,
    /// The SQL text.
    pub sql: String,
    /// Selection conjuncts that could not be translated into `WHERE` for `dialect` and must be
    /// evaluated locally after fetching rows.
    pub not_pushed: Vec<String>,
}

/// The complete offline SQL plan for a report and all of its subreports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryPlan {
    /// Deduplicated data sources across all report scopes.
    pub sources: Vec<DataSource>,
    /// Every declared table across all report scopes.
    pub tables: Vec<TableEntry>,
    /// Planned generated queries, stored commands, and SQL expression fields.
    pub queries: Vec<PlannedQuery>,
    /// Non-empty query-build errors encountered for scopes that declare tables.
    pub errors: Vec<String>,
}

/// Canonical lowercase name for a SQL [`Dialect`].
pub fn dialect_name(d: Dialect) -> &'static str {
    match d {
        Dialect::Postgres => "postgres",
        Dialect::Sqlite => "sqlite",
        Dialect::MsSql => "mssql",
    }
}

/// Parse a `--dialect` string (`postgres` / `sqlite` / `mssql`), defaulting to PostgreSQL when
/// omitted.
///
/// # Errors
///
/// Returns [`DatasourceError::Datasource`] for an unrecognized dialect name.
pub fn parse_dialect(name: Option<&str>) -> Result<Dialect, DatasourceError> {
    match name.map(str::to_ascii_lowercase).as_deref() {
        None | Some("postgres") | Some("postgresql") | Some("pg") => Ok(Dialect::Postgres),
        Some("sqlite") => Ok(Dialect::Sqlite),
        Some("mssql") | Some("sqlserver") | Some("tsql") => Ok(Dialect::MsSql),
        Some(other) => Err(DatasourceError::Datasource(format!(
            "unknown --dialect '{other}' (expected postgres, sqlite, or mssql)"
        ))),
    }
}

/// Build the full SQL query plan for `report` and its subreports, binding `params` into pushed-down
/// `WHERE` clauses for `dialect`.
pub fn plan_queries(report: &Report, params: &Parameters, dialect: Dialect) -> QueryPlan {
    let sources = sources::enumerate(report);
    let tables = sources::enumerate_tables(report);
    let param_pairs: Vec<(String, rpt_query::Value)> =
        params.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut queries = Vec::new();
    let mut errors = Vec::new();
    collect_queries(
        report,
        None,
        &param_pairs,
        dialect,
        &mut queries,
        &mut errors,
    );
    QueryPlan {
        sources,
        tables,
        queries,
        errors,
    }
}

fn source_prefix(subreport: Option<&str>) -> String {
    match subreport {
        Some(s) => format!("Subreport '{s}' › "),
        None => String::new(),
    }
}

fn query_tables(q: &SqlQuery) -> Vec<String> {
    let mut seen = Vec::new();
    for c in &q.columns {
        if !c.alias.is_empty() && !seen.contains(&c.alias) {
            seen.push(c.alias.clone());
        }
    }
    seen
}

fn collect_queries(
    report: &Report,
    subreport: Option<&str>,
    param_pairs: &[(String, rpt_query::Value)],
    dialect: Dialect,
    queries: &mut Vec<PlannedQuery>,
    errors: &mut Vec<String>,
) {
    let prefix = source_prefix(subreport);

    let sql_exprs: Vec<(String, String)> = report
        .data_definition
        .sql_expression_fields()
        .map(|(fd, x)| (fd.name.clone(), x.text.clone()))
        .collect();
    let selection = report
        .data_definition
        .record_selection
        .as_ref()
        .map(|f| f.0.as_str());
    match build_query_for_report(report, &sql_exprs, selection, param_pairs, dialect) {
        Ok(q) => {
            let tables = query_tables(&q);
            queries.push(PlannedQuery {
                source: format!("{prefix}Main data query"),
                kind: QueryKind::Generated,
                dialect: Some(dialect),
                tables,
                sql: q.sql,
                not_pushed: q.not_pushed,
            });
        }
        Err(e) if !report.database.tables.is_empty() => {
            errors.push(format!("{prefix}Main data query: {e}"));
        }
        Err(_) => {}
    }

    for t in &report.database.tables {
        if let Some(cmd) = &t.command_text {
            if !cmd.trim().is_empty() {
                queries.push(PlannedQuery {
                    source: format!("{prefix}Command table: {}", t.alias),
                    kind: QueryKind::Command,
                    dialect: None,
                    tables: Vec::new(),
                    sql: cmd.clone(),
                    not_pushed: Vec::new(),
                });
            }
        }
    }

    for (fd, x) in report.data_definition.sql_expression_fields() {
        queries.push(PlannedQuery {
            source: format!("{prefix}SQL Expression field: {}", fd.name),
            kind: QueryKind::SqlExpression,
            dialect: None,
            tables: Vec::new(),
            sql: x.text.clone(),
            not_pushed: Vec::new(),
        });
    }

    for sub in &report.subreports {
        collect_queries(
            &sub.report,
            Some(&sub.name),
            param_pairs,
            dialect,
            queries,
            errors,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rpt_formula::eval::Value;
    use rpt_model::{
        Database, DbFieldDef, FieldDef, FieldKindData, FieldValueType, Formula, SqlExpressionField,
        Subreport, Table, TableJoinKind, TableLink, TableLinkOperator,
    };

    fn table(name: &str, fields: &[&str]) -> Table {
        Table {
            name: name.into(),
            alias: name.into(),
            data_fields: fields
                .iter()
                .map(|n| DbFieldDef {
                    name: (*n).into(),
                    value_type: FieldValueType::String,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn dialect_names_resolve_and_reject() {
        assert_eq!(parse_dialect(None).unwrap(), Dialect::Postgres);
        assert_eq!(parse_dialect(Some("Postgres")).unwrap(), Dialect::Postgres);
        assert_eq!(parse_dialect(Some("sqlite")).unwrap(), Dialect::Sqlite);
        assert_eq!(parse_dialect(Some("mssql")).unwrap(), Dialect::MsSql);
        assert_eq!(parse_dialect(Some("SQLServer")).unwrap(), Dialect::MsSql);
        assert!(parse_dialect(Some("MySQL")).is_err());
        assert!(parse_dialect(Some("mariadb")).is_err());
        assert!(parse_dialect(Some("oracle")).is_err());
    }

    #[test]
    fn generated_join_query_lists_its_tables() {
        let report = Report {
            database: Database {
                tables: vec![table("orders", &["cust"]), table("customers", &["id"])],
                links: vec![TableLink {
                    join_kind: TableJoinKind::Inner,
                    operator: TableLinkOperator::Equal,
                    source_table_alias: "orders".into(),
                    target_table_alias: "customers".into(),
                    source_fields: vec!["cust".into()],
                    target_fields: vec!["id".into()],
                }],
            },
            ..Default::default()
        };
        let plan = plan_queries(&report, &Parameters::new(), Dialect::Postgres);
        let gen = &plan.queries[0];
        assert_eq!(gen.source, "Main data query");
        assert_eq!(gen.kind, QueryKind::Generated);
        assert_eq!(gen.tables, vec!["orders", "customers"]);
        assert!(gen.sql.contains("JOIN \"customers\""), "{}", gen.sql);
    }

    #[test]
    fn command_table_surfaced_verbatim() {
        let mut t = table("cmd", &["v"]);
        t.command_text = Some("SELECT v FROM raw_source".into());
        let report = Report {
            database: Database {
                tables: vec![t],
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = plan_queries(&report, &Parameters::new(), Dialect::Postgres);
        let cmd = plan
            .queries
            .iter()
            .find(|q| q.kind == QueryKind::Command)
            .expect("a command entry");
        assert_eq!(cmd.source, "Command table: cmd");
        assert_eq!(cmd.sql, "SELECT v FROM raw_source");
    }

    #[test]
    fn sql_expression_field_surfaced() {
        let mut report = Report {
            database: Database {
                tables: vec![table("t", &["price"])],
                ..Default::default()
            },
            ..Default::default()
        };
        report.data_definition.field_definitions.push(FieldDef {
            name: "TaxRate".into(),
            kind: FieldKindData::SqlExpression(SqlExpressionField {
                text: "price * 0.2".into(),
            }),
            ..Default::default()
        });
        let plan = plan_queries(&report, &Parameters::new(), Dialect::Postgres);
        let expr = plan
            .queries
            .iter()
            .find(|q| q.kind == QueryKind::SqlExpression)
            .expect("a SQL expression entry");
        assert_eq!(expr.source, "SQL Expression field: TaxRate");
        assert_eq!(expr.sql, "price * 0.2");
    }

    #[test]
    fn subreport_queries_are_prefixed() {
        let sub = Subreport {
            name: "Details".into(),
            report: Box::new(Report {
                database: Database {
                    tables: vec![table("lines", &["qty"])],
                    ..Default::default()
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        let report = Report {
            database: Database {
                tables: vec![table("head", &["id"])],
                ..Default::default()
            },
            subreports: vec![sub],
            ..Default::default()
        };
        let plan = plan_queries(&report, &Parameters::new(), Dialect::Postgres);
        assert!(plan.queries.iter().any(|q| q.source == "Main data query"));
        assert!(
            plan.queries
                .iter()
                .any(|q| q.source == "Subreport 'Details' › Main data query"),
            "subreport query missing"
        );
    }

    #[test]
    fn params_bind_into_where_and_not_pushed_is_preserved() {
        let mut report = Report {
            database: Database {
                tables: vec![table("orders", &["region"])],
                ..Default::default()
            },
            ..Default::default()
        };
        report.data_definition.record_selection =
            Some(Formula("{orders.region} = {?Region}".into()));
        let mut params = Parameters::new();
        params.insert("region".into(), Value::Str("West".into()));

        for dialect in [Dialect::Postgres, Dialect::Sqlite] {
            let plan = plan_queries(&report, &params, dialect);
            assert!(
                plan.queries[0].sql.contains("'West'"),
                "{}",
                plan.queries[0].sql
            );
            assert!(plan.queries[0].not_pushed.is_empty());
        }

        report.data_definition.record_selection = Some(Formula(
            "{orders.region} = {?Region} and {@custom} = 1".into(),
        ));
        let partial = plan_queries(&report, &params, Dialect::Sqlite);
        assert!(
            partial.queries[0].sql.contains("'West'"),
            "{}",
            partial.queries[0].sql
        );
        assert_eq!(
            partial.queries[0].not_pushed,
            vec!["{@custom} = 1".to_string()]
        );
    }
}
