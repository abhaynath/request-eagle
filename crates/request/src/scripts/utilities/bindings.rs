use rquickjs::{Ctx, Exception, Function, Object};

use super::{crypto, schema};

type Unary = fn(&str) -> Result<String, String>;
type Binary = fn(&str, &str) -> Result<String, String>;

/// Native callbacks are captured by the sandbox rather than exposed as globals.
pub(in crate::scripts) fn bindings<'js>(cx: Ctx<'js>) -> rquickjs::Result<Object<'js>> {
    let object = Object::new(cx.clone())?;

    let unary: [(&str, Unary); 7] = [
        ("sha256", crypto::sha256),
        ("base64Encode", |text| crypto::encode(text, false)),
        ("base64Decode", |text| crypto::decode(text, false)),
        ("base64UrlEncode", |text| crypto::encode(text, true)),
        ("base64UrlDecode", |text| crypto::decode(text, true)),
        ("btoa", crypto::btoa),
        ("atob", crypto::atob),
    ];
    for (name, func) in unary {
        object.set(
            name,
            Function::new(cx.clone(), move |cx: Ctx<'js>, text: String| {
                func(&text).map_err(|error| Exception::throw_type(&cx, &error))
            })?,
        )?;
    }

    let binary: [(&str, Binary); 2] = [
        ("hmacSha256", crypto::hmac_sha256),
        ("validateSchema", schema::validate),
    ];
    for (name, func) in binary {
        object.set(
            name,
            Function::new(cx.clone(), move |cx: Ctx<'js>, a: String, b: String| {
                func(&a, &b).map_err(|error| Exception::throw_type(&cx, &error))
            })?,
        )?;
    }

    object.set(
        "randomBytes",
        Function::new(cx, |cx: Ctx<'js>, count: f64| {
            crypto::random_bytes(count).map_err(|error| Exception::throw_range(&cx, &error))
        })?,
    )?;

    Ok(object)
}
