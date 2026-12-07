//! Financial builtins — the time-value-of-money and depreciation functions. Argument order, the
//! `type` (0 = end of period, 1 = beginning) and `guess` defaults, and the cash-flow sign
//! convention (money paid out is negative) all follow the Excel/VB6 financial functions Crystal
//! mirrors.

use super::{arg, bad_arg, mismatch, num_arg, opt_num};
use crate::eval::{Date, EvalError, Value};

/// The financial-family builtins. Wrapped by [`super::Builtin::Financial`] in the dispatch table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FinancialFn {
    Pmt,
    FV,
    PV,
    Npv,
    Irr,
    Rate,
    Ddb,
    Sln,
    Syd,
    Nper,
    FVSchedule,
    Effect,
    Nominal,
    DollarDe,
    DollarFr,
    IPmt,
    PPmt,
    ISPmt,
    CumIPmt,
    CumPrinc,
    DB,
    Mirr,
    Xnpv,
    TBillEq,
    TBillPrice,
    TBillYield,
}

/// Handle a financial builtin (routed here from [`super::call`]).
pub(super) fn call(b: FinancialFn, name: &str, args: &[Value]) -> Result<Value, EvalError> {
    use FinancialFn as B;
    match b {
        B::Pmt => {
            let (rate, nper, pv) = (
                num_arg(name, args, 0)?,
                num_arg(name, args, 1)?,
                num_arg(name, args, 2)?,
            );
            let fv = opt_num(args, 3).unwrap_or(0.0);
            let typ = opt_num(args, 4).unwrap_or(0.0);
            Ok(Value::Number(pmt(rate, nper, pv, fv, typ)))
        }
        B::FV => {
            let (rate, nper, pmt_) = (
                num_arg(name, args, 0)?,
                num_arg(name, args, 1)?,
                num_arg(name, args, 2)?,
            );
            let pv = opt_num(args, 3).unwrap_or(0.0);
            let typ = opt_num(args, 4).unwrap_or(0.0);
            Ok(Value::Number(fv(rate, nper, pmt_, pv, typ)))
        }
        B::PV => {
            let (rate, nper, pmt_) = (
                num_arg(name, args, 0)?,
                num_arg(name, args, 1)?,
                num_arg(name, args, 2)?,
            );
            let fv_ = opt_num(args, 3).unwrap_or(0.0);
            let typ = opt_num(args, 4).unwrap_or(0.0);
            Ok(Value::Number(pv(rate, nper, pmt_, fv_, typ)))
        }
        B::Npv => {
            let rate = num_arg(name, args, 0)?;
            let flows = num_array(name, args.get(1))?;
            // Each cash flow is discounted from period 1 onward (Excel `NPV` convention).
            let n: f64 = flows
                .iter()
                .enumerate()
                .map(|(i, cf)| cf / (1.0 + rate).powi(i as i32 + 1))
                .sum();
            Ok(Value::Number(n))
        }
        B::Irr => {
            let flows = num_array(name, args.first())?;
            let guess = opt_num(args, 1).unwrap_or(0.1);
            // IRR discounts the first flow at period 0 (Excel convention), so the root of
            // `sum(cf[i] / (1+r)^i)` is what we solve for.
            let f = |r: f64| -> f64 {
                flows
                    .iter()
                    .enumerate()
                    .map(|(i, cf)| cf / (1.0 + r).powi(i as i32))
                    .sum()
            };
            solve(name, f, guess).map(Value::Number)
        }
        B::Rate => {
            let (nper, pmt_, pv_) = (
                num_arg(name, args, 0)?,
                num_arg(name, args, 1)?,
                num_arg(name, args, 2)?,
            );
            let fv_ = opt_num(args, 3).unwrap_or(0.0);
            let typ = opt_num(args, 4).unwrap_or(0.0);
            let guess = opt_num(args, 5).unwrap_or(0.1);
            let f = |r: f64| tvm(r, nper, pmt_, pv_, fv_, typ);
            solve(name, f, guess).map(Value::Number)
        }
        B::Ddb => {
            let (cost, salvage, life, period) = (
                num_arg(name, args, 0)?,
                num_arg(name, args, 1)?,
                num_arg(name, args, 2)?,
                num_arg(name, args, 3)?,
            );
            let factor = opt_num(args, 4).unwrap_or(2.0);
            Ok(Value::Number(ddb(cost, salvage, life, period, factor)))
        }
        B::Sln => {
            let (cost, salvage, life) = (
                num_arg(name, args, 0)?,
                num_arg(name, args, 1)?,
                num_arg(name, args, 2)?,
            );
            if life == 0.0 {
                return Err(EvalError::DivideByZero);
            }
            Ok(Value::Number((cost - salvage) / life))
        }
        B::Syd => {
            let (cost, salvage, life, period) = (
                num_arg(name, args, 0)?,
                num_arg(name, args, 1)?,
                num_arg(name, args, 2)?,
                num_arg(name, args, 3)?,
            );
            if life <= 0.0 {
                return Err(bad_arg(name, "life must be positive"));
            }
            Ok(Value::Number(
                (cost - salvage) * (life - period + 1.0) * 2.0 / (life * (life + 1.0)),
            ))
        }
        B::Nper => {
            let (rate, pmt_, pv_) = (
                num_arg(name, args, 0)?,
                num_arg(name, args, 1)?,
                num_arg(name, args, 2)?,
            );
            let fv_ = opt_num(args, 3).unwrap_or(0.0);
            let typ = if opt_num(args, 4).unwrap_or(0.0) == 1.0 {
                1.0
            } else {
                0.0
            };
            nper(name, rate, pmt_, pv_, fv_, typ).map(Value::Number)
        }
        B::FVSchedule => {
            let principal = num_arg(name, args, 0)?;
            let sched = num_array(name, args.get(1))?;
            Ok(Value::Number(
                sched.iter().fold(principal, |acc, r| acc * (1.0 + r)),
            ))
        }
        B::Effect => {
            let nominal = num_arg(name, args, 0)?;
            let npery = num_arg(name, args, 1)?.trunc();
            if nominal <= 0.0 || npery < 1.0 || !nominal.is_finite() || !npery.is_finite() {
                return Err(bad_arg(name, "requires nominal > 0 and npery >= 1"));
            }
            Ok(Value::Number((1.0 + nominal / npery).powf(npery) - 1.0))
        }
        B::Nominal => {
            let effect = num_arg(name, args, 0)?;
            let npery = num_arg(name, args, 1)?.trunc();
            if effect <= 0.0 || npery < 1.0 || !effect.is_finite() || !npery.is_finite() {
                return Err(bad_arg(name, "requires effect > 0 and npery >= 1"));
            }
            Ok(Value::Number(
                npery * ((effect + 1.0).powf(1.0 / npery) - 1.0),
            ))
        }
        B::DollarDe | B::DollarFr => {
            let x = num_arg(name, args, 0)?;
            let frac = num_arg(name, args, 1)?.trunc();
            if frac < 0.0 || !frac.is_finite() {
                return Err(bad_arg(name, "fraction must be positive"));
            }
            if frac == 0.0 {
                return Err(EvalError::DivideByZero);
            }
            let mut scale = 10.0;
            while scale < frac {
                scale *= 10.0;
            }
            let whole = x.trunc();
            let frac_part = x - whole;
            let res = if matches!(b, B::DollarDe) {
                whole + (frac_part * scale) / frac
            } else {
                whole + (frac_part * frac) / scale
            };
            Ok(Value::Number(res))
        }
        B::IPmt | B::PPmt => {
            let (rate, per, nper_, pv_) = (
                num_arg(name, args, 0)?,
                num_arg(name, args, 1)?,
                num_arg(name, args, 2)?,
                num_arg(name, args, 3)?,
            );
            let fv_ = opt_num(args, 4).unwrap_or(0.0);
            let typ = if opt_num(args, 5).unwrap_or(0.0) == 1.0 {
                1.0
            } else {
                0.0
            };
            if nper_ <= 0.0 || per < 1.0 || per > nper_ {
                return Err(bad_arg(name, "period out of range"));
            }
            let i = ipmt_val(rate, per, nper_, pv_, fv_, typ);
            let res = if matches!(b, B::IPmt) {
                i
            } else {
                pmt(rate, nper_, pv_, fv_, typ) - i
            };
            Ok(Value::Number(res))
        }
        B::ISPmt => {
            let (rate, per, nper_, pv_) = (
                num_arg(name, args, 0)?,
                num_arg(name, args, 1)?,
                num_arg(name, args, 2)?,
                num_arg(name, args, 3)?,
            );
            if nper_ == 0.0 {
                return Err(EvalError::DivideByZero);
            }
            Ok(Value::Number(pv_ * rate * (per / nper_ - 1.0)))
        }
        B::CumIPmt | B::CumPrinc => {
            cum_sched(matches!(b, B::CumIPmt), name, args).map(Value::Number)
        }
        B::DB => {
            let (cost, salvage, life, period) = (
                num_arg(name, args, 0)?,
                num_arg(name, args, 1)?,
                num_arg(name, args, 2)?,
                num_arg(name, args, 3)?,
            );
            let month = opt_num(args, 4).unwrap_or(12.0);
            db_dep(name, cost, salvage, life, period, month).map(Value::Number)
        }
        B::Mirr => {
            let flows = num_array(name, args.first())?;
            let frate = num_arg(name, args, 1)?;
            let rrate = num_arg(name, args, 2)?;
            mirr(name, &flows, frate, rrate).map(Value::Number)
        }
        B::Xnpv => {
            let rate = num_arg(name, args, 0)?;
            let flows = num_array(name, args.get(1))?;
            let dates = date_array(name, args.get(2))?;
            xnpv(name, rate, &flows, &dates).map(Value::Number)
        }
        B::TBillEq => {
            let s = date_of_val(name, arg(name, args, 0)?)?;
            let m = date_of_val(name, arg(name, args, 1)?)?;
            let discount = num_arg(name, args, 2)?;
            let dsm = (m.to_days() - s.to_days()) as f64;
            if !(0.0..=365.0).contains(&dsm) || discount <= 0.0 {
                return Err(bad_arg(name, "invalid settlement/maturity or discount"));
            }
            let denom = 360.0 - discount * dsm;
            if denom <= 0.0 {
                return Err(bad_arg(name, "discount too large for term"));
            }
            Ok(Value::Number((365.0 * discount) / denom))
        }
        B::TBillPrice => {
            let s = date_of_val(name, arg(name, args, 0)?)?;
            let m = date_of_val(name, arg(name, args, 1)?)?;
            let discount = num_arg(name, args, 2)?;
            let dsm = (m.to_days() - s.to_days()) as f64;
            if !(0.0..=365.0).contains(&dsm) || discount <= 0.0 {
                return Err(bad_arg(name, "invalid settlement/maturity or discount"));
            }
            let price = 100.0 * (1.0 - discount * dsm / 360.0);
            if price <= 0.0 {
                return Err(bad_arg(name, "price must be positive"));
            }
            Ok(Value::Number(price))
        }
        B::TBillYield => {
            let s = date_of_val(name, arg(name, args, 0)?)?;
            let m = date_of_val(name, arg(name, args, 1)?)?;
            let pr = num_arg(name, args, 2)?;
            let dsm = (m.to_days() - s.to_days()) as f64;
            if dsm <= 0.0 || dsm > 365.0 || pr <= 0.0 {
                return Err(bad_arg(name, "invalid settlement/maturity or price"));
            }
            Ok(Value::Number(((100.0 - pr) / pr) * (360.0 / dsm)))
        }
    }
}

