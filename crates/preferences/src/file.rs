use std::{
    collections::BTreeMap,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::credentials::{
    self, Secret, decode_proxy_credentials, encode_proxy_credentials, read_passphrase,
};
use crate::{ClientCertificate, ProxyMode, ProxyPreferences, RequestPreferences};

/// Which releases the app updates to.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdateTrack {
    /// Nightly builds that were promoted by hand after use.
    #[default]
    Stable,
    /// A new build of the main branch most days.
    Nightly,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum AppearanceMode {
    System,
    Light,
    #[default]
    Dark,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct AppearancePreferences {
    pub mode: AppearanceMode,
    pub light_theme: String,
    pub dark_theme: String,
    pub editor_font: String,
    pub interface_font_size: f32,
}

impl Default for AppearancePreferences {
    fn default() -> Self {
        Self {
            mode: AppearanceMode::Dark,
            light_theme: "Ayu Light".into(),
            dark_theme: "Ayu Dark".into(),
            editor_font: String::new(),
            interface_font_size: 16.,
        }
    }
}

/// The coding agents the agent panel runs, and how.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct AgentPreferences {
    /// The agent the panel runs, such as `claude`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<String>,
    /// Each agent's settings, by its ID. An agent without any has the
    /// defaults.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub providers: BTreeMap<String, ProviderPreferences>,
}

impl AgentPreferences {
    pub fn provider(&self, id: &str) -> ProviderPreferences {
        self.providers.get(id).cloned().unwrap_or_default()
    }
}

/// How the agent panel runs one agent.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct ProviderPreferences {
    /// Whether the panel offers the agent.
    pub enabled: bool,
    /// The command that starts the agent's ACP server, such as an adapter
    /// installed globally. Empty starts the default one.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command: String,
    /// The folder the agent keeps its settings and sign-in in. Empty uses
    /// the agent's own.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub config_directory: String,
    /// The names of the environment variables the agent runs with. Their
    /// values are in the OS credential store.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub environment: Vec<String>,
    /// Whether the agent asks before it runs commands and changes files.
    /// Otherwise it starts in its mode that does not ask, and the panel
    /// allows what it asks about anyway.
    pub ask_before_tools: bool,
    /// The models the agent offers, in the order its model menu lists them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelPreference>,
}

impl Default for ProviderPreferences {
    fn default() -> Self {
        Self {
            enabled: true,
            command: String::new(),
            config_directory: String::new(),
            environment: Vec::new(),
            ask_before_tools: false,
            models: Vec::new(),
        }
    }
}

/// A model an agent offers, as its model menu lists it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct ModelPreference {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Left out of the model menu.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Preferences {
    pub appearance: AppearancePreferences,
    pub request: RequestPreferences,
    pub vim_mode: bool,
    pub update_track: UpdateTrack,
    /// Send anonymous usage data to learn which features people use.
    pub share_usage_data: bool,
    /// The global environment selected in the workspace, by name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_environment: Option<String>,
    /// The coding agents the agent panel runs.
    pub agents: AgentPreferences,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) proxy_credentials_id: Option<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            appearance: AppearancePreferences::default(),
            request: RequestPreferences::default(),
            vim_mode: false,
            update_track: UpdateTrack::default(),
            share_usage_data: true,
            active_environment: None,
            agents: AgentPreferences::default(),
            proxy_credentials_id: None,
        }
    }
}

/// File-backed preferences for clients that do not have an application context.
/// Each operation reads a fresh document; proxy secrets remain in the OS store.
pub struct PreferencesFile {
    path: PathBuf,
}

impl PreferencesFile {
    pub fn new(directory: impl AsRef<Path>) -> Self {
        Self {
            path: directory.as_ref().join("preferences.json"),
        }
    }

    /// Read configuration without opening the keyring or returning saved secrets.
    pub fn read(&self) -> Result<Preferences> {
        let mut preferences = read_document(&self.path)?;
        preferences.request.proxy.username.clear();
        preferences.request.proxy.password.clear();
        Ok(preferences)
    }

