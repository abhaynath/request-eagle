use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

use environment::{EnvironmentLoadError, EnvironmentSaveError};
use thiserror::Error;

use crate::collection::{is_reserved, load_file, save_file};
use crate::{
    Collection, CollectionLoadError, CollectionRegistry, CollectionSaveError, Entry, FileEntry,
    SharedSettings, order,
};
use request::Request;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MovePlacement {
    Before,
    After,
    Inside,
}

impl CollectionRegistry {
    /// Saves a request without replacing its identity or externally edited
    /// metadata. A request that changed in its file since it was last read
    /// here is not saved, so a change made outside the app is not lost.
    pub fn update_request(
        &mut self,
        path: &Path,
        expected_id: &str,
        request: Request,
    ) -> Result<(), CollectionEditError> {
        self.save_request(path, expected_id, request, false)
    }

    /// Saves a request over the one its file holds now, once the user chose
    /// to keep their own changes. Externally edited metadata still stays.
    pub fn overwrite_request(
        &mut self,
        path: &Path,
        expected_id: &str,
        request: Request,
    ) -> Result<(), CollectionEditError> {
        self.save_request(path, expected_id, request, true)
    }

    /// Reads a request's file again, taking the changes made to it outside
    /// the app.
    pub fn reload_request(
        &mut self,
        path: &Path,
        expected_id: &str,
    ) -> Result<(), CollectionEditError> {
        let (file, latest) = self.latest_file(path, expected_id)?;
        take_latest(file, latest);

        Ok(())
    }

    /// Renames a request, unless its file now holds a different request.
    pub fn rename_request(
        &mut self,
        path: &Path,
        expected_id: &str,
        name: &str,
    ) -> Result<(), CollectionEditError> {
        let name = validate_item_name(name)?;
        let (file, latest) = self.latest_file(path, expected_id)?;
        rename_file(file, latest, name)
    }

    /// Saves a request in the latest content of its file, keeping comments
    /// and external edits, as long as it is still the expected request.
    /// Unless `overwrite` is set, a request changed outside the app stays.
    fn save_request(
        &mut self,
        path: &Path,
        expected_id: &str,
        request: Request,
        overwrite: bool,
    ) -> Result<(), CollectionEditError> {
        let (file, mut updated) = self.latest_file(path, expected_id)?;
        if !overwrite && request_changed(file, &updated) {
            return Err(CollectionEditError::ChangedOnDisk);
        }

        updated.request = request;
        updated.outside_changes = file.outside_changes;
        save_file(&mut updated)?;
        *file = updated;

        Ok(())
    }

    /// The request at `path` and the latest content read from its file, as long
    /// as both still belong to `expected_id`.
    fn latest_file(
        &mut self,
        path: &Path,
        expected_id: &str,
    ) -> Result<(&mut FileEntry, FileEntry), CollectionEditError> {
        let file = self
            .collections
            .iter_mut()
            .find_map(
                |collection| match find_entry(&mut collection.entries, path) {
                    Some(Entry::File(file)) => Some(file),
                    _ => None,
                },
            )
            .ok_or(CollectionEditError::NotFound)?;

        if file.id != expected_id {
            return Err(CollectionEditError::RequestReplaced);
        }

        let latest = load_file(path)?;
        if latest.id != expected_id {
            return Err(CollectionEditError::RequestReplaced);
        }

        Ok((file, latest))
    }

    /// Saves the collection's variables to `environment.toml` and its scripts
    /// and authorization to the settings file, leaving unchanged files as
    /// they are. A file that changed since it was last read here is not
    /// saved, so a change made outside the app is not lost.
    pub fn update_collection(
        &mut self,
        path: &Path,
        variables: HashMap<String, String>,
        shared: SharedSettings,
    ) -> Result<(), CollectionEditError> {
        self.save_collection(path, variables, shared, false)
    }

