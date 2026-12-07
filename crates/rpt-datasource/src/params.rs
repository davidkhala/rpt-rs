//! Parameter coercion: turn `Name=Value` pairs into resolved [`Parameters`], coercing each value
//! to the parameter's declared type and collapsing repeats of one name into a multi-value array.

use crate::error::DatasourceError;
use crate::event::FetchObserver;
use rpt_data::{normalize_param_name, Parameters};
use rpt_formula::eval::{Date, Time, Value};
use rpt_model::{ParameterField, ParameterValue, ParameterValueKind as Vk, RangeBoundType, Report};

/// A coerced parameter and its declared type name, for logging what the query/pipeline actually saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedParam {
    /// Normalized parameter name.
    pub name: String,
    /// Human-readable declared type (`"String"`, `"Number"`, `"Date"`, …).
    pub type_name: &'static str,
    /// Debug representation of the coerced value.
    pub display: String,
}

/// A parameter the report declares — used to list expected inputs when none were supplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredParam {
    /// Parameter field name as declared in the report.
    pub name: String,
    /// Human-readable declared type.
    pub type_name: &'static str,
    /// Whether the parameter prompt is optional.
    pub optional: bool,
    /// Whether the parameter accepts multiple values.
    pub multi: bool,
}

/// Format the multi-line "no parameters supplied" warning when a report declares parameters and the
/// caller omitted them.
pub fn missing_values_warning(declared: &[DeclaredParam]) -> String {
    let mut msg = format!(
        "no parameters supplied; the report declares {} — using defaults (set with -p Name=Value):",
        declared.len()
    );
    for d in declared {
        let mut flags = Vec::new();
        if d.optional {
            flags.push("optional");
        }
        if d.multi {
            flags.push("multi-valued");
        }
        let suffix = if flags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", flags.join(", "))
        };
        msg.push_str(&format!("\n  - {} : {}{suffix}", d.name, d.type_name));
    }
    msg
}

/// The parameters the report declares, in declaration order.
pub fn declared(report: &Report) -> Vec<DeclaredParam> {
    report
        .data_definition
        .parameter_fields()
        .map(|(fd, pf)| DeclaredParam {
            name: fd.name.clone(),
            type_name: kind_name(pf.value_kind),
            optional: pf.optional_prompt,
            multi: pf.allow_multiple_values,
        })
        .collect()
}

/// Build [`Parameters`] from `Name=Value` pairs, reporting undeclared names through `observer` and
/// binding any unsupplied declared parameters to their stored current/default values (or `Null`).
///
/// # Errors
///
/// Returns [`DatasourceError::Params`] if a value fails to coerce to its declared parameter type or
/// if multiple values are supplied for a single-value parameter.
pub fn build(
    report: &Report,
    raw: &[(String, String)],
    observer: &dyn FetchObserver,
) -> Result<(Parameters, Vec<ResolvedParam>), DatasourceError> {
    let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
    for (name, value) in raw {
        let key = normalize_param_name(name);
        match grouped.iter_mut().find(|(k, _)| *k == key) {
            Some((_, values)) => values.push(value.clone()),
            None => grouped.push((key, vec![value.clone()])),
        }
    }

    let mut params = Parameters::new();
    let mut resolved = Vec::new();
    for (key, values) in grouped {
        let def = report
            .data_definition
            .parameter_fields()
            .find(|(fd, _)| normalize_param_name(&fd.name) == key);
        let (kind, allow_multiple) = match &def {
            Some((_, pf)) => (pf.value_kind, pf.allow_multiple_values),
            None => {
                let declared: Vec<&str> = report
                    .data_definition
                    .parameter_fields()
                    .map(|(fd, _)| fd.name.as_str())
                    .collect();
                let mut msg = format!(
                    "parameter {key:?} is not declared by the report, so its value is ignored"
                );
                match nearest(&key, &declared) {
                    Some(near) => msg.push_str(&format!(" — did you mean {near:?}?")),
                    None => msg.push('.'),
                }
                msg.push_str(&match declared.len() {
                    0 => " The report declares no parameters.".to_string(),
                    _ => format!(" The report declares: {}.", declared.join(", ")),
                });
                observer.error(&msg);
                (Vk::StringParameter, false)
            }
        };
        let coerced = values
            .iter()
            .map(|v| parse_param_value(kind, v))
            .collect::<Result<Vec<Value>, String>>()
            .map_err(|e| DatasourceError::Params(format!("parameter {key:?}: {e}")))?;
        let value = if allow_multiple {
            Value::Array(coerced)
        } else {
            match <[Value; 1]>::try_from(coerced) {
                Ok([single]) => single,
                Err(coerced) => {
                    return Err(DatasourceError::Params(format!(
                        "parameter {key:?} is single-value but {} values were given",
                        coerced.len()
                    )));
                }
            }
        };
        resolved.push(ResolvedParam {
            name: key.clone(),
            type_name: kind_name(kind),
            display: format!("{value:?}"),
        });
        params.insert(key, value);
    }

    for (fd, pf) in report.data_definition.parameter_fields() {
        let key = normalize_param_name(&fd.name);
        if params.contains_key(&key) {
            continue;
        }
        let value = stored_default(pf).unwrap_or(Value::Null);
        params.insert(key, value);
    }
    Ok((params, resolved))
}

