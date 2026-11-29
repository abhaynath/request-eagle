//! Functions Postman's FQL adds to JSONata's: JSON text, UUIDs, more math,
//! and date arithmetic on ISO 8601 timestamps or epoch milliseconds.

use chrono::{DateTime, Datelike, Duration, Months, Timelike, Utc};

use super::dates::{instant, utc};
use super::numbers::checked;
use super::registry::{Args, builtins, stringify};
use crate::error::Result;
use crate::value::Value;

builtins! {
    "jsonParse" "(str)" [ctx] => json_parse, "Parses JSON text";
    "json" "(value[, prettify])" [ctx "x", "b?"] => json, "The value as JSON text";
    "partition" "(array, size)" [2] => partition, "Splits an array into arrays of size items";
    "uuid" "()" [0] => uuid, "A random UUID v4";
    "constant" "(name)" [1] => constant,
        "A mathematical constant: e, pi (π), \"ln 2\", \"log2 e\" or \"log10 e\"";
    "isFinite" "(number)" [ctx] => |a| Ok(a.number(0)?.map_or(Value::Undefined, |n| Value::Bool(n.is_finite()))),
        "Whether a number is finite";

    "cbrt" "(number)" [ctx] => |a| math(a, f64::cbrt), "The cube root";
    "exp" "(number)" [ctx] => |a| math(a, f64::exp), "e raised to a number";
    "log" "(number)" [ctx] => |a| math(a, f64::ln), "The natural logarithm";
    "log10" "(number)" [ctx] => |a| math(a, f64::log10), "The base 10 logarithm";
    "log2" "(number)" [ctx] => |a| math(a, f64::log2), "The base 2 logarithm";
    "sin" "(radians)" [ctx] => |a| math(a, f64::sin), "The sine";
    "cos" "(radians)" [ctx] => |a| math(a, f64::cos), "The cosine";
    "tan" "(radians)" [ctx] => |a| math(a, f64::tan), "The tangent";
    "asin" "(number)" [ctx] => |a| math(a, f64::asin), "The arcsine, in radians";
    "acos" "(number)" [ctx] => |a| math(a, f64::acos), "The arccosine, in radians";
    "atan" "(number)" [ctx] => |a| math(a, f64::atan), "The arctangent, in radians";
    "atan2" "(y, x)" [2] => |a| match (a.number(0)?, a.number(1)?) {
        (Some(y), Some(x)) => checked(a, y.atan2(x), "D3153"),
        _ => Ok(Value::Undefined),
    }, "The angle of the point (x, y), in radians";
    "sinh" "(number)" [ctx] => |a| math(a, f64::sinh), "The hyperbolic sine";
    "cosh" "(number)" [ctx] => |a| math(a, f64::cosh), "The hyperbolic cosine";
    "tanh" "(number)" [ctx] => |a| math(a, f64::tanh), "The hyperbolic tangent";
    "asinh" "(number)" [ctx] => |a| math(a, f64::asinh), "The inverse hyperbolic sine";
    "acosh" "(number)" [ctx] => |a| math(a, f64::acosh), "The inverse hyperbolic cosine";
    "atanh" "(number)" [ctx] => |a| math(a, f64::atanh), "The inverse hyperbolic tangent";

    "afterDate" "(timestamp1, timestamp2)" [2] => |a| compare(a, |x, y| x > y),
        "Whether the first time is after the second";
    "beforeDate" "(timestamp1, timestamp2)" [2] => |a| compare(a, |x, y| x < y),
        "Whether the first time is before the second";
    "dateEquals" "(timestamp1, timestamp2)" [2] => |a| compare(a, |x, y| x == y),
        "Whether two times are the same instant";
    "datePlus" "(timestamp, amount, unit)" [3] => date_plus,
        "The time amount units later, in epoch milliseconds; units are years, months, days, hours, minutes, seconds or milliseconds";
    "diffDate" "(timestamp1, timestamp2, unit)" [3] => diff_date,
        "How many whole units the first time is after the second";
    "hasSameDate" "(timestamp1, timestamp2, units)" [3] => has_same_date,
        "Whether two times agree in each of the units, in UTC";

    "year" "(timestamp)" [ctx] => |a| part(a, |t| t.year() as i64), "The year, in UTC";
    "month" "(timestamp)" [ctx] => |a| part(a, |t| t.month() as i64),
        "The month from 1 to 12, in UTC";
    "day" "(timestamp)" [ctx] => |a| part(a, |t| t.day() as i64), "The day of the month, in UTC";
    "hours" "(timestamp)" [ctx] => |a| part(a, |t| t.hour() as i64), "The hour, in UTC";
    "minutes" "(timestamp)" [ctx] => |a| part(a, |t| t.minute() as i64), "The minute, in UTC";
    "seconds" "(timestamp)" [ctx] => |a| part(a, |t| t.second() as i64), "The second, in UTC";
    "milliSeconds" "(timestamp)" [ctx] => |a| part(a, |t| t.timestamp_subsec_millis() as i64),
        "The millisecond, in UTC";
    "dayOfTheWeek" "(timestamp)" [ctx] => |a| part(a, |t| t.weekday().num_days_from_sunday() as i64),
        "The day of the week from 0 for Sunday, in UTC";
}