    /// Fails when `update_collection` would, because a file it writes
    /// changed outside the app. Asked before a save that also renames the
    /// collection.
    pub fn check_collection(
        &self,
        path: &Path,
        variables: &HashMap<String, String>,
        shared: &SharedSettings,
    ) -> Result<(), CollectionEditError> {
        self.collections
            .iter()
            .find(|collection| collection.path == path)
            .ok_or(CollectionEditError::NotFound)?
            .check_unchanged_outside(variables, shared)
    }

    /// Saves the collection's variables, scripts and authorization over the
    /// ones their files hold now, once the user chose to keep their own
    /// changes.
    pub fn overwrite_collection(
        &mut self,
        path: &Path,
        variables: HashMap<String, String>,
        shared: SharedSettings,
    ) -> Result<(), CollectionEditError> {
        self.save_collection(path, variables, shared, true)
    }

    pub(crate) fn save_collection(
        &mut self,
        path: &Path,
        variables: HashMap<String, String>,
        shared: SharedSettings,
        overwrite: bool,
    ) -> Result<(), CollectionEditError> {
        self.collection_mut(path)?
            .save_settings(variables, shared, overwrite)
    }

    /// Reads a collection's variables, scripts and authorization again,
    /// taking the changes made to their files outside the app.
    pub fn reload_collection(&mut self, path: &Path) -> Result<(), CollectionEditError> {
        self.collection_mut(path)?.reload_settings()
    }

    fn collection_mut(&mut self, path: &Path) -> Result<&mut Collection, CollectionEditError> {
        self.collections
            .iter_mut()
            .find(|collection| collection.path == path)
            .ok_or(CollectionEditError::NotFound)
    }

    /// Request names live in TOML; collection and folder names live on disk.
    pub fn rename(&mut self, path: &Path, name: &str) -> Result<PathBuf, CollectionEditError> {
        let name = validate_item_name(name)?;

        if let Some(index) = self
            .collections
            .iter()
            .position(|collection| collection.path == path)
        {
            let destination = rename_directory(path, name)?;
            if self.is_linked(path)
                && let Err(error) = self.update_links(|linked| {
                    for linked in linked.iter_mut().filter(|linked| *linked == path) {
                        *linked = destination.clone();
                    }
                })
            {
                // Put the folder back where the list of links says it is.
                order::rename_directory(&destination, path)?;
                return Err(error.into());
            }

            let collection = &mut self.collections[index];
            rebase_entries(&mut collection.entries, path, &destination);
            rebase_path(&mut collection.local_env.path, path, &destination);
            collection.path = destination.clone();

            return Ok(destination);
        }

        for collection in &mut self.collections {
            let reserved = collection.reserved_paths();
            if let Some(entry) = find_entry(&mut collection.entries, path) {
                match entry {
                    Entry::File(file) => {
                        // Read the latest content so external edits and comments survive.
                        let latest = load_file(path)?;
                        rename_file(file, latest, name)?;
                        return Ok(path.to_path_buf());
                    }
                    Entry::Directory(folder) => {
                        if is_reserved(&reserved, &path.with_file_name(name)) {
                            return Err(CollectionEditError::ReservedName);
                        }
                        let destination = rename_directory(path, name)?;
                        rebase_entries(&mut folder.entries, path, &destination);
                        folder.path = destination.clone();
                        folder.name = name.to_owned();
                        return Ok(destination);
                    }
                }
            }
        }

        Err(CollectionEditError::NotFound)
    }