fn date_of_val(name: &str, v: &Value) -> Result<Date, EvalError> {
    match v {
        Value::Date(d) | Value::DateTime(d, _) => Ok(*d),
        v => Err(mismatch(name, v)),
    }
}

fn date_array(name: &str, arg: Option<&Value>) -> Result<Vec<Date>, EvalError> {
    match arg {
        Some(Value::Array(a)) => a.iter().map(|v| date_of_val(name, v)).collect(),
        Some(v) => Err(mismatch(name, v)),
        None => Err(bad_arg(name, "expects an array of dates")),
    }
}

fn nper(name: &str, rate: f64, pmt: f64, pv: f64, fv: f64, typ: f64) -> Result<f64, EvalError> {
    if rate == 0.0 {
        if pmt == 0.0 {
            return Err(bad_arg(name, "zero payment at zero rate"));
        }
        return Ok(-(pv + fv) / pmt);
    }
    if rate <= -1.0 {
        return Err(bad_arg(name, "rate must be greater than -1"));
    }
    let z = pmt * (1.0 + rate * typ) / rate;
    let ratio = (z - fv) / (pv + z);
    if ratio <= 0.0 || !ratio.is_finite() {
        return Err(bad_arg(name, "no real solution for NPER"));
    }
    Ok(ratio.ln() / (1.0 + rate).ln())
}

