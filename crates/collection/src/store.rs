use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use gpui_kit::{Context, EventEmitter, Task};
use request::Request;

use crate::location::directory_name;
use crate::{
    Collection, CollectionEditError, CollectionRegistry, Entry, FileEntry, LinkedFolder,
    MovePlacement, SavedLocation, SharedSettings,
};

/// The saved collections, which the sidebar shows and tabs open. Every change
/// to their files goes through here, and `CollectionsEvent` tells whoever
/// shows them.
pub struct Collections {
    registry: CollectionRegistry,
    /// Counts the changes, so a view can tell whether it shows the latest.
    revision: u64,
    /// Reading every collection again, in the background.
    reload: Option<Task<()>>,
    reloading: bool,
    /// Whether another reload was asked for while one was reading.
    reload_pending: bool,
}

/// A change to the saved collections, emitted after it is made.
pub enum CollectionsEvent {
    /// A collection, folder or request was created or imported.
    Created(PathBuf),
    /// A saved request's content changed.
    RequestSaved(PathBuf),
    CollectionRenamed {
        previous_path: PathBuf,
        path: PathBuf,
    },
    /// A folder was renamed or moved.
    FolderRelocated {
        previous_path: PathBuf,
        path: PathBuf,
        /// The directory of the collection that holds it now.
        collection: PathBuf,
    },
    /// A request was renamed or moved, or the collection or folder that holds
    /// it was. Follows the event of that collection or folder.
    RequestRelocated {
        previous_path: PathBuf,
        location: SavedLocation,
    },
    /// A collection, folder or request was deleted with everything in it,
    /// or a linked collection was removed from the app.
    Deleted(PathBuf),
    /// Every collection was read from disk again, such as after Git changed
    /// their files. Anything can have changed.
    Reloaded,
}

/// A collection or folder that can hold a new request.
#[derive(Clone)]
pub struct SaveDestination {
    pub path: PathBuf,
    /// The directory of the collection it is in, or is.
    pub collection: PathBuf,
}

impl SaveDestination {
    pub fn name(&self) -> String {
        directory_name(&self.path)
    }

    pub fn is_collection(&self) -> bool {
        self.path == self.collection
    }
}

impl EventEmitter<CollectionsEvent> for Collections {}

impl Collections {
    pub fn new(registry: CollectionRegistry) -> Self {
        Self {
            registry,
            revision: 0,
            reload: None,
            reloading: false,
            reload_pending: false,
        }
    }

