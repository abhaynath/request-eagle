use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub struct Environment {
    pub path: PathBuf,
    pub entries: HashMap<String, String>,
    /// Variables whose values editors hide until revealed. Requests use
    /// their values like any other.
    pub secrets: HashSet<String>,
}

/// A variable in the file. A plain string is the original format and is
/// not secret; a secret variable is a table with its value and the flag.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum FileVariable<'a> {
    Plain(Cow<'a, str>),
    Flagged {
        value: Cow<'a, str>,
        #[serde(default)]
        secret: bool,
    },
}

impl Environment {
    /// Loads an environment file. A missing file loads as an empty environment.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, EnvironmentLoadError> {
        let path = path.as_ref();
        let source = match fs::read_to_string(path) {
            Ok(source) => source,
            Err(source) if source.kind() == io::ErrorKind::NotFound => String::new(),
            Err(source) => {
                return Err(EnvironmentLoadError::Read {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };

        Self::from_toml(path, &source)
    }

    pub fn save_file(&self) -> Result<(), EnvironmentSaveError> {
        let entries: BTreeMap<&str, FileVariable<'_>> = self
            .entries
            .iter()
            .map(|(key, value)| {
                let value = Cow::Borrowed(value.as_str());
                let variable = if self.secrets.contains(key) {
                    FileVariable::Flagged {
                        value,
                        secret: true,
                    }
                } else {
                    FileVariable::Plain(value)
                };

                (key.as_str(), variable)
            })
            .collect();

        let source =
            toml::to_string_pretty(&entries).map_err(|source| EnvironmentSaveError::Serialize {
                path: self.path.clone(),
                source,
            })?;

        write_file_atomically(&self.path, source.as_bytes()).map_err(|source| {
            EnvironmentSaveError::Write {
                path: self.path.clone(),
                source,
            }
        })
    }

    pub fn resolve(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    pub(super) fn from_toml(path: &Path, source: &str) -> Result<Self, EnvironmentLoadError> {
        let variables: HashMap<String, FileVariable<'_>> =
            toml::from_str(source).map_err(|source| EnvironmentLoadError::Parse {
                path: path.to_path_buf(),
                source,
            })?;

        let mut entries = HashMap::with_capacity(variables.len());
        let mut secrets = HashSet::new();
        for (key, variable) in variables {
            let value = match variable {
                FileVariable::Plain(value) => value,
                FileVariable::Flagged { value, secret } => {
                    if secret {
                        secrets.insert(key.clone());
                    }

                    value
                }
            };

            entries.insert(key, value.into_owned());
        }

        Ok(Self {
            path: path.to_path_buf(),
            entries,
            secrets,
        })
    }
}

/// Replaces the file whole, so a save that fails midway leaves the previous
/// variables rather than a part of the new ones.
fn write_file_atomically(path: &Path, content: &[u8]) -> io::Result<()> {
    // A link to variables shared from elsewhere stays a link: the file it
    // leads to is the one replaced.
    let target = match fs::canonicalize(path) {
        Ok(target) => target,
        Err(error) if error.kind() == io::ErrorKind::NotFound => path.to_path_buf(),
        Err(error) => return Err(error),
    };

    let permissions = match fs::metadata(&target) {
        Ok(metadata) if metadata.permissions().readonly() => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The environment file is read-only.",
            ));
        }
        Ok(metadata) => Some(metadata.permissions()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };

    let temporary = target.with_file_name(format!(".request-eagle-{}.tmp", Uuid::new_v4()));
    let mut file = fs::File::create_new(&temporary)?;
    let result = (|| {
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, &target)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }

    result
}

#[derive(Debug, Error)]
pub enum EnvironmentLoadError {
    #[error("failed to read {}: {source}", .path.display())]
    Read { path: PathBuf, source: io::Error },

    #[error("failed to parse {}: {source}", .path.display())]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
}

#[derive(Debug, Error)]
pub enum EnvironmentSaveError {
    #[error("failed to serialize environment for {}: {source}", .path.display())]
    Serialize {
        path: PathBuf,
        source: toml::ser::Error,
    },

    #[error("failed to write {}: {source}", .path.display())]
    Write { path: PathBuf, source: io::Error },
}
