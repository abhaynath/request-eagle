use anyhow::{Result, bail};
use preferences::{CertificateFiles, ClientCertificate, Preferences, PreferencesFile};
use serde_json::{Value, json};

use crate::commands::{AppearanceSettings, ClientCertificateInput, ProxySettings, RequestSettings};

macro_rules! set {
    ($target:expr, $patch:expr, $($field:ident),+ $(,)?) => {
        $(if let Some(value) = $patch.$field { $target.$field = value; })+
    };
}

pub fn get(file: &PreferencesFile) -> Result<Value> {
    Ok(snapshot(&file.read()?))
}

pub fn request(file: &PreferencesFile, patch: RequestSettings) -> Result<Value> {
    update(file, |preferences| {
        let request = &mut preferences.request;
        set!(
            request,
            patch,
            http_version,
            timeout_ms,
            max_response_size_mb,
            ssl_certificate_verification,
            follow_all_redirects,
            cookie_jar,
        );
        if let Some(path) = patch.ca_certificates {
            // Later commands can run from another working directory.
            request.ca_certificates = (!path.as_os_str().is_empty())
                .then(|| std::path::absolute(path))
                .transpose()?;
        }
        Ok(())
    })
}

pub async fn add_client_certificate(
    file: &PreferencesFile,
    input: ClientCertificateInput,
) -> Result<Value> {
    let files = match (input.certificate, input.key, input.pkcs12) {
        (Some(certificate), key, None) => CertificateFiles::Pem { certificate, key },
        (None, None, Some(path)) => CertificateFiles::Pkcs12 { path },
        _ => bail!("Supply a PEM certificate, with an optional key, or a PKCS #12 file"),
    };

    let preferences = file
        .add_client_certificate(ClientCertificate {
            id: String::new(),
            host: input.host,
            files,
            has_passphrase: false,
            passphrase: input.passphrase.unwrap_or_default(),
            passphrase_unavailable: false,
        })
        .await?;
    Ok(snapshot(&preferences))
}

pub async fn remove_client_certificate(file: &PreferencesFile, id: &str) -> Result<Value> {
    Ok(snapshot(&file.remove_client_certificate(id).await?))
}

pub fn appearance(file: &PreferencesFile, patch: AppearanceSettings) -> Result<Value> {
    update(file, |preferences| {
        let appearance = &mut preferences.appearance;
        set!(appearance, patch, mode, light_theme, dark_theme);
        if let Some(value) = patch.editor_font {
            appearance.editor_font = value.trim().into();
        }
        if let Some(value) = patch.interface_font_size {
            if !(12. ..=24.).contains(&value) {
                bail!("Interface font size must be between 12 and 24");
            }
            appearance.interface_font_size = value;
        }
        Ok(())
    })
}

pub async fn proxy(file: &PreferencesFile, mut patch: ProxySettings) -> Result<Value> {
    let credentials = match (patch.username.take(), patch.password.take()) {
        (Some(username), Some(password)) => Some((username, password)),
        (None, None) => None,
        _ => bail!("Supply username and password together to replace proxy credentials"),
    };

    let preferences = file
        .update_proxy(
            |proxy| {
                set!(
                    proxy,
                    patch,
                    mode,
                    protocol,
                    port,
                    http,
                    https,
                    authentication,
                    bypass
                );
                if let Some(value) = patch.host {
                    proxy.host = value.trim().into();
                }
                Ok(())
            },
            credentials,
        )
        .await?;
    Ok(snapshot(&preferences))
}

fn update(
    file: &PreferencesFile,
    change: impl FnOnce(&mut Preferences) -> Result<()>,
) -> Result<Value> {
    Ok(snapshot(&file.update(change)?))
}

fn snapshot(preferences: &Preferences) -> Value {
    // Preferences serialization already excludes proxy secrets. Also omit the
    // internal credential reference from the CLI's public settings response.
    json!({"appearance": preferences.appearance, "request": preferences.request})
}
