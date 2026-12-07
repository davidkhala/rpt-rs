//! Statistical builtins over an array argument: sample (`StdDev`/`Variance`, n−1 divisor) and
//! population (`PopulationStdDev`/`PopulationVariance`, n divisor) dispersion.
//!
//! Crystal's `StdDev`/`Variance` also have record-set forms (`StdDev({field}, {group})`); those need
//! the data pipeline and report `Unsupported`, mirroring `Sum`/`Average` in [`super::math`]. Crystal
//! has no array-literal `Median`/`Mode` (they exist only as summary functions), so they are not
//! implemented here.

use crate::eval::{EvalError, Value};

/// The statistical-family builtins. Wrapped by [`super::Builtin::Statistical`] in the dispatch table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StatisticalFn {
    StdDev,
    Variance,
    PopulationStdDev,
    PopulationVariance,
    Correlation,
    Covariance,
}

/// Handle a statistical builtin (routed here from [`super::call`]).
pub(super) fn call(b: StatisticalFn, name: &str, args: &[Value]) -> Result<Value, EvalError> {
    use StatisticalFn as B;
    if matches!(b, B::Correlation | B::Covariance) {
        return paired_stat(b == B::Correlation, name, args);
    }
    let sample = matches!(b, B::StdDev | B::Variance);
    let variance = variance_of(name, args, sample)?;
    match variance {
        None => Ok(Value::Null),
        Some(v) => Ok(Value::Number(
            if matches!(b, B::StdDev | B::PopulationStdDev) {
                v.sqrt()
            } else {
                v
            },
        )),
    }
}

/// The variance of the array argument: sample (divisor n−1) or population (divisor n). `None` for an
/// empty (all-null) input, matching the aggregate builtins. A single value with the sample divisor
/// is undefined (n−1 = 0) and errors.
fn variance_of(name: &str, args: &[Value], sample: bool) -> Result<Option<f64>, EvalError> {
    let vals = super::numeric_non_null(name, super::array_arg(name, args)?)?;
    let n = vals.len();
    if n == 0 {
        return Ok(None);
    }
    if sample && n < 2 {
        return Err(EvalError::BadArg(format!(
            "{name}: needs at least two values"
        )));
    }
    let mean = vals.iter().sum::<f64>() / n as f64;
    let ss: f64 = vals.iter().map(|x| (x - mean) * (x - mean)).sum();
    let divisor = if sample { (n - 1) as f64 } else { n as f64 };
    Ok(Some(ss / divisor))
}

/// Paired array `Correlation` / sample `Covariance`, dropping pairs where either element is `Null`.
fn paired_stat(is_corr: bool, name: &str, args: &[Value]) -> Result<Value, EvalError> {
    let (xs, ys) = match args {
        [Value::Array(a), Value::Array(b)] => (a, b),
        _ => {
            return Err(EvalError::Unsupported(format!(
                "{name} over records (needs data context)"
            )));
        }
    };
    if xs.len() != ys.len() {
        return Err(super::bad_arg(name, "arrays must have the same length"));
    }
    let mut pairs = Vec::with_capacity(xs.len());
    for (vx, vy) in xs.iter().zip(ys.iter()) {
        if vx.is_null() || vy.is_null() {
            continue;
        }
        let x = vx.as_number().ok_or_else(|| super::mismatch(name, vx))?;
        let y = vy.as_number().ok_or_else(|| super::mismatch(name, vy))?;
        pairs.push((x, y));
    }
    let n = pairs.len();
    if n < 2 {
        return Ok(Value::Null);
    }
    let mx = pairs.iter().map(|(x, _)| x).sum::<f64>() / n as f64;
    let my = pairs.iter().map(|(_, y)| y).sum::<f64>() / n as f64;
    let cross: f64 = pairs.iter().map(|(x, y)| (x - mx) * (y - my)).sum();
    if !is_corr {
        return Ok(Value::Number(cross / (n as f64 - 1.0)));
    }
    let var_x: f64 = pairs.iter().map(|(x, _)| (x - mx).powi(2)).sum();
    let var_y: f64 = pairs.iter().map(|(_, y)| (y - my).powi(2)).sum();
    let denom = (var_x * var_y).sqrt();
    if denom == 0.0 {
        Ok(Value::Null)
    } else {
        Ok(Value::Number(cross / denom))
    }
}

