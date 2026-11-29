use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};

use crate::ProxyPreferences;

/// Both fields belong in the encrypted secret, not in searchable item attributes.
#[derive(Deserialize, Serialize)]
pub(crate) struct ProxyCredentials {
    pub username: String,
    pub password: String,
}

/// What a secret in the OS credential store is for, which names its entry.
#[derive(Clone, Copy)]
pub(crate) enum Secret {
    ProxyCredentials,
    CertificatePassphrase,
    /// An agent's environment variables, such as API keys.
    #[cfg_attr(not(feature = "ui"), allow(dead_code))]
    AgentEnvironment,
}

impl Secret {
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(crate) fn account(self) -> &'static str {
        match self {
            Self::ProxyCredentials => "proxy",
            Self::CertificatePassphrase => "certificate",
            Self::AgentEnvironment => "agent-environment",
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) use crate::linux_credentials::{delete, read, write};
#[cfg(target_os = "macos")]
pub(crate) use crate::macos_credentials::{delete, read, write};
#[cfg(windows)]
pub(crate) use crate::windows_credentials::{delete, read, write};

pub(crate) fn encode_proxy_credentials(proxy: &ProxyPreferences) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&ProxyCredentials {
        username: proxy.username.clone(),
        password: proxy.password.clone(),
    })?)
}

pub(crate) fn decode_proxy_credentials(
    secret: Option<Vec<u8>>,
    recovery_hint: &str,
) -> Result<ProxyCredentials> {
    let secret = secret.ok_or_else(|| {
        anyhow!("Saved proxy credentials are missing from the keyring{recovery_hint}")
    })?;

    serde_json::from_slice(&secret)
        .map_err(|_| anyhow!("Saved proxy credentials could not be decoded{recovery_hint}"))
}

pub(crate) async fn read_passphrase(id: &str) -> Option<String> {
    read(Secret::CertificatePassphrase, id)
        .await
        .ok()
        .flatten()
        .and_then(|bytes| String::from_utf8(bytes).ok())
}

pub(crate) fn unavailable() -> anyhow::Error {
    let message = if cfg!(target_os = "linux") {
        "Could not access a Secret Service keyring. Start and unlock your provider (KeePassXC, GNOME Keyring, or KWallet) in this desktop session, then retry. KeePassXC requires Secret Service integration enabled."
    } else if cfg!(windows) {
        "Could not access Windows Credential Manager. Check that your account may save credentials, then retry."
    } else {
        "Could not access macOS Keychain. Unlock your login keychain and allow Request Eagle access, then retry."
    };

    anyhow!("{message} Credentials were not saved to a plaintext file.")
}
