use anyhow::{Context as _, Result, bail};
use collection::{Collection, CollectionRegistry, Entry, FileEntry};
use request::Request;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    slice,
};

use crate::{
    Storage,
    commands::{GrpcRequestInput, RequestInput, SavedRequest},
};

/// The collections in `storage.collections` and the folders linked as
/// collections, after moving the flows that 0.1.22 saved in them, which they
/// cannot load, to the flows directory, like the app.
pub fn read(storage: &Storage) -> CollectionRegistry {
    let registry = CollectionRegistry::open(&storage.collections, &storage.links);
    // Only 0.1.22 saved flows in collections, and only in the collections
    // directory; linked folders are left as they are.
    let moved = flow::move_flows_out_of_collections(
        registry
            .skipped()
            .iter()
            .map(|skipped| skipped.path.as_path())
            .filter(|path| path.starts_with(&storage.collections)),
        &storage.flows,
    );

    if moved.is_empty() {
        registry
    } else {
        CollectionRegistry::open(&storage.collections, &storage.links)
    }
}

pub fn load(storage: &Storage) -> Result<CollectionRegistry> {
    let registry = read(storage);
    // The app leaves unreadable files out and only counts them, so the CLI
    // is where agents learn which files to fix and why. Commands must not act
    // on an incomplete view of the collections.
    check_skipped(
        "files",
        registry
            .skipped()
            .iter()
            .map(|skipped| (skipped.path.as_path(), skipped.error.as_str())),
    )?;
    for collection in registry.collections() {
        validate_paths(&collection.path, &collection.entries)?;
    }
    Ok(registry)
}

pub(crate) fn check_skipped<'a>(
    kind: &str,
    skipped: impl IntoIterator<Item = (&'a Path, &'a str)>,
) -> Result<()> {
    let files: Vec<_> = skipped
        .into_iter()
        .map(|(path, error)| format!("{}\n{error}", path.display()))
        .collect();
    if !files.is_empty() {
        bail!(
            "Could not load these {kind}. Fix or remove them first.\n\n{}",
            files.join("\n\n")
        );
    }

    Ok(())
}

pub(crate) fn lock_for_edit(root: &Path) -> Result<fs::File> {
    // Serialize CLI edits before loading the collections or flows in `root`,
    // so parallel invocations cannot save stale ordering or act on a
    // moved/deleted snapshot.
    fs::create_dir_all(root)?;
    let lock = fs::OpenOptions::new()
        // Windows only locks files opened for writing; appending is not enough.
        .create(true)
        .write(true)
        .truncate(false)
        .open(root.join(".cli.lock"))?;
    lock.try_lock()
        .context("Saved data is being changed by another CLI command; retry")?;
    Ok(lock)
}

pub fn list(storage: &Storage) -> Result<Value> {
    let registry = load(storage)?;
    Ok(json!(
        registry
            .collections()
            .iter()
            .map(|collection| {
                json!({
                    "path": collection.path,
                    "name": collection.path.file_name().unwrap_or_default().to_string_lossy(),
                    "linked": registry.is_linked(&collection.path),
                })
            })
            .collect::<Vec<_>>()
    ))
}

pub fn get(storage: &Storage, path: &Path) -> Result<Value> {
    let registry = load(storage)?;
    let collection = find_collection(&registry, path)?;
    let scripts = collection.scripts();

    Ok(json!({
        "path": path,
        "variables": collection.local_env().entries,
        "scripts": {"pre_request": scripts.pre_request, "post_response": scripts.post_response},
        "auth": collection.auth(),
        "entries": entries(&collection.entries),
    }))
}

pub fn list_requests(storage: &Storage, collection: Option<&Path>, query: &str) -> Result<Value> {
    let registry = load(storage)?;
    let collections = match collection {
        Some(path) => slice::from_ref(find_collection(&registry, path)?),
        None => registry.collections(),
    };

    let query = query.to_lowercase();
    let mut output = Vec::new();
    for entry in collections {
        collect_requests(&entry.entries, &entry.path, &query, &mut output);
    }

    Ok(json!(output))
}

fn find_collection<'a>(registry: &'a CollectionRegistry, path: &Path) -> Result<&'a Collection> {
    registry
        .collections()
        .iter()
        .find(|entry| entry.path.as_path() == path)
        .context("Unknown collection path")
}

pub fn get_request(storage: &Storage, path: &Path) -> Result<Value> {
    let registry = load(storage)?;
    Ok(request_json(
        registry.file(path).context("Unknown saved request path")?,
    ))
}