fn ipmt_val(rate: f64, per: f64, nper: f64, pv: f64, fv_val: f64, typ: f64) -> f64 {
    if typ == 1.0 && per == 1.0 {
        return 0.0;
    }
    let p = pmt(rate, nper, pv, fv_val, typ);
    fv(rate, per - 1.0, p, pv, typ) * rate / (1.0 + rate * typ)
}

fn cum_sched(is_interest: bool, name: &str, args: &[Value]) -> Result<f64, EvalError> {
    let rate = num_arg(name, args, 0)?;
    let nper_raw = num_arg(name, args, 1)?;
    let pv = num_arg(name, args, 2)?;
    let start_raw = num_arg(name, args, 3)?;
    let end_raw = num_arg(name, args, 4)?;
    let typ = num_arg(name, args, 5)?;
    if ![rate, nper_raw, pv, start_raw, end_raw, typ]
        .iter()
        .all(|v| v.is_finite())
    {
        return Err(bad_arg(name, "non-finite argument"));
    }
    let nper = nper_raw.trunc();
    let start = start_raw.trunc();
    let end = end_raw.trunc();
    if rate <= 0.0
        || pv <= 0.0
        || nper < 1.0
        || start < 1.0
        || end < start
        || end > nper
        || (typ != 0.0 && typ != 1.0)
    {
        return Err(bad_arg(name, "invalid schedule parameters"));
    }
    let p_total = pmt(rate, nper, pv, 0.0, typ);
    let mut sum = 0.0;
    for per in (start as i64)..=(end as i64) {
        let i = ipmt_val(rate, per as f64, nper, pv, 0.0, typ);
        sum += if is_interest { i } else { p_total - i };
    }
    Ok(sum)
}