    pub fn move_entry(
        &mut self,
        source: &Path,
        target: &Path,
        placement: MovePlacement,
    ) -> Result<PathBuf, CollectionEditError> {
        if source == target {
            return Err(CollectionEditError::InvalidMove);
        }
        let reserved = self.reserved_paths();
        let source_parent = source.parent().ok_or(CollectionEditError::NotFound)?;
        let source_index = self
            .entries_mut(source_parent)
            .ok_or(CollectionEditError::NotFound)?
            .iter()
            .position(|entry| entry.path() == source)
            .ok_or(CollectionEditError::NotFound)?;
        let parent = if placement == MovePlacement::Inside {
            target
        } else {
            target.parent().ok_or(CollectionEditError::NotFound)?
        };
        if parent.starts_with(source) {
            return Err(CollectionEditError::InvalidMove);
        }

        let entries = self
            .entries_mut(parent)
            .ok_or(CollectionEditError::NotFound)?;
        let mut paths: Vec<_> = entries
            .iter()
            .filter(|entry| entry.path() != source)
            .map(|entry| entry.path().to_path_buf())
            .collect();
        let index = match placement {
            MovePlacement::Inside => paths.len(),
            MovePlacement::Before | MovePlacement::After => {
                paths
                    .iter()
                    .position(|path| path == target)
                    .ok_or(CollectionEditError::NotFound)?
                    + usize::from(placement == MovePlacement::After)
            }
        };
        let destination = parent.join(source.file_name().ok_or(CollectionEditError::NotFound)?);
        if is_reserved(&reserved, &destination) {
            return Err(CollectionEditError::ReservedName);
        }
        if destination != source {
            match fs::symlink_metadata(&destination) {
                Ok(_) => return Err(CollectionEditError::AlreadyExists),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        fs::symlink_metadata(source)?;
        paths.insert(index, destination.clone());
        order::with_saved_order(parent, &paths, || {
            if destination != source {
                fs::rename(source, &destination)?;
            }
            Ok(())
        })?;

        let mut entry = self
            .entries_mut(source_parent)
            .unwrap()
            .remove(source_index);
        rebase_entries(std::slice::from_mut(&mut entry), source, &destination);
        self.entries_mut(parent).unwrap().insert(index, entry);

        Ok(destination)
    }

    /// Deletes a collection, folder or request with everything in it. A
    /// linked collection's folder is never deleted; it is unlinked instead.
    pub fn delete(&mut self, path: &Path) -> Result<(), CollectionEditError> {
        if self.is_linked(path) {
            return Err(CollectionEditError::LinkedCollection);
        }

        if let Some(index) = self
            .collections
            .iter()
            .position(|collection| collection.path == path)
        {
            fs::remove_dir_all(path)?;
            self.collections.remove(index);
        } else if !self
            .collections
            .iter_mut()
            .try_fold(false, |found, collection| {
                Ok::<_, io::Error>(found || delete_entry(&mut collection.entries, path)?)
            })?
        {
            return Err(CollectionEditError::NotFound);
        }

        self.skipped
            .retain(|skipped| !skipped.path.starts_with(path));
        Ok(())
    }
}

/// Names a request in the `latest` content of its file, which becomes the
/// known one.
fn rename_file(
    file: &mut FileEntry,
    mut latest: FileEntry,
    name: &str,
) -> Result<(), CollectionEditError> {
    latest.name = name.to_owned();
    save_file(&mut latest)?;
    take_latest(file, latest);

    Ok(())
}

/// Makes the `latest` content of a request's file the known one. A request
/// that changed outside the app is counted, so a tab opened before can tell
/// that it edits an older request, and saving it asks whose changes to keep.
fn take_latest(file: &mut FileEntry, mut latest: FileEntry) {
    latest.outside_changes = file.outside_changes + u64::from(request_changed(file, &latest));
    *file = latest;
}

/// Whether the request in a file differs from the one last read from it.
/// Comments, the name and fields the app does not know are left out: saving
/// keeps them as the file has them.
pub(super) fn request_changed(known: &FileEntry, latest: &FileEntry) -> bool {
    if latest.raw_content == known.raw_content {
        return false;
    }

    // Compared as the file held it, not as the editor handed it over to be
    // saved, in case a request reads back in another form than it was written.
    toml::from_str::<FileEntry>(&known.raw_content)
        .map_or(true, |known| known.request != latest.request)
}

fn rename_directory(path: &Path, name: &str) -> Result<PathBuf, CollectionEditError> {
    check_directory_name(name)?;

    let destination = path.with_file_name(name);
    if destination == path {
        return Ok(destination);
    }

    // Allow case-only renames on case-insensitive filesystems, but never
    // replace a different sibling, including an empty folder or symlink.
    match fs::symlink_metadata(&destination) {
        Ok(destination_metadata) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;

                let source_metadata = fs::symlink_metadata(path)?;
                if source_metadata.dev() != destination_metadata.dev()
                    || source_metadata.ino() != destination_metadata.ino()
                {
                    return Err(CollectionEditError::AlreadyExists);
                }
            }

            // Both paths resolve to the folder's real name when only their
            // case differs.
            #[cfg(not(unix))]
            {
                let _ = destination_metadata;
                if fs::canonicalize(path)? != fs::canonicalize(&destination)? {
                    return Err(CollectionEditError::AlreadyExists);
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    order::rename_directory(path, &destination)?;
    Ok(destination)
}

pub(super) fn validate_item_name(name: &str) -> Result<&str, CollectionEditError> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(CollectionEditError::InvalidName);
    }

    Ok(name)
}

/// Checks a trimmed collection or folder name before it becomes a directory.
pub(super) fn check_directory_name(name: &str) -> Result<(), CollectionEditError> {
    let name = validate_item_name(name)?;
    if name == "." || name == ".." || name.contains(['/', '\\', ':']) {
        return Err(CollectionEditError::InvalidName);
    }
    // Loading leaves hidden folders out.
    if name.starts_with('.') {
        return Err(CollectionEditError::HiddenName);
    }

    Ok(())
}

pub(super) fn find_entry<'a>(entries: &'a mut [Entry], path: &Path) -> Option<&'a mut Entry> {
    for entry in entries {
        match entry {
            entry if entry.path() == path => return Some(entry),
            Entry::Directory(folder) if path.starts_with(&folder.path) => {
                if let Some(entry) = find_entry(&mut folder.entries, path) {
                    return Some(entry);
                }
            }
            _ => {}
        }
    }