fn stored_default(pf: &ParameterField) -> Option<Value> {
    let kind = pf.value_kind;
    let source: &[ParameterValue] = if pf.has_current_value && !pf.current_values.is_empty() {
        &pf.current_values
    } else {
        &pf.default_values
    };
    if source.is_empty() {
        return None;
    }
    if pf.allow_multiple_values {
        let vals: Vec<Value> = source
            .iter()
            .filter_map(|pv| default_one(kind, pv))
            .collect();
        (!vals.is_empty()).then_some(Value::Array(vals))
    } else {
        source.first().and_then(|pv| default_one(kind, pv))
    }
}

fn default_one(kind: Vk, pv: &ParameterValue) -> Option<Value> {
    match &pv.range {
        None => coerce(kind, &pv.value).ok(),
        Some(r) => Some(Value::Range {
            lo: Box::new(range_end(kind, &pv.value, r.lower_bound)?),
            hi: Box::new(range_end(kind, &r.end_value, r.upper_bound)?),
            lo_incl: matches!(r.lower_bound, RangeBoundType::BoundInclusive),
            hi_incl: matches!(r.upper_bound, RangeBoundType::BoundInclusive),
        }),
    }
}

fn range_end(kind: Vk, s: &str, bound: RangeBoundType) -> Option<Value> {
    match bound {
        RangeBoundType::NoBound => Some(Value::Null),
        _ => coerce(kind, s).ok(),
    }
}

fn kind_name(kind: Vk) -> &'static str {
    match kind {
        Vk::NumberParameter => "Number",
        Vk::CurrencyParameter => "Currency",
        Vk::BooleanParameter => "Boolean",
        Vk::DateParameter => "Date",
        Vk::TimeParameter => "Time",
        Vk::DateTimeParameter => "DateTime",
        Vk::StringParameter => "String",
        _ => "String",
    }
}

fn parse_param_value(kind: Vk, s: &str) -> Result<Value, String> {
    let t = s.trim();
    let (lo_incl_opt, hi_incl_opt, inner) = if (t.starts_with('[') || t.starts_with('('))
        && (t.ends_with(']') || t.ends_with(')'))
        && t.len() >= 2
    {
        (
            Some(t.starts_with('[')),
            Some(t.ends_with(']')),
            &t[1..t.len() - 1],
        )
    } else if (t.starts_with('[') || t.starts_with('(')) && t.contains("..") {
        (Some(t.starts_with('[')), None, &t[1..])
    } else if (t.ends_with(']') || t.ends_with(')')) && t.contains("..") {
        (None, Some(t.ends_with(']')), &t[..t.len() - 1])
    } else if matches!(
        kind,
        Vk::NumberParameter
            | Vk::CurrencyParameter
            | Vk::DateParameter
            | Vk::TimeParameter
            | Vk::DateTimeParameter
    ) && t.contains("..")
    {
        (None, None, t)
    } else {
        return coerce(kind, s);
    };

    let Some((lo_raw, hi_raw)) = inner.split_once("..") else {
        return coerce(kind, s);
    };
    let lo_s = lo_raw.trim();
    let hi_s = hi_raw.trim();
    if lo_s.is_empty() && hi_s.is_empty() {
        return Err(format!(
            "{s:?} is an empty range (supply at least one bound)"
        ));
    }
    let (lo, lo_incl) = if lo_s.is_empty() {
        (Value::Null, false)
    } else {
        (coerce(kind, lo_s)?, lo_incl_opt.unwrap_or(true))
    };
    let (hi, hi_incl) = if hi_s.is_empty() {
        (Value::Null, false)
    } else {
        (coerce(kind, hi_s)?, hi_incl_opt.unwrap_or(true))
    };
    Ok(Value::Range {
        lo: Box::new(lo),
        hi: Box::new(hi),
        lo_incl,
        hi_incl,
    })
}

