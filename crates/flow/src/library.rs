use std::{
    collections::HashMap,
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::Flow;

const EXTENSION: &str = "toml";

/// A flow and the file it is saved in.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct SavedFlow {
    #[serde(skip)]
    pub path: PathBuf,
    /// How many times the flow was taken from its file after it changed
    /// outside the app. A tab keeps the count it opened with, and a later
    /// count tells it that it edits an older flow than this one.
    #[serde(skip)]
    pub outside_changes: u64,

    pub id: String,
    pub name: String,
    pub schema_version: u8,

    pub flow: Flow,
}

/// A file in the flows directory that could not be read.
#[derive(Clone, Debug)]
pub struct SkippedFlow {
    pub path: PathBuf,
    pub error: String,
}

/// The saved flows, apart from the collections whose requests they send.
/// Each one is a TOML file in a single directory, named after the flow when
/// it was created. Renaming a flow keeps its file.
pub struct FlowLibrary {
    directory: PathBuf,
    /// In case-insensitive order of their names.
    flows: Vec<SavedFlow>,
    skipped: Vec<SkippedFlow>,
}

impl FlowLibrary {
    /// Reads every flow in `directory`. A missing directory has none; files
    /// that cannot be read are left out and listed in `skipped`.
    pub fn load(directory: impl Into<PathBuf>) -> Self {
        let directory = directory.into();
        let mut flows = Vec::new();
        let mut skipped = Vec::new();
        let mut skip = |path, error: String| skipped.push(SkippedFlow { path, error });

        match fs::read_dir(&directory) {
            Ok(entries) => {
                for entry in entries {
                    let path = match entry {
                        Ok(entry) => entry.path(),
                        Err(error) => {
                            skip(directory.clone(), error.to_string());
                            continue;
                        }
                    };

                    if !is_toml(&path) || !path.is_file() {
                        continue;
                    }

                    match read(&path) {
                        Ok(flow) => flows.push(flow),
                        Err(error) => skip(path, error.to_string()),
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => skip(directory.clone(), error.to_string()),
        }

        let mut library = Self {
            directory,
            flows,
            skipped,
        };
        library.sort();
        library
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn flows(&self) -> &[SavedFlow] {
        &self.flows
    }

    /// What loading left out.
    pub fn skipped(&self) -> &[SkippedFlow] {
        &self.skipped
    }

    pub fn get(&self, path: &Path) -> Option<&SavedFlow> {
        self.flows.iter().find(|saved| saved.path == path)
    }

    /// Saves a new flow named `name`, or `name 2`, `name 3` and so on when a
    /// flow's file already has that name. Returns its path.
    pub fn create(&mut self, name: &str, flow: Flow) -> Result<PathBuf, FlowLibraryError> {
        let base = trim_name(name)?;
        fs::create_dir_all(&self.directory)?;

        let file_base = base.replace(['/', '\\', ':'], "-");
        let file_base = match file_base.trim_start_matches('.') {
            "" => "Flow",
            file_base => file_base,
        };

        let (number, path, mut file) = claim_free_name(&self.directory, file_base, |path| {
            fs::File::create_new(path)
        })?;
        let saved = SavedFlow {
            path: path.clone(),
            outside_changes: 0,
            id: Uuid::new_v4().to_string(),
            name: numbered(base, number),
            schema_version: 1,
            flow,
        };
        let written = toml::to_string_pretty(&saved)
            .map_err(FlowLibraryError::from)
            .and_then(|content| Ok(file.write_all(content.as_bytes())?));
        if let Err(error) = written {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(error);
        }

        self.flows.push(saved);
        self.sort();
        Ok(path)
    }

    /// Saves a copy of a flow next to it.
    pub fn duplicate(&mut self, path: &Path) -> Result<PathBuf, FlowLibraryError> {
        let saved = self.get(path).ok_or(FlowLibraryError::NotFound)?;
        let (name, flow) = (format!("{} Copy", saved.name), saved.flow.clone());
        self.create(&name, flow)
    }

    /// Saves a flow's blocks and connections, unless its file now holds a
    /// different flow. A flow that changed in its file since it was last
    /// read here is not saved, so a change made outside the app is not lost.
    pub fn update(
        &mut self,
        path: &Path,
        expected_id: &str,
        flow: Flow,
    ) -> Result<(), FlowLibraryError> {
        self.save(path, expected_id, flow, false)
    }

    /// Saves a flow over the one its file holds now, once the user chose to
    /// keep their own changes.
    pub fn overwrite(
        &mut self,
        path: &Path,
        expected_id: &str,
        flow: Flow,
    ) -> Result<(), FlowLibraryError> {
        self.save(path, expected_id, flow, true)
    }

    /// Takes the flows that [`load`](Self::load) read again from the same
    /// directory, with those added, changed and removed outside the app, as
    /// by an agent. A flow that is still in its file counts the changes made
    /// to it there.
    pub fn take_reloaded(&mut self, mut latest: FlowLibrary) {
        let known: HashMap<&Path, &SavedFlow> = self
            .flows
            .iter()
            .map(|saved| (saved.path.as_path(), saved))
            .collect();
        for flow in &mut latest.flows {
            if let Some(known) = known
                .get(flow.path.as_path())
                .filter(|known| known.id == flow.id)
            {
                flow.outside_changes = known.outside_changes + u64::from(flow_changed(known, flow));
            }
        }

        *self = latest;
    }

    /// Reads a flow's file again, taking the changes made to it outside the
    /// app.
    pub fn reload(&mut self, path: &Path, expected_id: &str) -> Result<(), FlowLibraryError> {
        let (saved, latest) = self.latest(path, expected_id)?;
        take_latest(saved, latest);
        self.sort();

        Ok(())
    }

    /// Renames a flow, unless its file now holds a different flow.
    pub fn rename(
        &mut self,
        path: &Path,
        expected_id: &str,
        name: &str,
    ) -> Result<(), FlowLibraryError> {
        let name = trim_name(name)?;
        let (saved, mut latest) = self.latest(path, expected_id)?;
        latest.name = name.to_owned();
        write_atomically(path, &latest)?;
        take_latest(saved, latest);
        self.sort();

        Ok(())
    }

    pub fn delete(&mut self, path: &Path) -> Result<(), FlowLibraryError> {
        let index = self
            .flows
            .iter()
            .position(|saved| saved.path == path)
            .ok_or(FlowLibraryError::NotFound)?;

        match fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }

        self.flows.remove(index);
        Ok(())
    }

    /// Saves a flow in the latest content of its file, and writes the file
    /// whole. Unless `overwrite` is set, a flow changed outside the app
    /// stays.
    fn save(
        &mut self,
        path: &Path,
        expected_id: &str,
        flow: Flow,
        overwrite: bool,
    ) -> Result<(), FlowLibraryError> {
        let (saved, mut updated) = self.latest(path, expected_id)?;
        if !overwrite && flow_changed(saved, &updated) {
            return Err(FlowLibraryError::ChangedOnDisk);
        }

        updated.flow = flow;
        updated.outside_changes = saved.outside_changes;
        write_atomically(path, &updated)?;
        *saved = updated;

        Ok(())
    }

    /// A flow as it is known here and as its file has it now, as long as
    /// both are still the expected flow.
    fn latest(
        &mut self,
        path: &Path,
        expected_id: &str,
    ) -> Result<(&mut SavedFlow, SavedFlow), FlowLibraryError> {
        let saved = self
            .flows
            .iter_mut()
            .find(|saved| saved.path == path)
            .ok_or(FlowLibraryError::NotFound)?;
        if saved.id != expected_id {
            return Err(FlowLibraryError::Replaced);
        }

        let latest = read(path)?;
        if latest.id != expected_id {
            return Err(FlowLibraryError::Replaced);
        }

        Ok((saved, latest))
    }

    fn sort(&mut self) {
        self.flows.sort_by(|a, b| {
            (a.name.to_lowercase(), &a.path).cmp(&(b.name.to_lowercase(), &b.path))
        });
    }
}

/// Moves the flows among `skipped`, the files the collections could not
/// load, into the flows directory: Request Eagle 0.1.22 saved flows inside
/// collections. Other files stay for the collections to report, and so does
/// a flow that cannot be moved now, to move on the next start. Returns where
/// the flows were moved.
pub fn move_flows_out_of_collections<'a>(
    skipped: impl IntoIterator<Item = &'a Path>,
    directory: &Path,
) -> Vec<PathBuf> {
    let mut moved = Vec::new();
    let mut lock = None;

    for path in skipped {
        if !is_toml(path) {
            continue;
        }

        // Only whole flows move, never a request, which 0.1.22 also read
        // as one when it had a `flow` table, or a collection's environment
        // that happens to name a variable `flow`.
        let Ok(source) = fs::read_to_string(path) else {
            continue;
        };
        let is_flow = source
            .parse::<toml::Table>()
            .is_ok_and(|table| !table.contains_key("request"))
            && toml::from_str::<SavedFlow>(&source).is_ok();
        if !is_flow {
            continue;
        }

        // The app and CLI commands starting together move flows one at a
        // time. Without the lock, flows stay to move on the next start.
        if lock.is_none() {
            let Ok(file) = lock_moves(directory) else {
                break;
            };
            lock = Some(file);
        }

        let stem = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Ok(destination) = move_flow(path, directory, &stem) {
            moved.push(destination);
        }
    }

    moved
}

/// Waits until no other start of the app or CLI moves flows into
/// `directory`, until the returned file is dropped.
fn lock_moves(directory: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(directory)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(directory.join(".request-eagle-moves.lock"))?;
    file.lock()?;

    Ok(file)
}

/// Moves a flow's file to a free name in `directory`. The new name is a
/// link to the file, which appears whole, never replaces another file and
/// keeps its permissions; across filesystems, a complete copy is linked
/// instead, or renamed where links are not supported, as on FAT drives.
/// The original goes only while it still holds what was moved, so a flow
/// saved meanwhile, or moved by another start at the same time, keeps
/// exactly one copy.
pub(crate) fn move_flow(from: &Path, directory: &Path, stem: &str) -> io::Result<PathBuf> {
    let link = |source: &Path| {
        claim_free_name(directory, stem, |to| fs::hard_link(source, to)).map(|(_, to, ())| to)
    };
    let to = match link(from) {
        Ok(to) => to,
        Err(_) => {
            let temporary = directory.join(temp_name());
            let published = fs::copy(from, &temporary).and_then(|_| {
                link(&temporary).or_else(|_| {
                    // Unlike a link, a rename would replace a file created after the
                    // check, so it is only for drives without links, while moves are locked.
                    let to = free_names(directory, stem)
                        .find(|to| !to.exists())
                        .expect("names never run out");
                    fs::rename(&temporary, &to)?;
                    Ok(to)
                })
            });
            let _ = fs::remove_file(&temporary);
            published?
        }
    };

    let unchanged = fs::read(from)
        .and_then(|original| Ok(original == fs::read(&to)?))
        .unwrap_or(false);
    let removed = if unchanged {
        fs::remove_file(from)
    } else {
        Err(io::Error::other("The flow changed while it was moved."))
    };
    removed.inspect_err(|_| {
        let _ = fs::remove_file(&to);
    })?;

    Ok(to)
}

/// Tries `stem.toml`, `stem 2.toml`, `stem 3.toml` and so on in `directory`
/// until `try_path` succeeds or fails with an error other than `AlreadyExists`.
fn claim_free_name<T>(
    directory: &Path,
    stem: &str,
    mut try_path: impl FnMut(&Path) -> io::Result<T>,
) -> io::Result<(usize, PathBuf, T)> {
    for (number, path) in (1..).zip(free_names(directory, stem)) {
        match try_path(&path) {
            Ok(value) => return Ok((number, path, value)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }

    unreachable!()
}

fn numbered(base: &str, number: usize) -> String {
    if number == 1 {
        base.to_owned()
    } else {
        format!("{base} {number}")
    }
}

/// `stem.toml`, `stem 2.toml`, `stem 3.toml` and so on in `directory`.
fn free_names(directory: &Path, stem: &str) -> impl Iterator<Item = PathBuf> {
    (1..).map(move |number| directory.join(format!("{}.{EXTENSION}", numbered(stem, number))))
}

fn is_toml(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == EXTENSION)
}

fn temp_name() -> String {
    format!(".request-eagle-{}.tmp", Uuid::new_v4())
}

fn read(path: &Path) -> Result<SavedFlow, FlowLibraryError> {
    let source = fs::read_to_string(path)?;
    let mut saved: SavedFlow =
        toml::from_str(&source).map_err(|source| FlowLibraryError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
    saved.path = path.to_path_buf();

    Ok(saved)
}

/// Makes the `latest` content of a flow's file the known one. A flow that
/// changed outside the app is counted, so a tab opened before can tell that
/// it edits an older flow, and saving it asks whose changes to keep.
fn take_latest(saved: &mut SavedFlow, mut latest: SavedFlow) {
    latest.outside_changes = saved.outside_changes + u64::from(flow_changed(saved, &latest));
    *saved = latest;
}

/// Whether the flow in a file differs from the one last read from it or
/// saved to it.
fn flow_changed(known: &SavedFlow, latest: &SavedFlow) -> bool {
    // Compared as they are written, in case a flow reads back in another
    // form than it was saved in.
    known.flow != latest.flow
        && toml::to_string(&known.flow).ok() != toml::to_string(&latest.flow).ok()
}

/// Replaces the file whole, so a write that fails midway leaves the previous
/// flow.
fn write_atomically(path: &Path, saved: &SavedFlow) -> Result<(), FlowLibraryError> {
    let content = toml::to_string_pretty(saved)?;
    let temporary = path.with_file_name(temp_name());
    let write = || -> io::Result<()> {
        let mut file = fs::File::create_new(&temporary)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    };

    write().inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })?;
    Ok(())
}

fn trim_name(name: &str) -> Result<&str, FlowLibraryError> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(FlowLibraryError::InvalidName);
    }
    Ok(name)
}

#[derive(Debug, Error)]
pub enum FlowLibraryError {
    #[error("Enter a name without control characters.")]
    InvalidName,
    #[error("This flow is not saved anymore.")]
    NotFound,
    #[error("This flow was replaced by a different flow. Your edits have not been saved.")]
    Replaced,
    #[error("This flow was changed outside Request Eagle. Your edits have not been saved.")]
    ChangedOnDisk,
    #[error("Could not read {}: {source}", path.display())]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("{0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("{0}")]
    Io(#[from] io::Error),
}