fn json_parse<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(text) = args.string(0)? else {
        return Ok(Value::Undefined);
    };

    serde_json::from_str::<serde_json::Value>(text)
        .map(|json| Value::from_json_owned(&json))
        .map_err(|error| args.error("D3150", format!("The text is not JSON: {error}")))
}

fn json<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let value = args.get(0);
    if value.is_undefined() {
        return Ok(Value::Undefined);
    }
    let pretty = args.boolean(1)?.unwrap_or(false);

    // Unlike $string, strings are quoted.
    match &value {
        Value::String(text) => Ok(Value::string(
            serde_json::to_string(text.as_str()).unwrap_or_default(),
        )),
        value => stringify(value, pretty).map(Value::string),
    }
}

fn partition<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(items) = args.array(0) else {
        return Ok(Value::Undefined);
    };
    let size = args.number(1)?.ok_or_else(|| args.mismatch(1))?;
    if size < 1. {
        return Err(args.error("D3151", "The size of $partition must be at least 1"));
    }

    Ok(Value::array(
        items
            .chunks(size as usize)
            .map(|chunk| Value::array(chunk.to_vec()))
            .collect(),
    ))
}

fn uuid<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let mut bytes = [0u8; 16];
    for byte in &mut bytes {
        *byte = (args.evaluation.random() * 256.) as u8;
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(Value::string(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )))
}

fn constant<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let name = args.string(0)?.ok_or_else(|| args.mismatch(0))?;

    Ok(Value::Number(match name {
        "e" => std::f64::consts::E,
        "pi" | "π" => std::f64::consts::PI,
        "ln 2" => std::f64::consts::LN_2,
        "ln 10" => std::f64::consts::LN_10,
        "log2 e" => std::f64::consts::LOG2_E,
        "log10 e" => std::f64::consts::LOG10_E,
        "sqrt 2" => std::f64::consts::SQRT_2,
        _ => return Err(args.error("D3152", format!("Unknown constant \"{name}\""))),
    }))
}

fn math<'a>(args: &Args<'a, '_>, operation: fn(f64) -> f64) -> Result<Value<'a>> {
    match args.number(0)? {
        Some(number) => checked(args, operation(number), "D3153"),
        None => Ok(Value::Undefined),
    }
}

