use super::formatting;
use super::registry::{Args, builtins};
use crate::error::Result;
use crate::value::{Value, format_number};

builtins! {
    "number" "(arg)" [ctx] => number,
        "Casts a string or boolean to a number; strings may be 0x hex, 0o octal or 0b binary";
    "abs" "(number)" [ctx] => |a| unary(a, f64::abs), "The absolute value";
    "floor" "(number)" [ctx] => |a| unary(a, f64::floor), "Rounds down";
    "ceil" "(number)" [ctx] => |a| unary(a, f64::ceil), "Rounds up";
    "round" "(number[, precision])" [ctx "n", "n?"] => round,
        "Rounds half to even, to precision decimal places";
    "power" "(base, exponent)" [ctx "n", "n"] => power, "base raised to exponent";
    "sqrt" "(number)" [ctx] => sqrt, "The square root";
    "random" "()" [0] => |a| Ok(Value::Number(a.evaluation.random())),
        "A random number from 0 up to 1";
    "formatNumber" "(number, picture[, options])" [ctx "n", "s", "o?"] => format_number_,
        "Formats a number with an XPath picture such as \"#,##0.00\"";
    "formatBase" "(number[, radix])" [ctx "n", "n?"] => format_base,
        "The number in base radix, from 2 to 36";
    "formatInteger" "(number, picture)" [ctx "n", "s"] => format_integer,
        "Formats an integer as digits, words (\"w\") or roman numerals (\"I\")";
    "parseInteger" "(string, picture)" [ctx "s", "s"] => parse_integer,
        "Reads an integer written as $formatInteger writes it";
    "sum" "(array)" [1] => |a| Ok(a.numbers(0)?.map_or(Value::Undefined, |n| Value::Number(n.iter().sum()))),
        "The sum of an array of numbers";
    "max" "(array)" [1] => |a| aggregate(a, |n| n.iter().copied().reduce(f64::max)),
        "The largest number of an array";
    "min" "(array)" [1] => |a| aggregate(a, |n| n.iter().copied().reduce(f64::min)),
        "The smallest number of an array";
    "average" "(array)" [1] => |a| aggregate(a, |n| (!n.is_empty()).then(|| n.iter().sum::<f64>() / n.len() as f64)),
        "The mean of an array of numbers";
    "count" "(array)" [1] => |a| Ok(Value::Number(a.array(0).map_or(0, |v| v.len()) as f64)),
        "The number of items";
    "boolean" "(arg)" [ctx] => |a| Ok(a.get(0).truthy().map_or(Value::Undefined, Value::Bool)),
        "Casts a value to a boolean";
    "not" "(arg)" [ctx] => |a| Ok(a.get(0).truthy().map_or(Value::Undefined, |v| Value::Bool(!v))),
        "The boolean opposite of a value";
    "exists" "(arg)" [1] => |a| Ok(Value::Bool(!a.get(0).is_undefined())),
        "Whether a value is defined";
}

pub(super) fn checked<'a>(
    args: &Args<'a, '_>,
    number: f64,
    code: &'static str,
) -> Result<Value<'a>> {
    if number.is_finite() {
        Ok(Value::Number(if number == 0. { 0. } else { number }))
    } else {
        Err(args.error(code, format!("The result of {} is out of range", args.name)))
    }
}

fn unary<'a>(args: &Args<'a, '_>, operation: fn(f64) -> f64) -> Result<Value<'a>> {
    match args.number(0)? {
        Some(number) => checked(args, operation(number), "D1001"),
        None => Ok(Value::Undefined),
    }
}

fn aggregate<'a>(
    args: &Args<'a, '_>,
    reduce: impl FnOnce(&[f64]) -> Option<f64>,
) -> Result<Value<'a>> {
    Ok(args
        .numbers(0)?
        .and_then(|numbers| reduce(&numbers))
        .map_or(Value::Undefined, Value::Number))
}

fn number<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    match args.get(0) {
        Value::Undefined => Ok(Value::Undefined),
        Value::Number(number) => Ok(Value::Number(number)),
        Value::Bool(value) => Ok(Value::Number(if value { 1. } else { 0. })),
        Value::String(text) => parse_number(text.as_str())
            .map(Value::Number)
            .ok_or_else(|| {
                args.error(
                    "D3030",
                    format!("Unable to cast value to a number: \"{}\"", text.as_str()),
                )
            }),
        _ => Err(args.mismatch(0)),
    }
}