fn coerce(kind: Vk, s: &str) -> Result<Value, String> {
    let parse_num = |s: &str| {
        s.trim()
            .parse::<f64>()
            .map_err(|_| format!("{s:?} is not a number"))
    };
    match kind {
        Vk::NumberParameter => Ok(Value::Number(parse_num(s)?)),
        Vk::CurrencyParameter => Ok(Value::Currency(parse_num(s)?)),
        Vk::BooleanParameter => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "y" => Ok(Value::Bool(true)),
            "false" | "0" | "no" | "n" => Ok(Value::Bool(false)),
            _ => Err(format!("{s:?} is not a boolean (true/false/1/0/yes/no)")),
        },
        Vk::DateParameter => parse_date(s).map(Value::Date),
        Vk::TimeParameter => parse_time(s).map(Value::Time),
        Vk::DateTimeParameter => {
            let (d, t) = s
                .split_once(['T', ' '])
                .ok_or_else(|| format!("{s:?} is not a datetime (YYYY-MM-DDTHH:MM:SS)"))?;
            Ok(Value::DateTime(parse_date(d)?, parse_time(t)?))
        }
        _ => Ok(Value::Str(s.to_string())),
    }
}

fn parse_date(s: &str) -> Result<Date, String> {
    let p: Vec<&str> = s.trim().split('-').collect();
    match p.as_slice() {
        [y, m, d] => Ok(Date::new(
            y.parse().map_err(|_| bad_date(s))?,
            m.parse().map_err(|_| bad_date(s))?,
            d.parse().map_err(|_| bad_date(s))?,
        )),
        _ => Err(bad_date(s)),
    }
}

fn parse_time(s: &str) -> Result<Time, String> {
    let p: Vec<&str> = s.trim().split(':').collect();
    let get = |i: usize| p.get(i).unwrap_or(&"0").parse().map_err(|_| bad_time(s));
    match p.len() {
        2 | 3 => Ok(Time::new(get(0)?, get(1)?, get(2)?)),
        _ => Err(bad_time(s)),
    }
}

fn bad_date(s: &str) -> String {
    format!("{s:?} is not a date (expected YYYY-MM-DD)")
}

fn bad_time(s: &str) -> String {
    format!("{s:?} is not a time (expected HH:MM:SS)")
}

