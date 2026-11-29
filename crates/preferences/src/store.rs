use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
};

use anyhow::{Context as _, Result, bail};
use gpui_kit::{App, AsyncApp, Global, Task};
use uuid::Uuid;

use crate::credentials::{
    self, ProxyCredentials, Secret, decode_proxy_credentials, encode_proxy_credentials,
    read_passphrase,
};
use crate::file::{
    apply_passphrase, has_proxy_credentials, persist, prepare_certificate, read_document,
};
use crate::{ClientCertificate, Preferences, ProxyMode, ProxyPreferences};

const PROXY_RECOVERY_HINT: &str = ". Enter them again in Settings > Proxy.";

impl Global for Preferences {}

#[derive(Default)]
struct Storage {
    path: Option<PathBuf>,
    load_error: Option<String>,
    credential_error: Option<String>,
    legacy_credentials: bool,
    proxy_writes: Rc<async_lock::Mutex<()>>,
    proxy_revision: u64,
}

impl Global for Storage {}

pub fn init(cx: &mut App) {
    if !cx.has_global::<Preferences>() {
        cx.set_global(Preferences::default());
    }

    if !cx.has_global::<Storage>() {
        cx.set_global(Storage::default());
    }
}

pub fn credential_error(cx: &App) -> Option<&str> {
    cx.try_global::<Storage>()?.credential_error.as_deref()
}

/// Why preferences.json could not be read, in which case the app runs with
/// defaults.
pub fn load_error(cx: &App) -> Option<&str> {
    cx.try_global::<Storage>()?.load_error.as_deref()
}

/// Load before opening the workspace. Keyring operations run off the UI thread.
pub fn load(directory: impl AsRef<Path>, cx: &mut App) -> Task<Result<()>> {
    init(cx);

    let path = directory.as_ref().join("preferences.json");
    let storage = cx.global_mut::<Storage>();
    storage.path = Some(path.clone());
    storage.load_error = None;
    storage.credential_error = None;
    storage.legacy_credentials = false;

    let preferences = match read_document(&path) {
        Ok(preferences) => preferences,
        Err(error) => {
            cx.global_mut::<Storage>().load_error = Some(format!("{error:#}"));
            return Task::ready(Err(error));
        }
    };
    let legacy = has_proxy_credentials(&preferences.request.proxy);
    let id = preferences.proxy_credentials_id.clone();
    let passphrases = preferences
        .request
        .client_certificates
        .iter()
        .filter(|certificate| certificate.has_passphrase)
        .map(|certificate| certificate.id.clone())
        .collect::<Vec<_>>();
    cx.global_mut::<Storage>().legacy_credentials = legacy;
    cx.set_global(preferences);

    cx.spawn(async move |cx| {
        // A certificate whose passphrase is unavailable explains it when used.
        if !passphrases.is_empty() {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let mut loaded = Vec::with_capacity(passphrases.len());
                    for id in passphrases {
                        let passphrase = read_passphrase(&id).await;
                        loaded.push((id, passphrase));
                    }
                    loaded
                })
                .await;

            cx.update(|cx| {
                mutate_preferences(cx, |preferences| {
                    for (id, passphrase) in loaded {
                        if let Some(certificate) = preferences
                            .request
                            .client_certificates
                            .iter_mut()
                            .find(|certificate| certificate.id == id)
                        {
                            apply_passphrase(certificate, passphrase);
                        }
                    }
                });
            });
        }

        let result = if legacy {
            // The plaintext document remains untouched until the keyring write succeeds.
            let task =
                cx.update(|cx| update_proxy(cx.global::<Preferences>().request.proxy.clone(), cx));
            task.await
        } else if let Some(id) = id {
            read_proxy_credentials(id, cx).await.map(|credentials| {
                cx.update(|cx| {
                    mutate_preferences(cx, |preferences| {
                        preferences.request.proxy.username = credentials.username;
                        preferences.request.proxy.password = credentials.password;
                    });
                });
            })
        } else {
            Ok(())
        };

        if let Err(error) = &result {
            cx.update(|cx| {
                cx.global_mut::<Storage>().credential_error = Some(error.to_string());
                mutate_preferences(cx, |preferences| {
                    preferences.request.proxy.credentials_unavailable = true;
                });
            });
        }

        result
    })
}

