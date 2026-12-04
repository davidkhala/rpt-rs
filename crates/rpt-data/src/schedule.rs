//! Evaluation-time scheduling.
//!
//! [`classify_eval_time`](crate::classify_eval_time) sorts every formula into a
//! [`EvalTime`](crate::EvalTime) class; this module *acts* on that classification:
//!
//! - **`BeforeReadingRecords`** — evaluated once, before any record, so its (constant) side-effects
//!   fire exactly once and its value is reused by every record.
//! - **`WhileReadingRecords`** — evaluated per record in **read order** (the source order after
//!   record selection, before sort/group), so a running `Global`/`Shared` variable accumulates in
//!   the order the engine read the rows, not the order it later printed them.
//! - **`WhilePrintingRecords`** — left to the print pass, which evaluates it lazily per record in
//!   **print order** (page/record specials, running totals, `Previous`/`Next`).
//!
//! The pre-pass ([`EvalSchedule::run`]) records each scheduled formula's value (report-level for
//! `BeforeReading`, per read-order record for `WhileReading`) into [`ScheduledValues`]; the render
//! pass hands those back to each record's [`DataContext`](crate::DataContext), which returns the
//! recorded value instead of re-evaluating — so a formula's side-effects fire **once per class**,
//! never twice.
//!
//! Conservative scope: only formulas whose body references fields/parameters directly (no
//! `{@formula}` chaining, no running totals) are pre-scheduled; anything that chains another formula
//! is left to lazy print-time evaluation (its transitive class can't be settled without full
//! dependency analysis, and evaluating it early risks reading a print-time value before it exists).

use crate::context::{DataContext, FormulaRegistry, Parameters, SharedState};
use crate::eval_time::{classify_eval_time, EvalTime};
use crate::source::Row;
use rpt_formula::eval::{EvalContext, Value};
use rpt_formula::{references, RefKind};
use rpt_model::{DataDefinition, FieldKindData};
use std::collections::HashMap;

/// The formula names (lowercase) to run in each scheduled pass. Formulas not listed here are
/// evaluated lazily by the print pass (`WhilePrintingRecords`, and any formula that chains another).
#[derive(Debug, Default, Clone)]
pub struct EvalSchedule {
    /// `BeforeReadingRecords` formulas — run once, report-level.
    before: Vec<String>,
    /// `WhileReadingRecords` formulas — run per record in read order.
    while_reading: Vec<String>,
}

/// The values recorded by the scheduled pre-pass, handed to each record's context so it returns them
/// instead of re-evaluating (single-fire).
#[derive(Debug, Default, Clone)]
pub struct ScheduledValues {
    /// `BeforeReadingRecords` formula values (report-level, constant across records).
    pub before: HashMap<String, Value>,
    /// `WhileReadingRecords` formula values per record, keyed by the row's read index.
    pub per_record: HashMap<u64, HashMap<String, Value>>,
}

impl ScheduledValues {
    /// Whether nothing was scheduled (the caller can skip threading these through).
    pub fn is_empty(&self) -> bool {
        self.before.is_empty() && self.per_record.is_empty()
    }

    /// The recorded values for the record with read index `idx`, if any.
    pub fn record(&self, idx: u64) -> Option<&HashMap<String, Value>> {
        self.per_record.get(&idx)
    }
}

impl EvalSchedule {
    /// Classify a report's formula fields into the scheduled passes, ordering each pass so any
    /// `EvaluateAfter(@Other)` directive runs its target first (preserving definition order as
    /// tie-breaker and breaking cycles gracefully).
    pub fn classify(dd: &DataDefinition) -> EvalSchedule {
        let mut sched = EvalSchedule::default();
        let mut deps: HashMap<String, Vec<String>> = HashMap::new();
        for f in &dd.field_definitions {
            let FieldKindData::Formula(ff) = &f.kind else {
                continue;
            };
            let body = &ff.text.0;
            let after = evaluate_after_targets(body);
            // A formula that chains another formula's value, or reads a running total, is left to
            // lazy print-time evaluation; `EvaluateAfter(@Other)` is a pure ordering directive.
            let stripped = strip_evaluate_after(body);
            let chains = references(&stripped)
                .any(|r| matches!(r.kind, RefKind::Formula | RefKind::RunningTotal));
            if chains {
                continue;
            }
            let name = f.name.to_lowercase();
            if !after.is_empty() {
                deps.insert(name.clone(), after);
            }
            match classify_eval_time(body) {
                EvalTime::BeforeReadingRecords => sched.before.push(name),
                EvalTime::WhileReadingRecords => sched.while_reading.push(name),
                EvalTime::WhilePrintingRecords => {}
            }
        }
        if !deps.is_empty() {
            sched.before = topo_sort(&sched.before, &deps);
            sched.while_reading = topo_sort(&sched.while_reading, &deps);
        }
        sched
    }