/// A number written as JSON, or as 0x hex, 0o octal or 0b binary.
fn parse_number(text: &str) -> Option<f64> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, text),
    };
    for (prefixes, base) in [(["0x", "0X"], 16), (["0o", "0O"], 8), (["0b", "0B"], 2)] {
        if let Some(number) = prefixes
            .into_iter()
            .find_map(|prefix| digits.strip_prefix(prefix))
            .and_then(|digits| u64::from_str_radix(digits, base).ok())
        {
            return Some(if negative {
                -(number as f64)
            } else {
                number as f64
            });
        }
    }

    (!text.bytes().any(|byte| byte.is_ascii_whitespace()))
        .then(|| serde_json::from_str::<serde_json::Number>(text).ok())
        .flatten()
        .and_then(|number| number.as_f64())
        .filter(|number| number.is_finite())
}

fn round<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(number) = args.number(0)? else {
        return Ok(Value::Undefined);
    };
    let precision = args.number(1)?.unwrap_or(0.).trunc() as i32;

    Ok(Value::Number(round_half_even(number, precision)))
}

/// Rounds half to even at `precision` decimal places, shifting the point in
/// the number's text, as JSONata does, to avoid errors of multiplying.
pub(crate) fn round_half_even(number: f64, precision: i32) -> f64 {
    let shift = |number: f64, places: i32| -> f64 {
        if places == 0 {
            return number;
        }
        let text = format_number(number);
        let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
        let exponent: i32 = exponent.parse().unwrap_or(0);
        format!("{mantissa}e{}", exponent + places)
            .parse()
            .unwrap_or(number)
    };

    let shifted = shift(number, precision);
    // Math.round rounds half up.
    let mut result = (shifted + 0.5).floor();
    if (result - shifted).abs() == 0.5 && (result % 2.).abs() == 1. {
        result -= 1.;
    }
    let result = shift(result, -precision);
    if result == 0. { 0. } else { result }
}

fn power<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(base) = args.number(0)? else {
        return Ok(Value::Undefined);
    };
    let exponent = args.number(1)?.ok_or_else(|| args.mismatch(1))?;

    checked(args, base.powf(exponent), "D3061")
}

fn sqrt<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    match args.number(0)? {
        Some(number) if number < 0. => Err(args.error(
            "D3060",
            format!(
                "The sqrt function cannot be applied to a negative number: {}",
                format_number(number)
            ),
        )),
        Some(number) => Ok(Value::Number(number.sqrt())),
        None => Ok(Value::Undefined),
    }
}

fn format_number_<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(number) = args.number(0)? else {
        return Ok(Value::Undefined);
    };
    let picture = args.string(1)?.ok_or_else(|| args.mismatch(1))?;
    let options = args.object(2)?;

    formatting::format_number(number, picture, options.as_ref()).map(Value::string)
}

fn format_base<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(number) = args.number(0)? else {
        return Ok(Value::Undefined);
    };
    let radix = args.number(1)?.unwrap_or(10.);
    if !(2. ..=36.).contains(&radix) {
        return Err(args.error(
            "D3100",
            format!(
                "The radix of the formatBase function must be between 2 and 36. It was given {}",
                format_number(radix)
            ),
        ));
    }

    Ok(Value::string(formatting::to_radix(
        number.round() as i64,
        radix as u32,
    )))
}

fn format_integer<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(number) = args.number(0)? else {
        return Ok(Value::Undefined);
    };
    let picture = args.string(1)?.ok_or_else(|| args.mismatch(1))?;

    formatting::format_integer(number.floor() as i64, picture).map(Value::string)
}

fn parse_integer<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(text) = args.string(0)? else {
        return Ok(Value::Undefined);
    };
    let picture = args.string(1)?.ok_or_else(|| args.mismatch(1))?;

    formatting::parse_integer(text, picture)
        .map(|number| number.map_or(Value::Undefined, |number| Value::Number(number as f64)))
}