/// Persist ordinary preferences before publishing them. Credential changes use
/// update_proxy so that keyring access never blocks the UI thread.
pub fn update(cx: &mut App, change: impl FnOnce(&mut Preferences)) -> Result<()> {
    init(cx);
    check_writable(cx)?;

    let previous = cx.global::<Preferences>();
    let mut preferences = previous.clone();
    change(&mut preferences);

    if let Some(path) = &cx.global::<Storage>().path {
        if preferences.request.proxy != previous.request.proxy {
            bail!("Proxy settings must be saved through the credential store.");
        }

        if preferences.request.client_certificates != previous.request.client_certificates {
            bail!("Client certificates must be saved through the credential store.");
        }

        persist(path, &preferences)?;
    }

    cx.set_global(preferences);
    Ok(())
}

/// Serialize proxy edits, stage a new encrypted entry, then atomically replace
/// the JSON reference. A failed file save cannot damage the previous credentials.
pub fn update_proxy(mut proxy: ProxyPreferences, cx: &mut App) -> Task<Result<()>> {
    init(cx);
    let storage = cx.global_mut::<Storage>();
    storage.proxy_revision += 1;
    let revision = storage.proxy_revision;
    let writes = storage.proxy_writes.clone();

    // Detach the actual write from the caller: closing the editor must not cancel
    // a transaction after the OS has accepted its new secret.
    let (send, receive) = futures_channel::oneshot::channel();
    cx.spawn(async move |cx| {
        let _guard = writes.lock().await;

        // Coalesce drafts still waiting for the keyring. Correctness must not
        // depend on the executor polling foreground tasks in submission order.
        if cx.read_global::<Storage, _>(|storage, _| storage.proxy_revision != revision) {
            let _ = send.send(Ok(()));
            return;
        }

        let result: Result<()> = async {
            let (previous, path, legacy) = cx.update(|cx| {
                check_load_error(cx)?;
                let storage = cx.global::<Storage>();
                Ok::<_, anyhow::Error>((
                    cx.global::<Preferences>().clone(),
                    storage.path.clone(),
                    storage.legacy_credentials,
                ))
            })?;
            let old_proxy = &previous.request.proxy;
            let mut changed =
                proxy.username != old_proxy.username || proxy.password != old_proxy.password;

            // Retry a failed startup read without replacing inaccessible secrets
            // with empty inputs. Disabling proxy authentication still works.
            if proxy.credentials_unavailable && !old_proxy.credentials_unavailable && !legacy {
                // An earlier queued edit already restored the secret. This draft
                // still has the empty fields from before that read completed.
                proxy.username = old_proxy.username.clone();
                proxy.password = old_proxy.password.clone();
                proxy.credentials_unavailable = false;
                changed = false;
            } else if old_proxy.credentials_unavailable && !changed && !legacy {
                if proxy.mode == ProxyMode::Custom && proxy.authentication {
                    if let Some(id) = previous.proxy_credentials_id.clone() {
                        let restored = read_proxy_credentials(id, cx).await?;
                        proxy.username = restored.username;
                        proxy.password = restored.password;
                    }
                    proxy.credentials_unavailable = false;
                } else {
                    proxy.credentials_unavailable = true;
                }
            } else {
                proxy.credentials_unavailable = false;
            }
            proxy.validate().map_err(anyhow::Error::msg)?;

            if proxy == previous.request.proxy && !legacy {
                return Ok(());
            }

            // Restoration above reuses the same entry.
            changed |= legacy;
            let staged = (changed && path.is_some() && has_proxy_credentials(&proxy))
                .then(|| Uuid::new_v4().to_string());
            let new_id = if changed && path.is_some() {
                staged.clone()
            } else {
                previous.proxy_credentials_id.clone()
            };

            if let Some(id) = staged.clone() {
                let secret = encode_proxy_credentials(&proxy)?;
                cx.background_executor()
                    .spawn(async move {
                        credentials::write(Secret::ProxyCredentials, &id, &secret).await
                    })
                    .await?;
            }

            let saved = cx.update(|cx| {
                // Other settings can change while the OS keyring is open.
                let mut preferences = cx.global::<Preferences>().clone();
                preferences.request.proxy = proxy;
                preferences.proxy_credentials_id = new_id.clone();

                if let Some(path) = &path {
                    persist(path, &preferences)?;
                }

                let storage = cx.global_mut::<Storage>();
                storage.legacy_credentials = false;
                if !preferences.request.proxy.credentials_unavailable {
                    storage.credential_error = None;
                }
                cx.set_global(preferences);
                Ok(())
            });

            if saved.is_err() {
                if let Some(id) = staged {
                    let _ = delete_secret(Secret::ProxyCredentials, id, cx).await;
                }
            } else if previous.proxy_credentials_id != new_id
                && let Some(id) = previous.proxy_credentials_id
                && delete_secret(Secret::ProxyCredentials, id, cx)
                    .await
                    .is_err()
            {
                // The new reference is already durable. Cleanup failures must
                // not roll it back; any orphan remains encrypted in the keyring.
                eprintln!("Could not remove an unused encrypted proxy credential entry");
            }

            saved
        }
        .await;

        cx.update(|cx| {
            if let Err(error) = &result {
                cx.global_mut::<Storage>().credential_error = Some(error.to_string());
            } else if !cx
                .global::<Preferences>()
                .request
                .proxy
                .credentials_unavailable
            {
                cx.global_mut::<Storage>().credential_error = None;
            }
        });
        let _ = send.send(result);
    })
    .detach();

    cx.spawn(async move |_| receive.await.context("Proxy save was interrupted")?)
}

