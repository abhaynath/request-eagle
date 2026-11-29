use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use environment::Environment;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use toml_edit::{DocumentMut, Item, TableLike, Value};
use uuid::Uuid;

use crate::location::directory_name;
use crate::registry::{ENVIRONMENT_FILE_NAME, is_hidden};
use crate::toml_merge::merge_table;
use crate::{CollectionEditError, DirEntry, Entry, FileEntry, SkippedPath};
use request::{Auth, RequestScripts};

/// Collection-wide settings. Like `environment.toml`, loading skips it as a request.
pub(crate) const SETTINGS_FILE_NAME: &str = ".request-eagle-collection.toml";

pub struct Collection {
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    pub(crate) local_env: Environment,
    pub(crate) shared: SharedSettings,
    /// How many times its variables, scripts or authorization were read
    /// again after they changed outside the app, as a request's file counts.
    pub(crate) outside_changes: u64,
}

/// The settings a collection shares with its requests: scripts that run
/// around each of them, and the authorization they inherit.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct SharedSettings {
    #[serde(default, skip_serializing_if = "RequestScripts::is_empty")]
    pub scripts: RequestScripts,
    #[serde(default, skip_serializing_if = "Auth::is_unset")]
    pub auth: Auth,
}

impl Collection {
    pub(crate) fn empty(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        Self {
            path: path.to_path_buf(),
            entries: Vec::new(),
            local_env: Environment {
                path: path.join(ENVIRONMENT_FILE_NAME),
                entries: HashMap::new(),
                secrets: Default::default(),
            },
            shared: SharedSettings::default(),
            outside_changes: 0,
        }
    }

    /// Loads the collection at `path`. Requests and folders that cannot be
    /// read are added to `skipped` and left out.
    pub(crate) fn from_path(
        path: impl AsRef<Path>,
        local_env: Environment,
        skipped: &mut Vec<SkippedPath>,
    ) -> Result<Self, CollectionLoadError> {
        let path = path.as_ref();
        if !fs::metadata(path).map_err(read_err(path))?.is_dir() {
            return Err(CollectionLoadError::UnsupportedPath {
                path: path.to_path_buf(),
            });
        }

        let excluded = [local_env.path.clone(), path.join(SETTINGS_FILE_NAME)];
        let shared = Self::load_settings(path)?;
        let entries = load_directory(path, &excluded, skipped)?.entries;

        Ok(Self {
            path: path.to_path_buf(),
            entries,
            local_env,
            shared,
            outside_changes: 0,
        })
    }

