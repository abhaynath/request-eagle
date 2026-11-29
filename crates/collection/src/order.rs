use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

use crate::{
    Entry,
    collection::{read_optional, replace_file_atomically},
};

pub(crate) const FILE_NAME: &str = ".request-eagle-order.json";

pub(crate) fn apply(parent: &Path, entries: &mut [Entry]) -> io::Result<()> {
    let Some(bytes) = read_optional(&parent.join(FILE_NAME))? else {
        return Ok(());
    };
    let names: Vec<String> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let positions: HashMap<_, _> = names
        .iter()
        .enumerate()
        .map(|(index, name)| (name.as_str(), index))
        .collect();
    // Unknown files retain the loader's alphabetical order after saved entries.
    entries.sort_by_key(|entry| {
        positions
            .get(entry.path().file_name().unwrap().to_string_lossy().as_ref())
            .copied()
            .unwrap_or(usize::MAX)
    });
    Ok(())
}

pub(crate) fn save(parent: &Path, paths: &[PathBuf]) -> io::Result<()> {
    let path = parent.join(FILE_NAME);
    if read_valid_bytes(&path).is_none() {
        return Ok(());
    }

    write_names(&path, paths)
}

pub(crate) fn with_saved_order<T>(
    parent: &Path,
    paths: &[PathBuf],
    operation: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let path = parent.join(FILE_NAME);
    // An unreadable order is not saved over, so there is nothing to restore.
    let Some(previous) = read_valid_bytes(&path) else {
        return operation();
    };

    write_names(&path, paths)?;
    operation().map_err(|error| {
        let restored = match previous {
            Some(content) => replace_file_atomically(&path, &content),
            None => match fs::remove_file(&path) {
                Err(remove_error) if remove_error.kind() != io::ErrorKind::NotFound => {
                    Err(remove_error)
                }
                _ => Ok(()),
            },
        };
        match restored {
            Ok(()) => error,
            Err(restore_error) => io::Error::other(format!(
                "{error}; could not restore item order: {restore_error}"
            )),
        }
    })
}

pub(crate) fn rename_directory(old: &Path, new: &Path) -> io::Result<()> {
    let parent = old
        .parent()
        .ok_or_else(|| io::Error::other("Cannot rename the filesystem root."))?;
    // Without a readable order, there are no names to update.
    let Some(names) = read_optional(&parent.join(FILE_NAME))
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Vec<String>>(&bytes).ok())
    else {
        return fs::rename(old, new);
    };
    let paths: Vec<_> = names
        .iter()
        .map(|name| {
            if Some(std::ffi::OsStr::new(name)) == old.file_name() {
                new.to_path_buf()
            } else {
                parent.join(name)
            }
        })
        .collect();
    with_saved_order(parent, &paths, || fs::rename(old, new))
}

/// Returns `Some(previous_bytes)` when the order file is missing (`None`) or
/// valid JSON (`Some(bytes)`), and `None` when it is unreadable or invalid so
/// it is never saved over and can still be repaired.
fn read_valid_bytes(path: &Path) -> Option<Option<Vec<u8>>> {
    match read_optional(path) {
        Ok(Some(bytes)) if serde_json::from_slice::<Vec<String>>(&bytes).is_ok() => {
            Some(Some(bytes))
        }
        Ok(None) => Some(None),
        Ok(Some(_)) | Err(_) => None,
    }
}

fn write_names(path: &Path, paths: &[PathBuf]) -> io::Result<()> {
    let names: Vec<_> = paths
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy())
        .collect();
    let bytes = serde_json::to_vec_pretty(&names).map_err(io::Error::other)?;
    replace_file_atomically(path, &bytes)
}