    None
}

fn delete_entry(entries: &mut Vec<Entry>, path: &Path) -> Result<bool, io::Error> {
    for index in 0..entries.len() {
        match &mut entries[index] {
            Entry::File(file) if file.path == path => fs::remove_file(path)?,
            Entry::Directory(folder) if folder.path == path => fs::remove_dir_all(path)?,
            Entry::Directory(folder) => {
                if delete_entry(&mut folder.entries, path)? {
                    return Ok(true);
                }
                continue;
            }
            _ => continue,
        }

        entries.remove(index);
        return Ok(true);
    }

    Ok(false)
}

fn rebase_entries(entries: &mut [Entry], old: &Path, new: &Path) {
    for entry in entries {
        match entry {
            Entry::File(file) => rebase_path(&mut file.path, old, new),
            Entry::Directory(folder) => {
                rebase_path(&mut folder.path, old, new);
                rebase_entries(&mut folder.entries, old, new);
            }
        }
    }
}

fn rebase_path(path: &mut PathBuf, old: &Path, new: &Path) {
    if let Ok(relative) = path.strip_prefix(old) {
        *path = crate::location::join_relative(new, relative);
    }
}

#[derive(Debug, Error)]
pub enum CollectionEditError {
    #[error("Enter a valid name without path separators or control characters.")]
    InvalidName,
    #[error("An item with that name already exists.")]
    AlreadyExists,
    #[error("That name is reserved for the collection's settings.")]
    ReservedName,
    #[error("This item is no longer in the collection.")]
    NotFound,
    #[error("This request was replaced by a different request. Your edits have not been saved.")]
    RequestReplaced,
    #[error("The file was changed outside Request Eagle. Your edits have not been saved.")]
    ChangedOnDisk,
    #[error("A folder cannot be moved into itself or its descendants.")]
    InvalidMove,
    #[error("Collection and folder names can't start with a dot.")]
    HiddenName,
    #[error("It overlaps a collection you have already.")]
    AlreadyCollection,
    #[error("It holds other files. Choose an empty folder or a collection.")]
    NotACollection,
    #[error("This collection is opened from a folder. Unlink it instead; its files stay.")]
    LinkedCollection,
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Load(#[from] CollectionLoadError),
    #[error("{0}")]
    Save(#[from] CollectionSaveError),
    #[error("{0}")]
    Environment(#[from] EnvironmentSaveError),
    #[error("{0}")]
    EnvironmentLoad(#[from] EnvironmentLoadError),
}