pub fn unlink(storage: &Storage, path: &Path) -> Result<Value> {
    let _lock = lock_for_edit(&storage.collections)?;
    // A linked folder that is gone cannot load, and unlinking it is how it
    // stops being reported.
    CollectionRegistry::open(&storage.collections, &storage.links).unlink(path)?;
    Ok(json!({"path": path}))
}

pub fn edit_path<E>(
    storage: &Storage,
    operation: impl FnOnce(&mut CollectionRegistry) -> std::result::Result<PathBuf, E>,
) -> Result<Value>
where
    anyhow::Error: From<E>,
{
    edit(storage, |registry| {
        Ok(json!({"path": operation(registry)?}))
    })
}

pub fn create_request(
    storage: &Storage,
    parent: &Path,
    name: &str,
    request: SavedRequest,
) -> Result<Value> {
    edit(storage, |registry| {
        let path = registry.create_request_with(parent, name, request.into())?;
        Ok(request_json(
            registry
                .file(&path)
                .context("Created request was not found")?,
        ))
    })
}

pub fn update_request(
    storage: &Storage,
    path: &Path,
    expected_id: &str,
    request: SavedRequest,
) -> Result<Value> {
    edit(storage, |registry| {
        if let Some(Request::WebSocket(_)) = registry.file(path).map(|file| &file.request) {
            bail!("requests.update edits HTTP and gRPC requests, and this is a WebSocket request");
        }
        registry.update_request(path, expected_id, request.into())?;
        Ok(request_json(
            registry
                .file(path)
                .context("Updated request was not found")?,
        ))
    })
}

pub fn delete(storage: &Storage, path: &Path, confirm: bool) -> Result<Value> {
    edit_path(storage, |registry| {
        if !confirm {
            bail!("Set confirm=true to permanently delete this saved entry");
        }
        registry.delete(path)?;
        Ok::<_, anyhow::Error>(path.to_path_buf())
    })
}

fn edit<T>(
    storage: &Storage,
    operation: impl FnOnce(&mut CollectionRegistry) -> Result<T>,
) -> Result<T> {
    let _lock = lock_for_edit(&storage.collections)?;
    operation(&mut load(storage)?)
}

fn file_meta(file: &FileEntry) -> Value {
    json!({"path": file.path, "id": file.id, "name": file.name})
}

fn request_json(file: &FileEntry) -> Value {
    let mut value = file_meta(file);
    let (key, body) = match &file.request {
        Request::Http(request) => ("request", json!(RequestInput::from(request))),
        Request::Grpc(request) => ("request", json!(GrpcRequestInput::from(request))),
        Request::WebSocket(request) => ("websocket", json!(request)),
    };
    value[key] = body;
    value
}

fn entries(items: &[Entry]) -> Vec<Value> {
    items
        .iter()
        .map(|entry| match entry {
            Entry::File(file) => {
                let mut value = request_json(file);
                value["kind"] = json!("request");
                value
            }
            Entry::Directory(folder) => json!({
                "kind": "folder",
                "path": folder.path,
                "name": folder.name,
                "entries": entries(&folder.entries),
            }),
        })
        .collect()
}

fn collect_requests(items: &[Entry], collection: &Path, query: &str, output: &mut Vec<Value>) {
    for entry in items {
        match entry {
            Entry::Directory(folder) => {
                collect_requests(&folder.entries, collection, query, output);
            }
            Entry::File(file) => {
                let mut value = file_meta(file);
                value["url"] = json!(file.request.url());
                value["collection"] = json!(collection);
                match &file.request {
                    Request::Http(request) => value["method"] = json!(request.method),
                    Request::Grpc(request) => {
                        value["protocol"] = json!("grpc");
                        value["method"] = json!(request.method);
                    }
                    Request::WebSocket(_) => value["protocol"] = json!("websocket"),
                }
                if query.is_empty() || value.to_string().to_lowercase().contains(query) {
                    output.push(value);
                }
            }
        }
    }
}

fn validate_paths(path: &Path, entries: &[Entry]) -> Result<()> {
    path.to_str()
        .context("Collection paths must be valid UTF-8")?;
    for entry in entries {
        let children = match entry {
            Entry::Directory(folder) => folder.entries.as_slice(),
            Entry::File(_) => &[],
        };
        validate_paths(entry.path(), children)?;
    }
    Ok(())
}
