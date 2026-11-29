use anyhow::Result;

use crate::credentials::{Secret, unavailable};

async fn with_keyring<T, Fut>(operation: impl FnOnce(oo7::Keyring) -> Fut) -> Result<T>
where
    Fut: Future<Output = Result<T, oo7::Error>>,
{
    async {
        let keyring = oo7::Keyring::new().await?;
        keyring.unlock().await?;
        operation(keyring).await
    }
    .await
    .map_err(|_| unavailable())
}

pub(crate) async fn read(secret: Secret, id: &str) -> Result<Option<Vec<u8>>> {
    with_keyring(|keyring| async move {
        let items = keyring.search_items(&attributes(secret, id)).await?;
        match items.first() {
            Some(item) => {
                item.unlock().await?;
                Ok(Some(item.secret().await?.to_vec()))
            }
            None => Ok(None),
        }
    })
    .await
}

pub(crate) async fn write(secret: Secret, id: &str, value: &[u8]) -> Result<()> {
    with_keyring(|keyring| async move {
        keyring
            .create_item(label(secret), &attributes(secret, id), value, true)
            .await?;
        Ok(())
    })
    .await
}

pub(crate) async fn delete(secret: Secret, id: &str) -> Result<()> {
    with_keyring(|keyring| async move { keyring.delete(&attributes(secret, id)).await }).await
}

fn label(secret: Secret) -> &'static str {
    match secret {
        Secret::ProxyCredentials => "Request Eagle proxy",
        Secret::CertificatePassphrase => "Request Eagle certificate passphrase",
        Secret::AgentEnvironment => "Request Eagle agent environment",
    }
}

fn attributes(secret: Secret, id: &str) -> [(&str, &str); 2] {
    let key = match secret {
        Secret::ProxyCredentials => "proxy-credentials-id",
        Secret::CertificatePassphrase => "certificate-passphrase-id",
        Secret::AgentEnvironment => "agent-environment-id",
    };

    [("application", "request-eagle"), (key, id)]
}