/// Check a client certificate's files, then save it under a new ID. Its
/// passphrase goes to the OS credential store before the preferences refer to it.
pub fn add_client_certificate(certificate: ClientCertificate, cx: &mut App) -> Task<Result<()>> {
    init(cx);

    let certificate = match check_writable(cx).and_then(|()| prepare_certificate(certificate)) {
        Ok(certificate) => certificate,
        Err(error) => return Task::ready(Err(error)),
    };

    let path = cx.global::<Storage>().path.clone();
    let staged = certificate.has_passphrase && path.is_some();

    cx.spawn(async move |cx| {
        // Reading and decrypting the files must not block the UI.
        let certificate = cx
            .background_executor()
            .spawn(async move {
                certificate.check().map_err(anyhow::Error::msg)?;
                if staged {
                    credentials::write(
                        Secret::CertificatePassphrase,
                        &certificate.id,
                        certificate.passphrase.as_bytes(),
                    )
                    .await?;
                }
                Ok::<_, anyhow::Error>(certificate)
            })
            .await?;

        let id = certificate.id.clone();
        let saved = cx.update(|cx| {
            check_writable(cx)?;

            // Other settings can change while the OS keyring is open.
            let mut preferences = cx.global::<Preferences>().clone();
            preferences.request.client_certificates.push(certificate);

            if let Some(path) = &path {
                persist(path, &preferences)?;
            }

            cx.set_global(preferences);
            Ok(())
        });

        if saved.is_err() && staged {
            let _ = delete_secret(Secret::CertificatePassphrase, id, cx).await;
        }

        saved
    })
}