    pub fn update(
        &self,
        change: impl FnOnce(&mut Preferences) -> Result<()>,
    ) -> Result<Preferences> {
        let _lock = self.lock()?;
        let mut preferences = read_document(&self.path)?;
        check_no_legacy_credentials(&preferences)?;
        let previous_proxy = preferences.request.proxy.clone();
        let previous_certificates = preferences.request.client_certificates.clone();

        change(&mut preferences)?;
        if preferences.request.proxy != previous_proxy {
            bail!("Use update_proxy to change proxy settings.");
        }
        if preferences.request.client_certificates != previous_certificates {
            bail!(
                "Use add_client_certificate and remove_client_certificate to change client certificates."
            );
        }

        persist(&self.path, &preferences)?;
        Ok(preferences)
    }

    /// Resolve credentials only when an authenticated custom proxy is in use.
    pub async fn request_preferences(&self) -> Result<RequestPreferences> {
        let mut preferences = read_document(&self.path)?;
        let proxy = &mut preferences.request.proxy;

        if proxy.mode == ProxyMode::Custom
            && proxy.authentication
            && let Some(id) = &preferences.proxy_credentials_id
        {
            let secret = credentials::read(Secret::ProxyCredentials, id).await?;
            let loaded = decode_proxy_credentials(secret, "")?;
            proxy.username = loaded.username;
            proxy.password = loaded.password;
        }

        proxy.validate().map_err(anyhow::Error::msg)?;

        // A certificate whose passphrase is unavailable explains it when used.
        for certificate in &mut preferences.request.client_certificates {
            if certificate.has_passphrase {
                apply_passphrase(certificate, read_passphrase(&certificate.id).await);
            }
        }

        Ok(preferences.request)
    }

    /// Check a client certificate's files, then save it under a new ID, with
    /// its passphrase in the OS credential store.
    pub async fn add_client_certificate(
        &self,
        certificate: ClientCertificate,
    ) -> Result<Preferences> {
        let _lock = self.lock()?;
        let mut preferences = read_document(&self.path)?;
        check_no_legacy_credentials(&preferences)?;

        let certificate = prepare_certificate(certificate)?;
        certificate.check().map_err(anyhow::Error::msg)?;

        if certificate.has_passphrase {
            credentials::write(
                Secret::CertificatePassphrase,
                &certificate.id,
                certificate.passphrase.as_bytes(),
            )
            .await?;
        }

        let id = certificate.id.clone();
        let has_passphrase = certificate.has_passphrase;
        preferences.request.client_certificates.push(certificate);

        if let Err(error) = persist(&self.path, &preferences) {
            if has_passphrase {
                let _ = credentials::delete(Secret::CertificatePassphrase, &id).await;
            }
            return Err(error);
        }

        Ok(preferences)
    }

    /// Forget a client certificate and remove its passphrase from the OS
    /// credential store.
    pub async fn remove_client_certificate(&self, id: &str) -> Result<Preferences> {
        let _lock = self.lock()?;
        let mut preferences = read_document(&self.path)?;
        check_no_legacy_credentials(&preferences)?;

        let certificates = &mut preferences.request.client_certificates;
        let index = certificates
            .iter()
            .position(|certificate| certificate.id == id)
            .context("Unknown client certificate ID")?;
        let removed = certificates.remove(index);
        persist(&self.path, &preferences)?;

        if removed.has_passphrase {
            let _ = credentials::delete(Secret::CertificatePassphrase, id).await;
        }

        Ok(preferences)
    }