fn db_dep(
    name: &str,
    cost: f64,
    salvage: f64,
    life: f64,
    period: f64,
    month: f64,
) -> Result<f64, EvalError> {
    if cost < 0.0 || salvage < 0.0 || life <= 0.0 || period < 1.0 || !(1.0..=12.0).contains(&month)
    {
        return Err(bad_arg(name, "invalid depreciation parameters"));
    }
    let max_per = if month == 12.0 { life } else { life + 1.0 };
    if period > max_per {
        return Err(bad_arg(name, "period exceeds life"));
    }
    if cost == 0.0 {
        return Ok(0.0);
    }
    let rate = ((1.0 - (salvage / cost).powf(1.0 / life)) * 1000.0).round() / 1000.0;
    let target = period.trunc() as u64;
    let mut total_dep = 0.0;
    let mut dep = 0.0;
    for p in 1..=target {
        dep = if p == 1 {
            cost * rate * month / 12.0
        } else if (p as f64) > life {
            (cost - total_dep) * rate * (12.0 - month) / 12.0
        } else {
            (cost - total_dep) * rate
        };
        total_dep += dep;
    }
    Ok(dep)
}

fn mirr(name: &str, flows: &[f64], frate: f64, rrate: f64) -> Result<f64, EvalError> {
    if flows.len() < 2 {
        return Err(bad_arg(name, "needs at least 2 cash flows"));
    }
    if frate == -1.0 || rrate == -1.0 {
        return Err(bad_arg(name, "rate cannot be -1"));
    }
    let n = flows.len();
    let mut neg_pv = 0.0;
    let mut pos_fv = 0.0;
    for (i, &cf) in flows.iter().enumerate() {
        if cf < 0.0 {
            neg_pv += cf / (1.0 + frate).powi(i as i32);
        } else if cf > 0.0 {
            pos_fv += cf * (1.0 + rrate).powi((n - 1 - i) as i32);
        }
    }
    if neg_pv >= 0.0 || pos_fv <= 0.0 {
        return Err(bad_arg(
            name,
            "requires at least one positive and one negative cash flow",
        ));
    }
    Ok((-pos_fv / neg_pv).powf(1.0 / (n - 1) as f64) - 1.0)
}