    /// Reads the scripts and authorization that the collection at `path`
    /// shares with its requests.
    pub fn load_settings(path: &Path) -> Result<SharedSettings, CollectionLoadError> {
        let path = path.join(SETTINGS_FILE_NAME);
        let source = match fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(SharedSettings::default());
            }
            Err(source) => return Err(read_err(&path)(source)),
        };

        toml::from_str(&source).map_err(|source| CollectionLoadError::Parse { path, source })
    }

    /// Saves variables, scripts and authorization together. If the second
    /// file cannot be written, the first is restored, so a failed save
    /// changes nothing. Unless `overwrite` is set, neither file is written
    /// over a change made to it outside the app.
    pub(crate) fn save_settings(
        &mut self,
        variables: HashMap<String, String>,
        shared: SharedSettings,
        overwrite: bool,
    ) -> Result<(), CollectionEditError> {
        if !overwrite {
            self.check_unchanged_outside(&variables, &shared)?;
        }

        let scripts_path = self.path.join(SETTINGS_FILE_NAME);
        let scripts_changed = self.shared != shared;
        let variables_changed = self.local_env.entries != variables;
        let previous_scripts = if scripts_changed && variables_changed {
            read_optional(&scripts_path)?
        } else {
            None
        };

        if scripts_changed {
            write_settings(&scripts_path, &shared)?;
        }

        if variables_changed {
            // The collection page has no secret toggle; keep the flags
            // of variables that are still there.
            let mut secrets = self.local_env.secrets.clone();
            secrets.retain(|key| variables.contains_key(key));
            let environment = Environment {
                path: self.local_env.path.clone(),
                secrets,
                entries: variables,
            };

            if let Err(error) = environment.save_file() {
                if scripts_changed
                    && let Err(restore) = restore_file(&scripts_path, previous_scripts)
                {
                    return Err(io::Error::other(format!(
                        "{error}; could not restore the collection settings: {restore}"
                    ))
                    .into());
                }

                return Err(error.into());
            }

            self.local_env = environment;
        }

        if scripts_changed {
            self.shared = shared;
        }

        Ok(())
    }

    /// Fails when saving these settings would write over a change made to
    /// their files outside the app. Only a file that is about to be written
    /// can lose a change.
    pub(crate) fn check_unchanged_outside(
        &self,
        variables: &HashMap<String, String>,
        shared: &SharedSettings,
    ) -> Result<(), CollectionEditError> {
        let scripts_changed = self.shared != *shared;
        let variables_changed = self.local_env.entries != *variables;

        if (scripts_changed && self.settings_changed_outside())
            || (variables_changed && self.variables_changed_outside())
        {
            return Err(CollectionEditError::ChangedOnDisk);
        }

        Ok(())
    }

    /// Reads the variables, scripts and authorization again, taking the
    /// changes made to their files outside the app.
    pub(crate) fn reload_settings(&mut self) -> Result<(), CollectionEditError> {
        let shared = Self::load_settings(&self.path)?;
        let local_env = Environment::from_file(&self.local_env.path)?;
        let changed = self.env_differs(&local_env) || self.shared != shared;

        self.local_env = local_env;
        self.shared = shared;
        self.outside_changes += u64::from(changed);

        Ok(())
    }

    /// Whether the settings file holds other scripts or authorization than
    /// those last read from it or saved to it. A file that cannot be read
    /// anymore changed too.
    fn settings_changed_outside(&self) -> bool {
        // Compared as they are written, in case settings read back in
        // another form than they were saved in.
        Self::load_settings(&self.path).map_or(true, |latest| {
            latest != self.shared
                && toml::to_string(&latest).ok() != toml::to_string(&self.shared).ok()
        })
    }

    /// Whether `environment.toml` holds other variables than those last
    /// read from it or saved to it.
    fn variables_changed_outside(&self) -> bool {
        Environment::from_file(&self.local_env.path)
            .map_or(true, |latest| self.env_differs(&latest))
    }

    fn env_differs(&self, other: &Environment) -> bool {
        self.local_env.entries != other.entries || self.local_env.secrets != other.secrets
    }

    /// The collection's own files, which requests and folders cannot replace.
    pub(crate) fn reserved_paths(&self) -> [PathBuf; 2] {
        [
            self.local_env.path.clone(),
            self.path.join(SETTINGS_FILE_NAME),
        ]
    }

    pub fn local_env(&self) -> &Environment {
        &self.local_env
    }

    /// A page opened from the collection keeps the count it opened with, and
    /// a later count tells it that it edits older settings than these.
    pub fn outside_changes(&self) -> u64 {
        self.outside_changes
    }

    /// Whether `other`, the same collection read again, holds other
    /// variables, scripts or authorization.
    pub(crate) fn settings_differ(&self, other: &Collection) -> bool {
        self.env_differs(&other.local_env) || self.shared != other.shared
    }

    pub fn scripts(&self) -> &RequestScripts {
        &self.shared.scripts
    }

    /// What requests that inherit their authorization send.
    pub fn auth(&self) -> &Auth {
        &self.shared.auth
    }
}

fn write_settings(path: &Path, settings: &SharedSettings) -> Result<(), CollectionSaveError> {
    if settings.scripts.is_empty() && settings.auth.is_unset() {
        return restore_file(path, None).map_err(write_err(path));
    }

    let content =
        toml::to_string_pretty(settings).map_err(|source| CollectionSaveError::Serialize {
            path: path.to_path_buf(),
            source,
        })?;

    write_file_atomically(path, content.as_bytes()).map_err(write_err(path))
}

pub(crate) fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Writes `content`, or removes the file when there is none.
pub(crate) fn restore_file(path: &Path, content: Option<Vec<u8>>) -> io::Result<()> {
    match content {
        Some(content) => write_file_atomically(path, &content),
        None => match fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        },
    }
}

/// Whether `path` names one of the `reserved` files. Filesystems can ignore
/// case, so the comparison does too.
pub(crate) fn is_reserved(reserved: &[PathBuf], path: &Path) -> bool {
    reserved.iter().any(|reserved| {
        reserved.parent() == path.parent()
            && reserved
                .file_name()
                .zip(path.file_name())
                .is_some_and(|(a, b)| {
                    a.to_string_lossy()
                        .eq_ignore_ascii_case(&b.to_string_lossy())
                })
    })
}

