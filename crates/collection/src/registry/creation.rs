use std::{
    collections::HashSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use super::mutations::{check_directory_name, find_entry, validate_item_name};
use crate::collection::{is_reserved, render};
use crate::location::directory_name;
use crate::{Collection, CollectionEditError, CollectionRegistry, DirEntry, Entry, FileEntry};
use request::{HttpRequest, Request};

impl CollectionRegistry {
    pub fn create_collection(&mut self) -> Result<PathBuf, CollectionEditError> {
        let directory = self.collections_directory()?;
        let path = create_unique(&directory, "New Collection", "", 1, &[], |path| {
            fs::create_dir(path)
        })?
        .0;
        self.collections.push(Collection::empty(&path));

        Ok(path)
    }

    /// Creates a collection with exactly this name. Fails when another
    /// collection already uses the name.
    pub fn create_named_collection(&mut self, name: &str) -> Result<PathBuf, CollectionEditError> {
        let name = name.trim();
        check_directory_name(name)?;
        if self.collection_name_taken(name) {
            return Err(CollectionEditError::AlreadyExists);
        }

        let path = self.collections_directory()?.join(name);
        match fs::create_dir(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(CollectionEditError::AlreadyExists);
            }
            Err(error) => return Err(error.into()),
        }
        self.collections.push(Collection::empty(&path));

        Ok(path)
    }

    /// Whether a collection already has this name. Names that differ only
    /// in case count as the same, as they do on some file systems.
    pub fn collection_name_taken(&self, name: &str) -> bool {
        let name = name.trim().to_lowercase();
        self.collections.iter().any(|collection| {
            collection
                .path
                .file_name()
                .is_some_and(|existing| existing.to_string_lossy().to_lowercase() == name)
        })
    }

    /// The first of "New Collection", "New Collection 2" and so on that no
    /// collection uses and nothing in the collections directory occupies.
    pub fn free_collection_name(&self) -> String {
        let mut taken: HashSet<String> = self
            .collections
            .iter()
            .filter_map(|collection| collection.path.file_name())
            .map(|name| name.to_string_lossy().to_lowercase())
            .collect();
        if let Some(entries) = self
            .directory
            .as_ref()
            .and_then(|directory| fs::read_dir(directory).ok())
        {
            taken.extend(
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().to_lowercase()),
            );
        }

        (1..)
            .map(|number| numbered_name("New Collection", number))
            .find(|name| !taken.contains(&name.to_lowercase()))
            .expect("a free collection name")
    }

    fn collections_directory(&self) -> Result<PathBuf, CollectionEditError> {
        let directory = self
            .directory
            .clone()
            .ok_or_else(|| io::Error::other("No collections directory is configured."))?;
        fs::create_dir_all(&directory)?;

        Ok(directory)
    }

    pub fn create_folder(&mut self, parent: &Path) -> Result<PathBuf, CollectionEditError> {
        let entries = self
            .entries_mut(parent)
            .ok_or(CollectionEditError::NotFound)?;
        let path = create_unique(parent, "New Folder", "", 1, &[], |path| {
            fs::create_dir(path)
        })?
        .0;
        persist_created_order(parent, entries, &path, true)?;
        entries.push(Entry::Directory(DirEntry {
            name: directory_name(&path),
            path: path.clone(),
            entries: Vec::new(),
        }));

        Ok(path)
    }

    pub fn create_request(&mut self, parent: &Path) -> Result<PathBuf, CollectionEditError> {
        self.create_request_with(
            parent,
            "New Request",
            Request::Http(HttpRequest {
                path: "/".to_owned(),
                ..HttpRequest::default()
            }),
        )
    }

    pub fn create_request_with(
        &mut self,
        parent: &Path,
        name: &str,
        request: Request,
    ) -> Result<PathBuf, CollectionEditError> {
        let base_name = validate_item_name(name)?;
        let reserved = self.reserved_paths();
        let entries = self
            .entries_mut(parent)
            .ok_or(CollectionEditError::NotFound)?;

        let (path, number, mut file) = create_unique(
            parent,
            &base_name.replace(['/', '\\', ':'], "-"),
            ".toml",
            1,
            &reserved,
            |path| fs::File::create_new(path),
        )?;

        let mut entry = FileEntry::new(path.clone(), numbered_name(base_name, number), request);
        let written = (|| -> Result<(), CollectionEditError> {
            entry.raw_content = render(&entry)?.to_string();
            file.write_all(entry.raw_content.as_bytes())?;
            Ok(())
        })();
        drop(file);
        if let Err(error) = written {
            let _ = fs::remove_file(&path);
            return Err(error);
        }

        persist_created_order(parent, entries, &path, false)?;
        entries.push(Entry::File(entry));

        Ok(path)
    }

    /// Write a copy of a saved request in the same folder. The copy's name
    /// and file end in `_copy`, and it gets a new id.
    pub fn duplicate_request(&mut self, path: &Path) -> Result<PathBuf, CollectionEditError> {
        let (parent, name, request) = {
            let file = self.file(path).ok_or(CollectionEditError::NotFound)?;
            let parent = path
                .parent()
                .ok_or(CollectionEditError::NotFound)?
                .to_path_buf();
            (parent, format!("{}_copy", file.name), file.request.clone())
        };

        self.create_request_with(&parent, &name, request)
    }

    /// Every collection's own files, which entries cannot replace.
    pub(super) fn reserved_paths(&self) -> Vec<PathBuf> {
        self.collections
            .iter()
            .flat_map(Collection::reserved_paths)
            .collect()
    }

    pub(super) fn entries_mut(&mut self, parent: &Path) -> Option<&mut Vec<Entry>> {
        for collection in &mut self.collections {
            if collection.path == parent {
                return Some(&mut collection.entries);
            }

            if let Some(Entry::Directory(folder)) = find_entry(&mut collection.entries, parent) {
                return Some(&mut folder.entries);
            }
        }

        None
    }
}

pub(super) fn numbered_name(base: &str, number: usize) -> String {
    if number == 1 {
        base.to_owned()
    } else {
        format!("{base} {number}")
    }
}

/// Runs `create` for the first of `stem`, `stem 2`, ... from `first_number`
/// that is neither reserved nor already taken, and returns the created path,
/// its number, and `create`'s result.
pub(super) fn create_unique<T>(
    parent: &Path,
    stem: &str,
    extension: &str,
    first_number: usize,
    reserved: &[PathBuf],
    mut create: impl FnMut(&Path) -> io::Result<T>,
) -> io::Result<(PathBuf, usize, T)> {
    for number in first_number.. {
        let path = parent.join(format!("{}{extension}", numbered_name(stem, number)));
        if is_reserved(reserved, &path) {
            continue;
        }

        match create(&path) {
            Ok(value) => return Ok((path, number, value)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }

    unreachable!()
}

fn persist_created_order(
    parent: &Path,
    entries: &[Entry],
    path: &Path,
    directory: bool,
) -> io::Result<()> {
    let paths: Vec<_> = entries
        .iter()
        .map(|entry| entry.path().to_path_buf())
        .chain(std::iter::once(path.to_path_buf()))
        .collect();
    if let Err(error) = crate::order::save(parent, &paths) {
        let _ = if directory {
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        };
        return Err(error);
    }

    Ok(())
}