fn xnpv(name: &str, rate: f64, flows: &[f64], dates: &[Date]) -> Result<f64, EvalError> {
    if rate <= -1.0 {
        return Err(bad_arg(name, "rate must be greater than -1"));
    }
    if flows.is_empty() || flows.len() != dates.len() {
        return Err(bad_arg(
            name,
            "values and dates must be non-empty and equal length",
        ));
    }
    let d0 = dates[0].to_days();
    let sum = flows
        .iter()
        .zip(dates.iter())
        .map(|(&v, &d)| v / (1.0 + rate).powf((d.to_days() - d0) as f64 / 365.0))
        .sum();
    Ok(sum)
}

/// The array-of-numbers argument shared by `NPV`/`IRR`.
fn num_array(name: &str, arg: Option<&Value>) -> Result<Vec<f64>, EvalError> {
    match arg {
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| v.as_number().ok_or_else(|| mismatch(name, v)))
            .collect(),
        Some(v) => Err(mismatch(name, v)),
        None => Err(bad_arg(name, "expects an array of cash flows")),
    }
}

/// The time-value-of-money identity, zero at the solved rate:
/// `pv·(1+r)ⁿ + pmt·(1+r·type)·((1+r)ⁿ−1)/r + fv`.
fn tvm(r: f64, nper: f64, pmt: f64, pv: f64, fv: f64, typ: f64) -> f64 {
    if r == 0.0 {
        pv + pmt * nper + fv
    } else {
        let p = (1.0 + r).powf(nper);
        pv * p + pmt * (1.0 + r * typ) * (p - 1.0) / r + fv
    }
}

fn pmt(rate: f64, nper: f64, pv: f64, fv: f64, typ: f64) -> f64 {
    if rate == 0.0 {
        -(pv + fv) / nper
    } else {
        let p = (1.0 + rate).powf(nper);
        -(pv * p + fv) * rate / ((1.0 + rate * typ) * (p - 1.0))
    }
}

fn fv(rate: f64, nper: f64, pmt: f64, pv: f64, typ: f64) -> f64 {
    if rate == 0.0 {
        -(pv + pmt * nper)
    } else {
        let p = (1.0 + rate).powf(nper);
        -(pv * p + pmt * (1.0 + rate * typ) * (p - 1.0) / rate)
    }
}

fn pv(rate: f64, nper: f64, pmt: f64, fv: f64, typ: f64) -> f64 {
    if rate == 0.0 {
        -(fv + pmt * nper)
    } else {
        let p = (1.0 + rate).powf(nper);
        -(fv + pmt * (1.0 + rate * typ) * (p - 1.0) / rate) / p
    }
}