/// Loads a folder's requests and subfolders. Those that cannot be read are
/// added to `skipped` and left out; only failing to read `path` itself is an
/// error.
fn load_directory(
    path: &Path,
    excluded: &[PathBuf],
    skipped: &mut Vec<SkippedPath>,
) -> Result<DirEntry, CollectionLoadError> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(path).map_err(read_err(path))? {
        match entry {
            Ok(entry) => paths.push(entry.path()),
            Err(error) => skipped.push(SkippedPath::new(path, &error)),
        }
    }
    paths.sort();

    let mut entries = Vec::new();
    for child in paths {
        if excluded.contains(&child) {
            continue;
        }

        let file_type = match fs::symlink_metadata(&child) {
            Ok(metadata) => metadata.file_type(),
            Err(error) => {
                skipped.push(SkippedPath::new(&child, &error));
                continue;
            }
        };

        // Hidden folders, such as `.git`, are not the collection's.
        let entry = if file_type.is_dir() && !is_hidden(&child) {
            load_directory(&child, excluded, skipped).map(Entry::Directory)
        } else if file_type.is_file() && child.extension().is_some_and(|ext| ext == "toml") {
            load_file(&child).map(Entry::File)
        } else {
            continue;
        };

        match entry {
            Ok(entry) => entries.push(entry),
            Err(error) => skipped.push(SkippedPath::new(&child, &error)),
        }
    }

    // Without a readable order, entries keep the loader's alphabetical order.
    if let Err(error) = crate::order::apply(path, &mut entries) {
        skipped.push(SkippedPath::new(
            &path.join(crate::order::FILE_NAME),
            &error,
        ));
    }

    Ok(DirEntry {
        path: path.to_path_buf(),
        name: directory_name(path),
        entries,
    })
}

pub(crate) fn load_file(path: &Path) -> Result<FileEntry, CollectionLoadError> {
    let raw_content = fs::read_to_string(path).map_err(read_err(path))?;

    let mut entry: FileEntry =
        toml::from_str(&raw_content).map_err(|source| CollectionLoadError::Parse {
            path: path.to_path_buf(),
            source,
        })?;

    entry.path = path.to_path_buf();
    entry.raw_content = raw_content;

    Ok(entry)
}

pub(crate) fn save_file(entry: &mut FileEntry) -> Result<(), CollectionSaveError> {
    if let Some(parent) = entry.path.parent() {
        fs::create_dir_all(parent).map_err(write_err(parent))?;
    }

    let updates = render(entry)?;
    let mut document = parse_document(&entry.path, &entry.raw_content)?;

    // A request that changes protocol keeps none of its previous fields.
    if document
        .get("request")
        .and_then(|request| request.get("type"))
        .and_then(Item::as_str)
        != updates["request"].get("type").and_then(Item::as_str)
    {
        document.remove("request");
    }

    // Optional fields omitted by serialization must also disappear from the file.
    if let (Some(request), Some(update)) = (
        document
            .get_mut("request")
            .and_then(Item::as_table_like_mut),
        updates["request"].as_table_like(),
    ) {
        remove_missing(
            request,
            update,
            &[
                "headers",
                "body",
                "query",
                "path_variables",
                "scripts",
                "tls",
                "method",
                "message",
                "metadata",
                "definition",
                "settings",
                "auth",
            ],
        );

        // A body of another type keeps none of the previous type's fields.
        if let (Some(current), Some(body_update)) = (
            request.get_mut("body").and_then(Item::as_table_like_mut),
            update.get("body").and_then(Item::as_table_like),
        ) {
            remove_missing(
                current,
                body_update,
                &["language", "text", "fields", "parts", "file"],
            );
        }

        // gRPC definitions, settings, scripts and authorizations also omit
        // optional fields, such as import paths once they are removed or
        // the fields of another kind of authorization.
        for table in ["definition", "settings", "scripts", "auth"] {
            if let (Some(current), Some(table_update)) = (
                request.get_mut(table).and_then(Item::as_table_like_mut),
                update.get(table).and_then(Item::as_table_like),
            ) {
                let stale: Vec<_> = current
                    .iter()
                    .map(|(key, _)| key.to_owned())
                    .filter(|key| table_update.get(key).is_none())
                    .collect();

                for key in stale {
                    current.remove(&key);
                }
            }
        }
    }

    merge_table(document.as_table_mut(), updates.as_table());

    let raw_content = document.to_string();
    write_file_atomically(&entry.path, raw_content.as_bytes()).map_err(write_err(&entry.path))?;

    entry.raw_content = raw_content;

    Ok(())
}