fn nearest<'a>(given: &str, declared: &[&'a str]) -> Option<&'a str> {
    let given = given.to_lowercase();
    let budget = (given.chars().count() / 3).max(1);
    declared
        .iter()
        .map(|name| (edit_distance(&given, &name.to_lowercase()), *name))
        .filter(|(d, _)| *d <= budget)
        .min_by_key(|(d, _)| *d)
        .map(|(_, name)| name)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.chars().enumerate() {
        cur[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

#[cfg(test)]
mod range_default_tests {
    use super::{default_one, stored_default, Vk};
    use rpt_formula::eval::{eval, MapContext, Value};
    use rpt_formula::{parse, RefKind, Syntax};
    use rpt_model::{ParameterField, ParameterRange, ParameterValue, RangeBoundType};

    fn range_value(
        lo: &str,
        hi: &str,
        lower: RangeBoundType,
        upper: RangeBoundType,
    ) -> ParameterValue {
        ParameterValue {
            value: lo.to_string(),
            description: None,
            range: Some(ParameterRange {
                end_value: hi.to_string(),
                lower_bound: lower,
                upper_bound: upper,
            }),
        }
    }

    fn bounds(v: &Value) -> (Value, Value, bool, bool) {
        match v {
            Value::Range {
                lo,
                hi,
                lo_incl,
                hi_incl,
            } => ((**lo).clone(), (**hi).clone(), *lo_incl, *hi_incl),
            other => panic!("expected a Range, got {other:?}"),
        }
    }

    #[test]
    fn an_open_range_end_binds_null_rather_than_discarding_the_range() {
        let over_10k = range_value(
            "10000",
            "",
            RangeBoundType::BoundExclusive,
            RangeBoundType::NoBound,
        );
        let v = default_one(Vk::NumberParameter, &over_10k).expect("half-open range is usable");
        assert_eq!(
            bounds(&v),
            (Value::Number(10_000.0), Value::Null, false, false)
        );

        let up_to_100 = range_value(
            "",
            "100",
            RangeBoundType::NoBound,
            RangeBoundType::BoundInclusive,
        );
        let v = default_one(Vk::NumberParameter, &up_to_100).expect("half-open range is usable");
        assert_eq!(bounds(&v), (Value::Null, Value::Number(100.0), false, true));

        let unbounded = range_value("", "", RangeBoundType::NoBound, RangeBoundType::NoBound);
        let v = default_one(Vk::NumberParameter, &unbounded).expect("unbounded range is usable");
        assert_eq!(bounds(&v), (Value::Null, Value::Null, false, false));
    }

    #[test]
    fn a_closed_range_still_coerces_both_ends() {
        let closed = range_value(
            "5",
            "150",
            RangeBoundType::BoundInclusive,
            RangeBoundType::BoundInclusive,
        );
        let v = default_one(Vk::CurrencyParameter, &closed).expect("closed range is usable");
        assert_eq!(
            bounds(&v),
            (Value::Currency(5.0), Value::Currency(150.0), true, true)
        );

        let bad = range_value(
            "not-a-number",
            "150",
            RangeBoundType::BoundInclusive,
            RangeBoundType::BoundInclusive,
        );
        assert_eq!(default_one(Vk::NumberParameter, &bad), None);
    }

    #[test]
    fn a_half_open_current_value_selects_records_above_the_bound() {
        let pf = ParameterField {
            value_kind: Vk::NumberParameter,
            has_current_value: true,
            current_values: vec![range_value(
                "10000",
                "",
                RangeBoundType::BoundExclusive,
                RangeBoundType::NoBound,
            )],
            ..ParameterField::default()
        };
        let param = stored_default(&pf).expect("a stored half-open range binds a value");

        let selects = |amount: f64| {
            let ctx = MapContext::default()
                .with_field(RefKind::Field, "orders.order amount", Value::Number(amount))
                .with_field(RefKind::Parameter, "order_amt_range", param.clone());
            let (ast, diags) = parse(
                "{orders.order amount} = {?order_amt_range}",
                Syntax::Crystal,
            );
            assert!(diags.is_empty(), "parse diagnostics: {diags:?}");
            eval(&ast, &ctx)
        };
        assert_eq!(selects(12_500.0), Ok(Value::Bool(true)));
        assert_eq!(selects(10_000.0), Ok(Value::Bool(false)));
        assert_eq!(selects(9_999.0), Ok(Value::Bool(false)));
    }
}

#[cfg(test)]
mod suggestion_tests {
    use super::{edit_distance, nearest};

    #[test]
    fn distance_counts_single_character_edits() {
        assert_eq!(edit_distance("", ""), 0);
        assert_eq!(edit_distance("abc", "abc"), 0);
        assert_eq!(edit_distance("abc", "abd"), 1);
        assert_eq!(edit_distance("abc", "ab"), 1);
        assert_eq!(edit_distance("abc", ""), 3);
    }

    #[test]
    fn a_typo_is_matched_to_the_declared_name() {
        let declared = ["Order_Amt_Range", "Region"];
        assert_eq!(
            nearest("order_amt_rang", &declared),
            Some("Order_Amt_Range")
        );
        assert_eq!(nearest("regio", &declared), Some("Region"));
    }

    #[test]
    fn an_unrelated_name_gets_no_suggestion() {
        let declared = ["Order_Amt_Range", "Region"];
        assert_eq!(nearest("customer_id", &declared), None);
        assert_eq!(nearest("x", &declared), None);
    }

    #[test]
    fn no_declared_parameters_yields_no_suggestion() {
        assert_eq!(nearest("anything", &[]), None);
    }
}

#[cfg(test)]
mod cli_range_param_tests {
    use super::{build, Vk};
    use crate::event::FetchObserver;
    use rpt_formula::eval::{Date, Value};
    use rpt_model::{DataDefinition, FieldDef, FieldKindData, ParameterField, Report};

    struct NoopObserver;
    impl FetchObserver for NoopObserver {}

    fn report_with_param(name: &str, kind: Vk, multi: bool) -> Report {
        Report {
            data_definition: DataDefinition {
                field_definitions: vec![FieldDef {
                    name: name.into(),
                    kind: FieldKindData::Parameter(Box::new(ParameterField {
                        value_kind: kind,
                        allow_multiple_values: multi,
                        ..Default::default()
                    })),
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn parses_closed_half_open_and_unbounded_numeric_date_and_string_ranges() {
        let obs = NoopObserver;
        let r_num = report_with_param("N", Vk::NumberParameter, true);
        let raw = vec![
            ("N".into(), "1..10".into()),
            ("N".into(), "[1..10)".into()),
            ("N".into(), "(1..10]".into()),
            ("N".into(), "(1..10)".into()),
            ("N".into(), "(5..".into()),
            ("N".into(), "..20]".into()),
        ];
        let (params, _) = build(&r_num, &raw, &obs).unwrap();
        assert_eq!(
            params["n"],
            Value::Array(vec![
                Value::Range {
                    lo: Box::new(Value::Number(1.0)),
                    hi: Box::new(Value::Number(10.0)),
                    lo_incl: true,
                    hi_incl: true,
                },
                Value::Range {
                    lo: Box::new(Value::Number(1.0)),
                    hi: Box::new(Value::Number(10.0)),
                    lo_incl: true,
                    hi_incl: false,
                },
                Value::Range {
                    lo: Box::new(Value::Number(1.0)),
                    hi: Box::new(Value::Number(10.0)),
                    lo_incl: false,
                    hi_incl: true,
                },
                Value::Range {
                    lo: Box::new(Value::Number(1.0)),
                    hi: Box::new(Value::Number(10.0)),
                    lo_incl: false,
                    hi_incl: false,
                },
                Value::Range {
                    lo: Box::new(Value::Number(5.0)),
                    hi: Box::new(Value::Null),
                    lo_incl: false,
                    hi_incl: false,
                },
                Value::Range {
                    lo: Box::new(Value::Null),
                    hi: Box::new(Value::Number(20.0)),
                    lo_incl: false,
                    hi_incl: true,
                },
            ])
        );

        let r_date = report_with_param("D", Vk::DateParameter, false);
        let (dp, _) = build(
            &r_date,
            &[("D".into(), "2024-01-01..2024-12-31".into())],
            &obs,
        )
        .unwrap();
        assert_eq!(
            dp["d"],
            Value::Range {
                lo: Box::new(Value::Date(Date::new(2024, 1, 1))),
                hi: Box::new(Value::Date(Date::new(2024, 12, 31))),
                lo_incl: true,
                hi_incl: true,
            }
        );

        // String parameter: unbracketed `..` stays a literal string, bracketed becomes a Range.
        let r_str = report_with_param("S", Vk::StringParameter, true);
        let (sp, _) = build(
            &r_str,
            &[
                ("S".into(), "Wait...".into()),
                ("S".into(), "[A..M)".into()),
            ],
            &obs,
        )
        .unwrap();
        assert_eq!(
            sp["s"],
            Value::Array(vec![
                Value::Str("Wait...".into()),
                Value::Range {
                    lo: Box::new(Value::Str("A".into())),
                    hi: Box::new(Value::Str("M".into())),
                    lo_incl: true,
                    hi_incl: false,
                },
            ])
        );

        // Empty range `..` is rejected.
        assert!(build(&r_num, &[("N".into(), "..".into())], &obs).is_err());
    }
}
