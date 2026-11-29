use anyhow::{Context as _, Result};
use request::{Cookie, CookieJar};
use serde_json::{Value, json};
use std::{path::Path, time::UNIX_EPOCH};

/// The app's cookie jar, which saved requests share when they run.
pub fn open(path: &Path) -> Result<CookieJar> {
    CookieJar::open(path).with_context(|| {
        format!(
            "Could not read the saved cookies in {}. Delete the file to start without cookies",
            path.display()
        )
    })
}

pub fn list(path: &Path, domain: Option<&str>) -> Result<Value> {
    let cookies: Vec<_> = open(path)?
        .cookies()
        .iter()
        .filter(|cookie| domain.is_none_or(|domain| matches_domain(cookie, domain)))
        .map(cookie_json)
        .collect();

    Ok(json!(cookies))
}

pub fn delete(path: &Path, domain: &str, name: Option<&str>) -> Result<Value> {
    let jar = open(path)?;
    let deleted: Vec<_> = jar
        .cookies()
        .into_iter()
        .filter(|cookie| {
            matches_domain(cookie, domain) && name.is_none_or(|name| cookie.name == name)
        })
        .collect();

    for cookie in &deleted {
        jar.remove(cookie);
    }
    jar.save().context("Could not save cookies")?;

    Ok(json!({"deleted": deleted.iter().map(cookie_json).collect::<Vec<_>>()}))
}

fn matches_domain(cookie: &Cookie, domain: &str) -> bool {
    cookie.domain.eq_ignore_ascii_case(domain.trim())
}

fn cookie_json(cookie: &Cookie) -> Value {
    json!({
        "domain": cookie.domain,
        "include_subdomains": !cookie.host_only,
        "path": cookie.path,
        "name": cookie.name,
        "value": cookie.value,
        "expires": cookie
            .expires
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|elapsed| elapsed.as_secs()),
        "secure": cookie.secure,
        "http_only": cookie.http_only,
        "same_site": cookie.same_site,
    })
}