/// Removes keys from `table` that are in `keys` and absent from `update`,
/// leaving unknown user or tool fields untouched.
fn remove_missing(table: &mut dyn TableLike, update: &dyn TableLike, keys: &[&str]) {
    for &key in keys {
        if update.get(key).is_none() {
            table.remove(key);
        }
    }
}

/// Serializes a request file. Header, parameter and metadata rows stay one
/// inline array, which TOML would split into `[[request.headers]]` sections
/// once every row is a table.
pub(crate) fn render(entry: &FileEntry) -> Result<DocumentMut, CollectionSaveError> {
    let rendered =
        toml::to_string_pretty(entry).map_err(|source| CollectionSaveError::Serialize {
            path: entry.path.clone(),
            source,
        })?;
    let mut document = parse_document(&entry.path, &rendered)?;

    if let Some(request) = document
        .get_mut("request")
        .and_then(Item::as_table_like_mut)
    {
        for (_, item) in request.iter_mut() {
            if let Item::ArrayOfTables(rows) = item {
                *item = Item::Value(Value::Array(std::mem::take(rows).into_array()));
            }
        }
    }

    Ok(document)
}

fn parse_document(path: &Path, text: &str) -> Result<DocumentMut, CollectionSaveError> {
    text.parse().map_err(|source| CollectionSaveError::Edit {
        path: path.to_path_buf(),
        source,
    })
}

fn read_err(path: &Path) -> impl FnOnce(io::Error) -> CollectionLoadError + '_ {
    move |source| CollectionLoadError::Read {
        path: path.to_path_buf(),
        source,
    }
}

fn write_err(path: &Path) -> impl FnOnce(io::Error) -> CollectionSaveError + '_ {
    move |source| CollectionSaveError::Write {
        path: path.to_path_buf(),
        source,
    }
}

pub(crate) fn write_file_atomically(path: &Path, content: &[u8]) -> io::Result<()> {
    let permissions = match fs::metadata(path) {
        Ok(metadata) if metadata.permissions().readonly() => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The request file is read-only.",
            ));
        }
        Ok(metadata) => Some(metadata.permissions()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };

    write_temp_and_rename(path, content, permissions)
}

pub(crate) fn replace_file_atomically(path: &Path, content: &[u8]) -> io::Result<()> {
    write_temp_and_rename(path, content, None)
}

fn write_temp_and_rename(
    path: &Path,
    content: &[u8],
    permissions: Option<fs::Permissions>,
) -> io::Result<()> {
    let temporary = path.with_file_name(format!(".request-eagle-{}.tmp", Uuid::new_v4()));
    let mut file = fs::File::create_new(&temporary)?;
    let result = (|| {
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }

    result
}

impl CollectionLoadError {
    /// The file or folder that could not be loaded.
    pub fn path(&self) -> &Path {
        match self {
            Self::Read { path, .. } | Self::Parse { path, .. } | Self::UnsupportedPath { path } => {
                path
            }
        }
    }
}

#[derive(Debug, Error)]
pub enum CollectionLoadError {
    #[error("failed to read {}: {source}", .path.display())]
    Read { path: PathBuf, source: io::Error },

    #[error("failed to parse {}: {source}", .path.display())]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },

    #[error("unsupported collection path {}", .path.display())]
    UnsupportedPath { path: PathBuf },
}

#[derive(Debug, Error)]
pub enum CollectionSaveError {
    #[error("failed to serialize collection file {}: {source}", .path.display())]
    Serialize {
        path: PathBuf,
        source: toml::ser::Error,
    },

    #[error("failed to edit collection file {}: {source}", .path.display())]
    Edit {
        path: PathBuf,
        source: toml_edit::TomlError,
    },

    #[error("failed to write {}: {source}", .path.display())]
    Write { path: PathBuf, source: io::Error },
}