#[cfg(test)]
mod tests {
    use crate::eval::{eval, EmptyContext, EvalError, Value};
    use crate::{parse, Syntax};

    fn run(src: &str) -> Result<Value, EvalError> {
        let (ast, diags) = parse(src, Syntax::Crystal);
        assert!(diags.is_empty(), "parse diagnostics for `{src}`: {diags:?}");
        eval(&ast, &EmptyContext)
    }
    fn num(src: &str) -> f64 {
        match run(src) {
            Ok(Value::Number(n)) => n,
            other => panic!("`{src}` → {other:?}"),
        }
    }

    #[test]
    fn sample_vs_population_divisor() {
        // Fixture [1,10,15,20,25]: mean 14.2, Σ(dev²) = 342.8.
        assert!((num("Variance([1, 10, 15, 20, 25])") - 85.7).abs() < 1e-9); // 342.8 / 4
        assert!((num("PopulationVariance([1, 10, 15, 20, 25])") - 68.56).abs() < 1e-9); // 342.8 / 5
        assert!((num("StdDev([1, 10, 15, 20, 25])") - 85.7_f64.sqrt()).abs() < 1e-9);
        assert!((num("PopulationStdDev([1, 10, 15, 20, 25])") - 68.56_f64.sqrt()).abs() < 1e-9);
    }

    #[test]
    fn nulls_are_skipped() {
        let ctx = crate::eval::MapContext::default().with_field(
            crate::token::RefKind::Field,
            "t.n",
            Value::Null,
        );
        let (ast, _) = parse("Variance([1, {t.n}, 10, 15, 20, 25])", Syntax::Crystal);
        assert!((matches!(eval(&ast, &ctx), Ok(Value::Number(n)) if (n - 85.7).abs() < 1e-9)));
    }

    #[test]
    fn edge_and_error_cases() {
        // Constant data has zero dispersion.
        assert_eq!(num("PopulationVariance([5, 5, 5])"), 0.0);
        // A single value has no sample variance (n−1 = 0).
        assert!(matches!(run("Variance([5])"), Err(EvalError::BadArg(_))));
        // Population variance of one value is defined (zero).
        assert_eq!(num("PopulationVariance([5])"), 0.0);
        // The record-set form (a scalar field argument) needs a data context.
        let ctx = crate::eval::MapContext::default().with_field(
            crate::token::RefKind::Field,
            "t.x",
            Value::Number(5.0),
        );
        let (ast, _) = parse("StdDev({t.x})", Syntax::Crystal);
        assert!(matches!(eval(&ast, &ctx), Err(EvalError::Unsupported(_))));
    }

    #[test]
    fn correlation_and_covariance_over_arrays() {
        assert!((num("Covariance([1, 2, 3], [2, 4, 6])") - 2.0).abs() < 1e-9);
        assert!((num("Correlation([1, 2, 3], [2, 4, 6])") - 1.0).abs() < 1e-9);
        assert!((num("Correlation([1, 2, 3], [6, 4, 2])") + 1.0).abs() < 1e-9);
        // Zero variance yields Null for Correlation, 0 for Covariance.
        assert_eq!(run("Correlation([5, 5, 5], [1, 2, 3])"), Ok(Value::Null));
        assert!((num("Covariance([5, 5, 5], [1, 2, 3])") - 0.0).abs() < 1e-9);
        // Null-pair dropping leaves [1, 2, 3] paired with [2, 4, 6].
        let ctx = crate::eval::MapContext::default().with_field(
            crate::token::RefKind::Field,
            "t.n",
            Value::Null,
        );
        let (ast, _) = parse(
            "Correlation([1, {t.n}, 2, 3], [2, 99, 4, 6])",
            Syntax::Crystal,
        );
        assert!(matches!(eval(&ast, &ctx), Ok(Value::Number(n)) if (n - 1.0).abs() < 1e-9));
        // Mismatched lengths -> BadArg; scalar record-set -> Unsupported.
        assert!(matches!(
            run("Correlation([1, 2], [1])"),
            Err(EvalError::BadArg(_))
        ));
        let (ast2, _) = parse("Correlation({t.n}, {t.n})", Syntax::Crystal);
        assert!(matches!(eval(&ast2, &ctx), Err(EvalError::Unsupported(_))));
    }
}