fn compare<'a>(args: &Args<'a, '_>, test: fn(i64, i64) -> bool) -> Result<Value<'a>> {
    Ok(match (instant(args, 0)?, instant(args, 1)?) {
        (Some(a), Some(b)) => Value::Bool(test(a, b)),
        _ => Value::Undefined,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Years,
    Months,
    Days,
    Hours,
    Minutes,
    Seconds,
    Milliseconds,
}

fn parse_unit(args: &Args, name: &str) -> Result<Unit> {
    Ok(match name.trim_end_matches('s') {
        "year" => Unit::Years,
        "month" => Unit::Months,
        "day" => Unit::Days,
        "hour" => Unit::Hours,
        "minute" => Unit::Minutes,
        "second" => Unit::Seconds,
        "millisecond" => Unit::Milliseconds,
        _ => return Err(args.error("D3154", format!("Unknown date unit \"{name}\""))),
    })
}

fn unit(args: &Args, index: usize) -> Result<Unit> {
    let name = args.string(index)?.ok_or_else(|| args.mismatch(index))?;
    parse_unit(args, name)
}

fn date(args: &Args, millis: i64) -> Result<DateTime<Utc>> {
    utc(millis).ok_or_else(|| args.error("D3110", "The timestamp is out of range"))
}

fn date_plus<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(start) = instant(args, 0)? else {
        return Ok(Value::Undefined);
    };
    let amount = args.number(1)?.ok_or_else(|| args.mismatch(1))?.trunc() as i64;
    let time = date(args, start)?;
    let unit = unit(args, 2)?;

    // Amounts too large for a duration are out of range rather than a panic.
    let add = |duration: Option<Duration>| {
        duration.and_then(|duration| time.checked_add_signed(duration))
    };
    let shifted = match unit {
        Unit::Years | Unit::Months => {
            let months = amount.saturating_mul(if unit == Unit::Years { 12 } else { 1 });
            let months_abs = Months::new(months.unsigned_abs().min(u32::MAX as u64) as u32);
            if months >= 0 {
                time.checked_add_months(months_abs)
            } else {
                time.checked_sub_months(months_abs)
            }
        }
        Unit::Days => add(Duration::try_days(amount)),
        Unit::Hours => add(Duration::try_hours(amount)),
        Unit::Minutes => add(Duration::try_minutes(amount)),
        Unit::Seconds => add(Duration::try_seconds(amount)),
        Unit::Milliseconds => add(Duration::try_milliseconds(amount)),
    }
    .ok_or_else(|| args.error("D3110", "The date is out of range"))?;

    Ok(Value::Number(shifted.timestamp_millis() as f64))
}

fn diff_date<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let (Some(a), Some(b)) = (instant(args, 0)?, instant(args, 1)?) else {
        return Ok(Value::Undefined);
    };
    let unit = unit(args, 2)?;

    let difference = match unit {
        Unit::Years | Unit::Months => {
            let (first, second) = (date(args, a)?, date(args, b)?);
            let mut months = (first.year() - second.year()) as i64 * 12 + first.month() as i64
                - second.month() as i64;
            // A month counts once its day and time are reached.
            let rest = |time: &DateTime<Utc>| {
                (
                    time.day(),
                    time.num_seconds_from_midnight(),
                    time.timestamp_subsec_millis(),
                )
            };
            if months > 0 && rest(&first) < rest(&second) {
                months -= 1;
            } else if months < 0 && rest(&first) > rest(&second) {
                months += 1;
            }
            if unit == Unit::Years {
                months / 12
            } else {
                months
            }
        }
        unit => {
            let size = match unit {
                Unit::Days => 86_400_000,
                Unit::Hours => 3_600_000,
                Unit::Minutes => 60_000,
                Unit::Seconds => 1000,
                _ => 1,
            };
            (a - b) / size
        }
    };

    Ok(Value::Number(difference as f64))
}

fn has_same_date<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let (Some(a), Some(b)) = (instant(args, 0)?, instant(args, 1)?) else {
        return Ok(Value::Undefined);
    };
    let (first, second) = (date(args, a)?, date(args, b)?);
    let units = args.array(2).ok_or_else(|| args.mismatch(2))?;

    for item in units {
        let Value::String(name) = item else {
            return Err(args.mismatch(2));
        };
        let same = match parse_unit(args, name.as_str())? {
            Unit::Years => first.year() == second.year(),
            Unit::Months => first.month() == second.month(),
            Unit::Days => first.day() == second.day(),
            Unit::Hours => first.hour() == second.hour(),
            Unit::Minutes => first.minute() == second.minute(),
            Unit::Seconds => first.second() == second.second(),
            Unit::Milliseconds => {
                first.timestamp_subsec_millis() == second.timestamp_subsec_millis()
            }
        };
        if !same {
            return Ok(Value::Bool(false));
        }
    }

    Ok(Value::Bool(true))
}

fn part<'a>(args: &Args<'a, '_>, part: fn(&DateTime<Utc>) -> i64) -> Result<Value<'a>> {
    let Some(millis) = instant(args, 0)? else {
        return Ok(Value::Undefined);
    };
    Ok(Value::Number(part(&date(args, millis)?) as f64))
}