    /// Whether there is nothing to pre-schedule.
    pub fn is_empty(&self) -> bool {
        self.before.is_empty() && self.while_reading.is_empty()
    }

    /// Run the scheduled passes against `rows` in **read order**, firing each scheduled formula's
    /// side-effects into `state` and recording its value into the returned [`ScheduledValues`].
    /// `BeforeReading` formulas run once first; `WhileReading` formulas then run per record.
    pub fn run(
        &self,
        rows: &[Row],
        formulas: &FormulaRegistry,
        state: &SharedState,
        params: &Parameters,
    ) -> ScheduledValues {
        let mut out = ScheduledValues::default();
        if self.is_empty() {
            return out;
        }

        // BeforeReadingRecords: once, over an empty record (constants / parameter-only).
        if !self.before.is_empty() {
            let empty = Row::default();
            let ctx = DataContext::new(&empty, formulas)
                .with_params(params)
                .with_state(state);
            for name in &self.before {
                let v = ctx.resolve(RefKind::Formula, name).unwrap_or(Value::Null);
                out.before.insert(name.clone(), v);
            }
        }

        // WhileReadingRecords: per record in read order.
        if !self.while_reading.is_empty() {
            for row in rows {
                let Some(idx) = row.read_index() else {
                    continue;
                };
                let ctx = DataContext::new(row, formulas)
                    .with_params(params)
                    .with_state(state)
                    .with_scheduled(Some(&out.before), None);
                let mut values = HashMap::new();
                for name in &self.while_reading {
                    let v = ctx.resolve(RefKind::Formula, name).unwrap_or(Value::Null);
                    values.insert(name.clone(), v);
                }
                out.per_record.insert(idx, values);
            }
        }
        out
    }
}

/// Extract lowercase target formula names from every `EvaluateAfter(@name)` or
/// `EvaluateAfter({@name})` directive in `body`.
fn evaluate_after_targets(body: &str) -> Vec<String> {
    let lower = body.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut rest = lower.as_str();
    while let Some(pos) = rest.find("evaluateafter") {
        let after = &rest[pos + "evaluateafter".len()..];
        let trimmed = after.trim_start();
        if let Some(inside) = trimmed.strip_prefix('(') {
            if let Some(close) = inside.find(')') {
                let arg = inside[..close]
                    .trim()
                    .trim_start_matches('{')
                    .trim_end_matches('}')
                    .trim()
                    .trim_start_matches('@')
                    .trim();
                if !arg.is_empty() {
                    out.push(arg.to_string());
                }
                rest = &inside[close + 1..];
                continue;
            }
        }
        rest = after;
    }
    out
}

/// Return `body` with `EvaluateAfter(...)` directives blanked out so its argument is not treated
/// as a value-chaining formula reference.
fn strip_evaluate_after(body: &str) -> String {
    let lower = body.to_ascii_lowercase();
    if !lower.contains("evaluateafter") {
        return body.to_string();
    }
    let mut out = String::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if let Some(rel) = lower[i..].find("evaluateafter") {
            out.push_str(&body[i..i + rel]);
            let after = i + rel + "evaluateafter".len();
            let ws = body[after..]
                .bytes()
                .take_while(|b| b.is_ascii_whitespace())
                .count();
            if body.as_bytes().get(after + ws) == Some(&b'(') {
                if let Some(close) = body[after + ws + 1..].find(')') {
                    i = after + ws + 1 + close + 1;
                    continue;
                }
            }
            out.push_str(&body[i + rel..after]);
            i = after;
        } else {
            out.push_str(&body[i..]);
            break;
        }
    }
    out
}