    /// Patch proxy configuration. Supply both credential fields to replace them;
    /// an endpoint change without replacement credentials revokes authentication.
    pub async fn update_proxy(
        &self,
        change: impl FnOnce(&mut ProxyPreferences) -> Result<()>,
        credentials: Option<(String, String)>,
    ) -> Result<Preferences> {
        let _lock = self.lock()?;
        let mut preferences = read_document(&self.path)?;
        let old_proxy = preferences.request.proxy.clone();
        let old_id = preferences.proxy_credentials_id.clone();
        let proxy = &mut preferences.request.proxy;
        change(proxy)?;

        if proxy.username != old_proxy.username || proxy.password != old_proxy.password {
            bail!("Use the credentials argument to replace proxy credentials.");
        }

        let endpoint_changed = old_proxy.host.trim().to_lowercase()
            != proxy.host.trim().to_lowercase()
            || old_proxy.port != proxy.port
            || old_proxy.protocol != proxy.protocol;
        let legacy = has_proxy_credentials(&old_proxy);
        let credentials = credentials.or_else(|| {
            (legacy && !endpoint_changed)
                .then(|| (old_proxy.username.clone(), old_proxy.password.clone()))
        });

        if endpoint_changed {
            preferences.proxy_credentials_id = None;
            proxy.username.clear();
            proxy.password.clear();
            if credentials.is_none() {
                proxy.authentication = false;
            }
        }

        let mut staged = None;
        if let Some((username, password)) = credentials {
            proxy.username = username;
            proxy.password = password;
            preferences.proxy_credentials_id = None;
            if has_proxy_credentials(proxy) {
                let id = Uuid::new_v4().to_string();
                staged = Some((id.clone(), encode_proxy_credentials(proxy)?));
                preferences.proxy_credentials_id = Some(id);
            }
        }

        proxy.validate().map_err(anyhow::Error::msg)?;
        if let Some((id, secret)) = &staged {
            credentials::write(Secret::ProxyCredentials, id, secret).await?;
        }

        proxy.username.clear();
        proxy.password.clear();

        if let Err(error) = persist(&self.path, &preferences) {
            if let Some((id, _)) = &staged {
                let _ = credentials::delete(Secret::ProxyCredentials, id).await;
            }
            return Err(error);
        }

        if old_id != preferences.proxy_credentials_id
            && let Some(id) = old_id
        {
            let _ = credentials::delete(Secret::ProxyCredentials, &id).await;
        }

        Ok(preferences)
    }

    fn lock(&self) -> Result<fs::File> {
        let directory = self
            .path
            .parent()
            .context("Preferences path has no parent")?;
        fs::create_dir_all(directory)?;
        let lock = fs::OpenOptions::new()
            // Windows only locks files opened for writing; appending is not enough.
            .create(true)
            .write(true)
            .truncate(false)
            .open(directory.join("preferences.lock"))?;
        lock.try_lock()
            .context("Preferences are being edited by another process; retry")?;
        Ok(lock)
    }
}

pub(crate) fn has_proxy_credentials(proxy: &ProxyPreferences) -> bool {
    !proxy.username.is_empty() || !proxy.password.is_empty()
}

/// Validate a certificate, resolve its file paths, and assign a fresh ID.
/// Callers run `certificate.check()` afterward (off the UI thread in the app).
pub(crate) fn prepare_certificate(mut certificate: ClientCertificate) -> Result<ClientCertificate> {
    certificate.validate().map_err(anyhow::Error::msg)?;
    certificate.files = certificate.files.absolute()?;
    certificate.id = Uuid::new_v4().to_string();
    certificate.host = certificate.host.trim().to_owned();
    certificate.has_passphrase = !certificate.passphrase.is_empty();
    certificate.passphrase_unavailable = false;
    Ok(certificate)
}

pub(crate) fn apply_passphrase(certificate: &mut ClientCertificate, passphrase: Option<String>) {
    match passphrase {
        Some(passphrase) => certificate.passphrase = passphrase,
        None => certificate.passphrase_unavailable = true,
    }
}

fn check_no_legacy_credentials(preferences: &Preferences) -> Result<()> {
    if has_proxy_credentials(&preferences.request.proxy) {
        bail!(
            "Migrate legacy proxy credentials through Settings > Proxy before editing other preferences."
        );
    }

    Ok(())
}

/// Reads preferences as saved, including any legacy plaintext proxy credentials.
/// A missing file yields the defaults.
pub(crate) fn read_document(path: &Path) -> Result<Preferences> {
    let preferences: Preferences = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).context("Invalid preferences.json")?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Preferences::default(),
        Err(error) => {
            return Err(error).with_context(|| format!("Could not read {}", path.display()));
        }
    };

    if let Some(id) = &preferences.proxy_credentials_id {
        Uuid::parse_str(id).context("Invalid proxy credential reference")?;
    }

    Ok(preferences)
}

pub(crate) fn persist(path: &Path, preferences: &Preferences) -> Result<()> {
    let parent = path.parent().context("Preferences path has no parent")?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&serde_json::to_vec_pretty(preferences)?)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(path)
        .with_context(|| format!("Could not save {}", path.display()))?;
    Ok(())
}