/// Forget a client certificate, then remove its passphrase from the OS
/// credential store.
pub fn remove_client_certificate(id: &str, cx: &mut App) -> Result<()> {
    init(cx);
    check_writable(cx)?;

    let mut preferences = cx.global::<Preferences>().clone();
    let certificates = &mut preferences.request.client_certificates;
    let Some(index) = certificates
        .iter()
        .position(|certificate| certificate.id == id)
    else {
        return Ok(());
    };
    let removed = certificates.remove(index);

    if let Some(path) = &cx.global::<Storage>().path {
        persist(path, &preferences)?;

        if removed.has_passphrase {
            // The preferences no longer refer to it, so a failure leaves only
            // an unused encrypted entry.
            let id = id.to_owned();
            cx.background_executor()
                .spawn(async move {
                    if credentials::delete(Secret::CertificatePassphrase, &id)
                        .await
                        .is_err()
                    {
                        eprintln!("Could not remove an unused certificate passphrase entry");
                    }
                })
                .detach();
        }
    }

    cx.set_global(preferences);
    Ok(())
}

/// The values of an agent's environment variables, by name, from the OS
/// credential store.
pub fn agent_environment(provider: &str, cx: &App) -> Task<Result<BTreeMap<String, String>>> {
    if cx.try_global::<Storage>().is_none() {
        return Task::ready(Ok(BTreeMap::new()));
    }

    let provider = provider.to_owned();
    cx.background_executor().spawn(async move {
        match credentials::read(Secret::AgentEnvironment, &provider).await? {
            Some(secret) => serde_json::from_slice(&secret)
                .context("The agent's saved environment variables could not be decoded"),
            None => Ok(BTreeMap::new()),
        }
    })
}

/// Save an agent's environment variables: their values in the OS credential
/// store, then their names in the preferences.
pub fn update_agent_environment(
    provider: &str,
    variables: BTreeMap<String, String>,
    cx: &mut App,
) -> Task<Result<()>> {
    init(cx);
    if let Err(error) = check_writable(cx) {
        return Task::ready(Err(error));
    }

    let secret = if variables.is_empty() {
        None
    } else {
        match serde_json::to_vec(&variables) {
            Ok(secret) => Some(secret),
            Err(error) => return Task::ready(Err(error.into())),
        }
    };
    let target = provider.to_owned();
    let write = cx.background_executor().spawn(async move {
        match secret {
            Some(secret) => credentials::write(Secret::AgentEnvironment, &target, &secret).await,
            None => credentials::delete(Secret::AgentEnvironment, &target).await,
        }
    });
    let provider = provider.to_owned();

    cx.spawn(async move |cx| {
        write.await?;
        cx.update(|cx| {
            update(cx, |preferences| {
                preferences
                    .agents
                    .providers
                    .entry(provider)
                    .or_default()
                    .environment = variables.into_keys().collect();
            })
        })
    })
}

fn mutate_preferences(cx: &mut App, change: impl FnOnce(&mut Preferences)) {
    let mut preferences = cx.global::<Preferences>().clone();
    change(&mut preferences);
    cx.set_global(preferences);
}

fn read_proxy_credentials(id: String, cx: &AsyncApp) -> Task<Result<ProxyCredentials>> {
    cx.background_executor().spawn(async move {
        let secret = credentials::read(Secret::ProxyCredentials, &id).await?;
        decode_proxy_credentials(secret, PROXY_RECOVERY_HINT)
    })
}

fn delete_secret(secret: Secret, id: String, cx: &AsyncApp) -> Task<Result<()>> {
    cx.background_executor()
        .spawn(async move { credentials::delete(secret, &id).await })
}

/// Whether preferences can be saved now. Legacy proxy credentials must reach
/// the credential store first, or saving would drop them.
fn check_writable(cx: &App) -> Result<()> {
    check_load_error(cx)?;

    if cx.global::<Storage>().legacy_credentials {
        bail!(
            "Unlock your credential store and retry in Settings > Proxy before saving preferences."
        );
    }

    Ok(())
}

fn check_load_error(cx: &App) -> Result<()> {
    if let Some(error) = &cx.global::<Storage>().load_error {
        bail!("{error}. Fix the preferences file and reload before saving changes.");
    }
    Ok(())
}