/// Double-declining-balance depreciation for a single `period`: each period takes the lesser of the
/// declining-balance amount and the remaining depreciable value, so the balance never dips below
/// salvage.
fn ddb(cost: f64, salvage: f64, life: f64, period: f64, factor: f64) -> f64 {
    if life <= 0.0 {
        return 0.0;
    }
    let rate = factor / life;
    let mut book = cost;
    let mut dep = 0.0;
    let periods = period.max(0.0) as u64;
    for _ in 0..periods {
        dep = (book * rate).min((book - salvage).max(0.0));
        book -= dep;
    }
    dep
}

/// Newton's method (with a numeric derivative) for the rate at which `f` is zero — the engine used
/// by `IRR` and `Rate`. Fails cleanly if it does not converge.
fn solve(name: &str, f: impl Fn(f64) -> f64, guess: f64) -> Result<f64, EvalError> {
    const MAX_ITERS: usize = 128;
    const TOL: f64 = 1e-9;
    let mut r = guess;
    for _ in 0..MAX_ITERS {
        let y = f(r);
        if y.abs() < TOL {
            return Ok(r);
        }
        let h = 1e-6;
        let dy = (f(r + h) - f(r - h)) / (2.0 * h);
        if dy == 0.0 || !dy.is_finite() {
            break;
        }
        let next = r - y / dy;
        if !next.is_finite() {
            break;
        }
        if (next - r).abs() < TOL {
            return Ok(next);
        }
        r = next;
    }
    Err(bad_arg(name, "did not converge"))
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
    fn approx(src: &str, expected: f64) {
        let got = num(src);
        assert!(
            (got - expected).abs() < 0.01,
            "`{src}` → {got}, expected ≈ {expected}"
        );
    }

    #[test]
    fn payment_and_annuity() {
        // A positive present value yields a negative payment (cash-out convention).
        approx("Pmt(0.05/12, 36, 10000)", -299.71);
        approx("FV(0.04/12, 60, -500)", 33149.49);
        // Zero-rate degenerate cases reduce to simple division.
        approx("Pmt(0, 10, 1000)", -100.0);
        approx("FV(0, 12, -100)", 1200.0);
        // PV is the inverse of FV under the same annuity.
        approx("PV(0, 10, -100)", 1000.0);
    }

    #[test]
    fn npv_and_irr() {
        approx("NPV(0.05, [1000, 2000, 1500, 1750])", 5501.93);
        // IRR of a cash-flow series with a sign change (default guess 0.1).
        approx("IRR([-1000, -500, 2000])", 0.1861);
    }

    #[test]
    fn rate_solves_for_the_periodic_rate() {
        // Inverse of the Pmt case: Pmt(0.05/12, 36, 10000) = -299.71, so the periodic
        // rate that produces that payment is 0.05/12.
        approx("Rate(36, -299.7085, 10000)", 0.05 / 12.0);
        // Paying back less (36 × 750 = 27000) than the 35000 borrowed implies a negative rate.
        approx("Rate(36, -750, 35000)", -0.0134);
    }

    #[test]
    fn depreciation() {
        approx("DDB(35000, 5000, 7, 5)", 2603.08);
        approx("SLN(30000, 7500, 10)", 2250.0);
        approx("SYD(30000, 7500, 10, 1)", 4090.91);
        approx("SYD(30000, 7500, 10, 10)", 409.09);
    }

    #[test]
    fn error_and_null_cases() {
        assert_eq!(run("SLN(1000, 100, 0)"), Err(EvalError::DivideByZero));
        // NPV/IRR need an array of cash flows, not a scalar.
        assert!(matches!(
            run("NPV(0.1, 5)"),
            Err(EvalError::TypeMismatch { .. })
        ));
    }

    fn exact(src: &str, expected: f64) {
        let got = num(src);
        assert!(
            (got - expected).abs() < 1e-9,
            "`{src}` → {got}, expected {expected}"
        );
    }

    #[test]
    fn nper_fvschedule_effect_nominal_and_dollars() {
        exact("Nper(0, -100, 1000)", 10.0);
        approx("Nper(0.05/12, -299.7085, 10000)", 36.0);
        exact("FVSchedule(1000, [0.05, 0.10])", 1155.0);

        let eff = num("Effect(0.0525, 4)");
        exact(&format!("Nominal({eff}, 4)"), 0.0525);
        exact("DollarDe(1.1, 8)", 1.125);
        exact("DollarFr(-1.02, 16)", -1.0032);
        exact("DollarDe(1.5, 10)", 1.5);
        assert_eq!(run("DollarDe(1.1, 0)"), Err(EvalError::DivideByZero));
        assert!(matches!(
            run("DollarFr(1.1, -2)"),
            Err(EvalError::BadArg(_))
        ));
    }

    #[test]
    fn ipmt_ppmt_ispmt_cumipmt_cumprinc() {
        exact("PPmt(0.0875/12, 1, 36, 5000, 8000, 1)", -350.992937038239);
        exact("IPmt(0.05/12, 1, 12, 1000, 0, 1)", 0.0);
        exact("ISPmt(0.10/12, 1, 36, 100000)", -810.1851851851852);

        exact("CumIPmt(0.055/12, 24, 5000, 4, 6, 1)", -57.5412415342252);
        // Fractional bounds truncate toward zero; period 1 of type=1 has zero interest.
        exact("CumIPmt(0.05/12, 12, 1000, 1.5, 1.5, 1)", 0.0);
        let full_princ = num("CumPrinc(0.05/12, 12, 1000, 1, 12, 0)");
        assert!(
            (full_princ + 1000.0).abs() < 1e-9,
            "full_princ={full_princ}"
        );

        // MS-OI29500 upper bound and non-finite guards.
        assert!(matches!(
            run("CumIPmt(0.05/12, 12, 1000, 1, 15, 0)"),
            Err(EvalError::BadArg(_))
        ));
        assert!(matches!(
            run("CumPrinc(0.05/12, 12, 1000, 1, 15, 0)"),
            Err(EvalError::BadArg(_))
        ));
        assert!(matches!(
            run("CumIPmt(0.05/12, 12, Exp(800), 1, 2, 0)"),
            Err(EvalError::BadArg(_))
        ));
        let nan_ctx = crate::eval::MapContext::default().with_field(
            crate::token::RefKind::Field,
            "t.nan",
            Value::Number(f64::NAN),
        );
        let (ast, diags) = parse("CumIPmt(0.05/12, 12, {t.nan}, 1, 2, 0)", Syntax::Crystal);
        assert!(diags.is_empty());
        assert!(matches!(eval(&ast, &nan_ctx), Err(EvalError::BadArg(_))));
    }

    #[test]
    fn db_mirr_xnpv_and_tbills() {
        // DB with 7-month first year and tail period 7.
        exact("DB(1000000, 100000, 6, 1, 7)", 186083.33333333334);
        exact("DB(1000000, 100000, 6, 7, 7)", 15845.098473848071);
        approx(
            "MIRR([-120000, 39000, 30000, 21000, 37000, 46000], 0.10, 0.12)",
            0.126094,
        );
        approx(
            "XNPV(0.09, [-10000, 2750, 4250, 3250, 2750], [#1/1/2008#, #3/1/2008#, #10/30/2008#, #2/15/2009#, #4/1/2009#])",
            2086.6476,
        );
        assert!(matches!(
            run("XNPV(0.09, [100], [39448])"),
            Err(EvalError::TypeMismatch { .. })
        ));
        let p = num("TBillPrice(#3/31/2008#, #6/1/2008#, 0.09)");
        exact("TBillPrice(#3/31/2008#, #6/1/2008#, 0.09)", 98.45);
        exact(
            "TBillYield(#3/31/2008#, #6/1/2008#, 98.45)",
            (1.55 / 98.45) * (360.0 / 62.0),
        );
        assert!((p - 98.45).abs() < 1e-9);
        exact(
            "TBillEq(#3/31/2008#, #6/1/2008#, 0.09)",
            (365.0 * 0.09) / (360.0 - 0.09 * 62.0),
        );
    }
}
