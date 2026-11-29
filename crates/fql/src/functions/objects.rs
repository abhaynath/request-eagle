use indexmap::{IndexMap, IndexSet};

use super::registry::{Args, builtins};
use crate::error::Result;
use crate::evaluator::lookup;
use crate::value::{Object, Value};

builtins! {
    "keys" "(object)" [ctx] => keys,
        "The keys of an object, or of every object in an array";
    "lookup" "(object, key)" [ctx "x", "s"] => |args| {
        Ok(lookup(&args.get(0), args.string(1)?.ok_or_else(|| args.mismatch(1))?))
    }, "The value of a key, from an object or each object in an array";
    "spread" "(object)" [ctx] => spread, "An array of objects with one key each";
    "merge" "(array)" [1] => merge, "Merges an array of objects into one; later keys win";
    "sift" "(object, function)" [ctx "o", "f?"] => sift,
        "The keys of an object for which a function of value and key is true";
    "each" "(object, function)" [ctx "o", "f"] => each,
        "The results of a function for each value and key of an object";
    "error" "([message])" [0..=1] => |args| {
        Err(args.error("D3137", args.string(0)?.unwrap_or("$error() function evaluated")))
    }, "Stops evaluation with an error";
    "assert" "(condition[, message])" [1..=2] => assert,
        "Stops evaluation with an error unless the condition is true";
    "type" "(value)" [1] => |args| Ok(match args.get(0) {
        Value::Undefined => Value::Undefined,
        value => Value::string(value.type_name()),
    }), "The type of a value: null, number, string, boolean, array, object or function";
    "clone" "(value)" [ctx] => |args| {
        Ok(args.get(0).to_json().map_or(Value::Undefined, |json| Value::from_json_owned(&json)))
    }, "A deep copy of a value";
}

fn keys<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let mut keys = IndexSet::new();
    for item in args.get(0).items() {
        if let Value::Object(object) = item {
            keys.extend(object.keys());
        }
    }

    Ok(Value::sequence(
        keys.into_iter().map(Value::string).collect(),
    ))
}

fn spread<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let split = |object: &Object<'a>| {
        object
            .entries()
            .into_iter()
            .map(|(key, value)| Value::object(IndexMap::from([(key, value)])))
    };

    Ok(match args.get(0) {
        Value::Object(object) => Value::sequence(split(&object).collect()),
        Value::Array(array) => Value::sequence(
            array
                .iter()
                .flat_map(|item| match item {
                    Value::Object(object) => split(&object).collect(),
                    item => vec![item],
                })
                .collect(),
        ),
        value => value,
    })
}

fn merge<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let Some(items) = args.array(0) else {
        return Ok(Value::Undefined);
    };

    let mut merged = IndexMap::new();
    for item in items {
        match item {
            Value::Object(object) => merged.extend(object.entries()),
            _ => {
                return Err(args.error(
                    "T0412",
                    "Argument 1 of function \"merge\" must be an array of objects",
                ));
            }
        }
    }

    Ok(Value::object(merged))
}

fn for_each_entry<'a>(
    args: &Args<'a, '_>,
    mut visit: impl FnMut(String, Value<'a>, Value<'a>),
) -> Result<bool> {
    let Some(object) = args.object(0)? else {
        return Ok(false);
    };
    let function = args.function(1)?.ok_or_else(|| args.mismatch(1))?;
    let whole = Value::Object(object.clone());

    for (key, value) in object.entries() {
        let result = args.apply_some(
            &function,
            vec![value.clone(), Value::string(key.as_str()), whole.clone()],
        )?;
        visit(key, value, result);
    }

    Ok(true)
}

fn sift<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let mut kept = IndexMap::new();
    if !for_each_entry(args, |key, value, keep| {
        if keep.is_truthy() {
            kept.insert(key, value);
        }
    })? || kept.is_empty()
    {
        return Ok(Value::Undefined);
    }

    Ok(Value::object(kept))
}

fn each<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    let mut results = Vec::new();
    if !for_each_entry(args, |_, _, result| {
        if !result.is_undefined() {
            results.push(result);
        }
    })? {
        return Ok(Value::Undefined);
    }

    Ok(Value::sequence(results))
}

fn assert<'a>(args: &Args<'a, '_>) -> Result<Value<'a>> {
    if args.boolean(0)?.ok_or_else(|| args.mismatch(0))? {
        return Ok(Value::Undefined);
    }

    let message = args.string(1)?.unwrap_or("$assert() statement failed");
    Err(args.error("D3141", message))
}