    pub fn registry(&self) -> &CollectionRegistry {
        &self.registry
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn collection(&self, path: &Path) -> Option<&Collection> {
        self.registry
            .collections()
            .iter()
            .find(|collection| collection.path == path)
    }

    /// The collection that is or holds `path`.
    pub fn containing(&self, path: &Path) -> Option<&Collection> {
        self.registry
            .collections()
            .iter()
            .find(|collection| path.starts_with(&collection.path))
    }

    /// The saved request at `path`, and where it is stored.
    pub fn request(&self, path: &Path) -> Option<(SavedLocation, &FileEntry)> {
        let file = self.registry.file(path)?;

        Some((self.location(file)?, file))
    }

    /// The saved requests in the collection or folder at `path`, in the order
    /// the sidebar shows them.
    pub fn requests_in(&self, path: &Path) -> Option<Vec<(SavedLocation, &FileEntry)>> {
        let collection = self.containing(path)?;
        let entries = if collection.path == path {
            &collection.entries
        } else {
            let Some(Entry::Directory(folder)) = self.registry.entry(path) else {
                return None;
            };
            &folder.entries
        };

        let mut files = Vec::new();
        add_files(entries, &mut files);

        Some(
            files
                .into_iter()
                .map(|file| (located(file, collection), file))
                .collect(),
        )
    }

    /// Where a saved request is stored.
    pub fn location(&self, file: &FileEntry) -> Option<SavedLocation> {
        Some(located(file, self.containing(&file.path)?))
    }

    /// Every collection and folder, in the order the sidebar shows them.
    pub fn save_destinations(&self) -> Vec<SaveDestination> {
        let mut destinations = Vec::new();
        for collection in self.registry.collections() {
            destinations.push(SaveDestination {
                path: collection.path.clone(),
                collection: collection.path.clone(),
            });
            add_folders(&collection.entries, &collection.path, &mut destinations);
        }

        destinations
    }

    pub fn create_collection(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, CollectionEditError> {
        let result = self.registry.create_collection();
        self.created(result, cx)
    }

    /// Create a collection with exactly this name and save a request in it,
    /// such as when a request is saved into a collection named while saving.
    /// When the request cannot be saved, the collection is removed again.
    pub fn create_collection_with_request(
        &mut self,
        collection_name: &str,
        request_name: &str,
        request: &Request,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, CollectionEditError> {
        let collection = self.registry.create_named_collection(collection_name)?;
        // Files picked before the collection was known are stored relative to it.
        let request = request.relative_to(&collection);
        let result = self
            .registry
            .create_request_with(&collection, request_name, request)
            .inspect_err(|_| {
                let _ = self.registry.delete(&collection);
            });
        // One event for both, so the sidebar selects the saved request.
        self.created(result, cx)
    }

    pub fn free_collection_name(&self) -> String {
        self.registry.free_collection_name()
    }

    pub fn collection_name_taken(&self, name: &str) -> bool {
        self.registry.collection_name_taken(name)
    }

    pub fn create_folder(
        &mut self,
        parent: &Path,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, CollectionEditError> {
        let result = self.registry.create_folder(parent);
        self.created(result, cx)
    }

    /// Save a new empty HTTP request in a collection or folder.
    pub fn create_request(
        &mut self,
        parent: &Path,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, CollectionEditError> {
        let result = self.registry.create_request(parent);
        self.created(result, cx)
    }

    pub fn create_request_with(
        &mut self,
        parent: &Path,
        name: &str,
        request: Request,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, CollectionEditError> {
        let result = self.registry.create_request_with(parent, name, request);
        self.created(result, cx)
    }

    /// Save a copy of a request in the same folder, named with a `_copy` suffix.
    pub fn duplicate_request(
        &mut self,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, CollectionEditError> {
        let result = self.registry.duplicate_request(path);
        self.created(result, cx)
    }

    /// Add collections written elsewhere, such as by an import.
    pub fn add_collections(&mut self, collections: Vec<Collection>, cx: &mut Context<Self>) {
        let paths: Vec<_> = collections
            .iter()
            .map(|collection| collection.path.clone())
            .collect();
        for collection in collections {
            self.registry.add_collection(collection);
        }

        self.changed(cx);
        for path in paths {
            cx.emit(CollectionsEvent::Created(path));
        }
    }

    /// Show a folder from outside the collections directory as a collection.
    pub fn link(
        &mut self,
        folder: LinkedFolder,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, CollectionEditError> {
        let result = self.registry.link(folder);
        self.created(result, cx)
    }

    /// Stop showing a linked collection, leaving its folder as it is.
    pub fn unlink(
        &mut self,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> Result<(), CollectionEditError> {
        let result = self.registry.unlink(path);
        self.deleted(path, result, cx)
    }

    /// Read every collection from disk again, such as after Git changed
    /// their files. Reading takes a while, so it runs in the background.
    /// Reloads asked for while one is reading are done together after it.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.reloading {
            self.reload_pending = true;
            return;
        }
        let Some(loaded_from) = self.registry.loaded_from() else {
            return;
        };
        let revision = self.revision;
        self.reloading = true;

        self.reload = Some(cx.spawn(async move |this, cx| {
            let reloaded = cx
                .background_executor()
                .spawn(async move { loaded_from.load() })
                .await;

            let _ = this.update(cx, |this, cx| {
                this.reloading = false;
                // What was read can miss a change made meanwhile, and another
                // reload was asked for after it started. One more serves both.
                let pending = std::mem::take(&mut this.reload_pending);
                if this.revision != revision || pending {
                    this.reload(cx);
                    return;
                }

                this.registry.take_reloaded(reloaded);
                this.emit(CollectionsEvent::Reloaded, cx);
            });
        }));
    }

    /// Whether a linked folder that was gone is back, so that reloading
    /// shows it again.
    pub fn linked_folder_returned(&self) -> bool {
        self.registry.linked_folder_returned()
    }

    /// Save a request's changes, unless its file now holds another request,
    /// or the request in it changed outside the app. `outside_changes` is
    /// the file's count when the edited request was opened from it: a
    /// rename since can have read a changed request from the file.
    pub fn update_request(
        &mut self,
        path: &Path,
        expected_id: &str,
        outside_changes: u64,
        request: Request,
        cx: &mut Context<Self>,
    ) -> Result<(), CollectionEditError> {
        // A file that holds another request by now is reported as replaced.
        if self
            .registry
            .file(path)
            .is_some_and(|file| file.id == expected_id && file.outside_changes() != outside_changes)
        {
            return Err(CollectionEditError::ChangedOnDisk);
        }

        self.registry.update_request(path, expected_id, request)?;
        self.emit(CollectionsEvent::RequestSaved(path.to_path_buf()), cx);

        Ok(())
    }

    /// Save a request's changes over the ones made to its file outside the
    /// app.
    pub fn overwrite_request(
        &mut self,
        path: &Path,
        expected_id: &str,
        request: Request,
        cx: &mut Context<Self>,
    ) -> Result<(), CollectionEditError> {
        self.registry
            .overwrite_request(path, expected_id, request)?;
        self.emit(CollectionsEvent::RequestSaved(path.to_path_buf()), cx);

        Ok(())
    }

    /// Take the changes made to a request's file outside the app.
    pub fn reload_request(
        &mut self,
        path: &Path,
        expected_id: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), CollectionEditError> {
        self.registry.reload_request(path, expected_id)?;
        // The file can hold another name too.
        self.relocated(path, path, cx);
        cx.emit(CollectionsEvent::RequestSaved(path.to_path_buf()));

        Ok(())
    }

    /// Save a collection page's edits, renaming the collection's directory
    /// when its name changed. Returns the collection's path after the save.
    /// Unless `overwrite` is set, settings changed outside the app stay.
    /// `outside_changes` is the collection's count when the edited settings
    /// were opened from it: they can be older than the ones read since, as
    /// after a pull.
    #[allow(clippy::too_many_arguments)]
    pub fn save_collection(
        &mut self,
        path: &Path,
        name: &str,
        variables: HashMap<String, String>,
        shared: SharedSettings,
        outside_changes: u64,
        overwrite: bool,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, CollectionEditError> {
        // Asked before the rename, so declining the save leaves the name too.
        if !overwrite {
            if self
                .collection(path)
                .is_some_and(|collection| collection.outside_changes() != outside_changes)
            {
                return Err(CollectionEditError::ChangedOnDisk);
            }

            self.registry.check_collection(path, &variables, &shared)?;
        }

        // Rename first: an invalid or taken name then fails before any file
        // changes. The rename event keeps the tab in step if a later write fails.
        let path = if path.file_name().is_some_and(|current| current == name) {
            path.to_path_buf()
        } else {
            self.rename(path, name, cx)?
        };
        self.registry
            .save_collection(&path, variables, shared, overwrite)?;
        self.changed(cx);

        Ok(path)
    }

    /// Take the changes made to a collection's variables, scripts and
    /// authorization outside the app.
    pub fn reload_collection(
        &mut self,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> Result<(), CollectionEditError> {
        self.registry.reload_collection(path)?;
        self.changed(cx);

        Ok(())
    }

    /// Rename a collection, folder or request. Returns its path after the
    /// rename: collection and folder names are directory names, while a
    /// request's name is saved in its file.
    pub fn rename(
        &mut self,
        path: &Path,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, CollectionEditError> {
        let destination = self.registry.rename(path, name)?;
        self.relocated(path, &destination, cx);

        Ok(destination)
    }

    /// Rename a saved request, unless its file now holds another request.
    pub fn rename_request(
        &mut self,
        path: &Path,
        expected_id: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), CollectionEditError> {
        self.registry.rename_request(path, expected_id, name)?;
        self.relocated(path, path, cx);

        Ok(())
    }

    pub fn move_entry(
        &mut self,
        source: &Path,
        target: &Path,
        placement: MovePlacement,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, CollectionEditError> {
        let destination = self.registry.move_entry(source, target, placement)?;
        self.relocated(source, &destination, cx);

        Ok(destination)
    }

    pub fn delete(
        &mut self,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> Result<(), CollectionEditError> {
        let result = self.registry.delete(path);
        self.deleted(path, result, cx)
    }

    fn emit(&mut self, event: CollectionsEvent, cx: &mut Context<Self>) {
        self.changed(cx);
        cx.emit(event);
    }

    fn created(
        &mut self,
        result: Result<PathBuf, CollectionEditError>,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, CollectionEditError> {
        let path = result?;
        self.emit(CollectionsEvent::Created(path.clone()), cx);
        Ok(path)
    }

    fn deleted(
        &mut self,
        path: &Path,
        result: Result<(), CollectionEditError>,
        cx: &mut Context<Self>,
    ) -> Result<(), CollectionEditError> {
        result?;
        self.emit(CollectionsEvent::Deleted(path.to_path_buf()), cx);
        Ok(())
    }

    /// Report a collection, folder or request that moved from `previous` to
    /// `path`, or was renamed in place, followed by each request it holds.
    fn relocated(&mut self, previous: &Path, path: &Path, cx: &mut Context<Self>) {
        self.changed(cx);
        let Some(collection) = self.containing(path) else {
            return;
        };

        if collection.path == path {
            cx.emit(CollectionsEvent::CollectionRenamed {
                previous_path: previous.to_path_buf(),
                path: path.to_path_buf(),
            });
        } else if let Some(Entry::Directory(_)) = self.registry.entry(path) {
            cx.emit(CollectionsEvent::FolderRelocated {
                previous_path: previous.to_path_buf(),
                path: path.to_path_buf(),
                collection: collection.path.clone(),
            });
        }

        let requests = match self.request(path) {
            Some(request) => vec![request],
            None => self.requests_in(path).unwrap_or_default(),
        };
        for (location, _) in requests {
            let relative = location.path.strip_prefix(path).unwrap_or(Path::new(""));
            cx.emit(CollectionsEvent::RequestRelocated {
                previous_path: crate::location::join_relative(previous, relative),
                location,
            });
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.revision += 1;
        cx.notify();
    }
}

fn located(file: &FileEntry, collection: &Collection) -> SavedLocation {
    SavedLocation {
        path: file.path.clone(),
        id: file.id.clone(),
        name: file.name.clone(),
        collection: collection.path.clone(),
    }
}

fn add_files<'a>(entries: &'a [Entry], files: &mut Vec<&'a FileEntry>) {
    for entry in entries {
        match entry {
            Entry::File(file) => files.push(file),
            Entry::Directory(folder) => add_files(&folder.entries, files),
        }
    }
}

fn add_folders(entries: &[Entry], collection: &Path, destinations: &mut Vec<SaveDestination>) {
    for entry in entries {
        if let Entry::Directory(folder) = entry {
            destinations.push(SaveDestination {
                path: folder.path.clone(),
                collection: collection.to_path_buf(),
            });
            add_folders(&folder.entries, collection, destinations);
        }
    }
}
