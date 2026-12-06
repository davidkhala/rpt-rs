//! Record-selection formula validation and composition.

use crate::error::DatasourceError;
use rpt_model::{Formula, Report};

/// Validate that `formula` is non-empty, valid Crystal syntax and return its trimmed source.
///
/// # Errors
///
/// Returns [`DatasourceError::Selection`] if `formula` is empty or fails to parse as Crystal syntax.
pub fn check_selection(formula: &str) -> Result<String, DatasourceError> {
    let formula = formula.trim();
    if formula.is_empty() {
        return Err(DatasourceError::Selection(
            "--selection: the formula is empty".to_string(),
        ));
    }
    let (_, diagnostics) = rpt_formula::parse(formula, rpt_formula::Syntax::Crystal);
    match diagnostics.first() {
        None => Ok(formula.to_string()),
        Some(d) => Err(DatasourceError::Selection(format!(
            "--selection: not a valid Crystal formula: {}",
            d.message
        ))),
    }
}

fn and_selection(stored: Option<Formula>, selection: &str) -> Option<Formula> {
    let combined = match stored.map(|f| f.0).filter(|f| !f.trim().is_empty()) {
        Some(stored) => format!("({stored}) and ({selection})"),
        None => selection.to_string(),
    };
    Some(Formula(combined))
}

/// Return a clone of `report` with `selection` ANDed onto both `record_selection` (used by live DB
/// and per-record filtering) and `saved_data_filter` (used on embedded saved data).
pub fn with_selection(report: &Report, selection: &str) -> Report {
    let mut report = report.clone();
    let dd = &mut report.data_definition;
    dd.record_selection = and_selection(dd.record_selection.take(), selection);
    dd.saved_data_filter = and_selection(dd.saved_data_filter.take(), selection);
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_selection_accepts_valid_and_rejects_empty_or_invalid() {
        assert_eq!(
            check_selection(" {t.x} = 1 and {t.y} <> 0 ").unwrap(),
            "{t.x} = 1 and {t.y} <> 0"
        );
        for bad in ["", "   ", "{t.x} = ("] {
            assert!(check_selection(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn selection_is_anded_with_the_reports_own() {
        let mut report = Report::default();
        let alone = with_selection(&report, "{t.x} = 1");
        assert_eq!(
            alone.data_definition.record_selection,
            Some(Formula("{t.x} = 1".into()))
        );
        report.data_definition.record_selection = Some(Formula("{t.y} > 5".into()));
        let both = with_selection(&report, "{t.x} = 1");
        assert_eq!(
            both.data_definition.record_selection,
            Some(Formula("({t.y} > 5) and ({t.x} = 1)".into()))
        );
        assert_eq!(
            both.data_definition.saved_data_filter,
            Some(Formula("{t.x} = 1".into()))
        );
        assert_eq!(
            report.data_definition.record_selection,
            Some(Formula("{t.y} > 5".into()))
        );
    }
}