/// Deterministic topological sort (Kahn's algorithm) over `names` using `deps` (`node -> prereqs`).
/// Original definition order breaks ties; cycles fall back cleanly to definition order.
fn topo_sort(names: &[String], deps: &HashMap<String, Vec<String>>) -> Vec<String> {
    if names.len() <= 1 {
        return names.to_vec();
    }
    let idx_of: HashMap<&str, usize> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i))
        .collect();
    let n = names.len();
    let mut in_deg = vec![0usize; n];
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (u, name) in names.iter().enumerate() {
        if let Some(prereqs) = deps.get(name) {
            for p in prereqs {
                if let Some(&v) = idx_of.get(p.as_str()) {
                    if v != u && !adj[v].contains(&u) {
                        adj[v].push(u);
                        in_deg[u] += 1;
                    }
                }
            }
        }
    }

    let mut placed = vec![false; n];
    let mut order = Vec::with_capacity(n);
    while order.len() < n {
        // Pick the earliest-defined ready node; if a cycle blocks all remaining nodes, break the
        // cycle by picking the earliest-defined unplaced node.
        let next = (0..n)
            .find(|&i| !placed[i] && in_deg[i] == 0)
            .or_else(|| (0..n).find(|&i| !placed[i]));
        let Some(u) = next else {
            break;
        };
        placed[u] = true;
        order.push(names[u].clone());
        for &w in &adj[u] {
            in_deg[w] = in_deg[w].saturating_sub(1);
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::compile_formulas;
    use rpt_model::{FieldDef, FieldKindData, FormulaField};

    fn formula_field(name: &str, body: &str) -> FieldDef {
        FieldDef {
            name: name.to_string(),
            kind: FieldKindData::Formula(FormulaField {
                text: rpt_model::Formula(body.to_string()),
                ..FormulaField::default()
            }),
            ..Default::default()
        }
    }

    fn row(field: &str, n: f64, idx: u64) -> Row {
        let mut r = Row::default();
        r.insert(field, Value::Number(n));
        r.set_read_index(idx);
        r
    }

    #[test]
    fn classify_splits_by_eval_time() {
        let dd = DataDefinition {
            field_definitions: vec![
                formula_field("Const", "2 + 2"),
                formula_field("Read", "{t.amt} * 2"),
                formula_field("Print", "PageNumber + 1"),
                formula_field("Chained", "{@Read} + 1"),
            ],
            ..Default::default()
        };
        let s = EvalSchedule::classify(&dd);
        assert_eq!(s.before, vec!["const"]);
        assert_eq!(s.while_reading, vec!["read"]);
        // Print-time and formula-chaining formulas are not pre-scheduled.
        assert!(!s.before.contains(&"print".to_string()));
        assert!(!s.while_reading.contains(&"chained".to_string()));
    }

    #[test]
    fn while_reading_accumulates_in_read_order() {
        // A Global running sum classified WhileReading; the pre-pass folds it in read order and
        // records the per-record value.
        let dd = DataDefinition {
            field_definitions: vec![formula_field(
                "RunTotal",
                "Global NumberVar t; t := t + {t.amt}; t",
            )],
            ..Default::default()
        };
        let formulas = compile_formulas(&dd);
        let sched = EvalSchedule::classify(&dd);
        assert_eq!(sched.while_reading, vec!["runtotal"]);

        // Read order: amounts 3, 1, 2 at read indices 0, 1, 2.
        let rows = vec![
            row("t.amt", 3.0, 0),
            row("t.amt", 1.0, 1),
            row("t.amt", 2.0, 2),
        ];
        let state = SharedState::new();
        let params = Parameters::new();
        let vals = sched.run(&rows, &formulas, &state, &params);

        let at = |i: u64| vals.record(i).unwrap()["runtotal"].as_number().unwrap();
        assert_eq!(at(0), 3.0);
        assert_eq!(at(1), 4.0);
        assert_eq!(at(2), 6.0);
    }

    #[test]
    fn before_reading_runs_once() {
        let dd = DataDefinition {
            field_definitions: vec![formula_field("K", "10 + 5")],
            ..Default::default()
        };
        let formulas = compile_formulas(&dd);
        let sched = EvalSchedule::classify(&dd);
        let state = SharedState::new();
        let params = Parameters::new();
        let vals = sched.run(&[], &formulas, &state, &params);
        assert_eq!(vals.before["k"], Value::Number(15.0));
    }

    #[test]
    fn evaluate_after_orders_shared_state_mutations() {
        // `Consumer` is defined BEFORE `Producer` in field_definitions, but declares
        // `EvaluateAfter(@Producer)` so `Producer` must run first on every record.
        let dd = DataDefinition {
            field_definitions: vec![
                formula_field(
                    "Consumer",
                    "EvaluateAfter({@Producer}); Global NumberVar x; x * 10 + {t.amt}",
                ),
                formula_field("Producer", "Global NumberVar x; x := {t.amt} + 1; x"),
            ],
            ..Default::default()
        };
        let formulas = compile_formulas(&dd);
        let sched = EvalSchedule::classify(&dd);
        assert_eq!(sched.while_reading, vec!["producer", "consumer"]);

        let rows = vec![row("t.amt", 4.0, 0)];
        let state = SharedState::new();
        let params = Parameters::new();
        let vals = sched.run(&rows, &formulas, &state, &params);
        let rec = vals.record(0).unwrap();
        assert_eq!(rec["producer"], Value::Number(5.0));
        assert_eq!(rec["consumer"], Value::Number(54.0));
    }

    #[test]
    fn evaluate_after_cycles_fall_back_gracefully() {
        let dd = DataDefinition {
            field_definitions: vec![
                formula_field("A", "EvaluateAfter(@B); 1"),
                formula_field("B", "EvaluateAfter(@A); 2"),
            ],
            ..Default::default()
        };
        let sched = EvalSchedule::classify(&dd);
        assert_eq!(sched.before, vec!["a", "b"]);
    }
}
