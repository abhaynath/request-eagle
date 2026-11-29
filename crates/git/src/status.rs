use std::path::{Path, PathBuf};

/// Where a repository stands: its branch, how it compares with the branch
/// it tracks, and the changes not committed yet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The branch checked out, or `None` while no branch is, as in the
    /// middle of a rebase.
    pub branch: Option<String>,
    /// The commit checked out, or `None` before the first commit.
    pub head: Option<String>,
    /// The remote branch the branch tracks, such as `origin/main`.
    pub upstream: Option<String>,
    /// Commits not pushed to the upstream yet.
    pub ahead: u32,
    /// Commits on the upstream not pulled yet, as of the last fetch.
    pub behind: u32,
    /// Changes not committed yet, in the paths that were asked about.
    pub changes: Vec<Change>,
    pub remotes: Vec<String>,
    /// Whether files anywhere in the repository, not only in the paths asked
    /// about, have conflicting changes, as a pull can leave in a project's
    /// code.
    pub conflicted: bool,
    /// A merge or rebase that stopped, such as on conflicts, and waits to be
    /// finished.
    pub interrupted: Option<Interrupted>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interrupted {
    Merge,
    Rebase,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    /// The path a renamed file had.
    pub original: Option<PathBuf>,
    pub kind: ChangeKind,
    /// Whether the file differs from what is staged, so that committing it
    /// has to stage it first. A staged deletion or rename does not.
    pub unstaged: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    /// A new file, whether Git tracks it yet or not.
    Added,
    Modified,
    Deleted,
    Renamed,
    /// Changed on both sides of a merge or rebase.
    Conflicted,
}

/// Reads `git status --porcelain=v2 --branch -z`. Paths are relative to
/// `root`, the repository's working tree, and come back joined to it.
pub(crate) fn parse(output: &str, root: &Path) -> Status {
    let mut status = Status::default();
    let mut records = output.split('\0').filter(|record| !record.is_empty());

    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix("# ") {
            read_header(header, &mut status);
            continue;
        }

        // Only the one space after the kind: a path can start with spaces.
        let (kind, fields) = record.split_once(' ').unwrap_or((record, ""));
        let change = match kind {
            "1" => parse_change(fields, 8, root, None),
            // Followed by the path it was renamed or copied from.
            "2" => parse_change(fields, 9, root, records.next()),
            "u" => {
                status.conflicted = true;
                fields.splitn(10, ' ').last().map(|path| Change {
                    path: root.join(path),
                    original: None,
                    kind: ChangeKind::Conflicted,
                    unstaged: true,
                })
            }
            "?" => Some(Change {
                path: root.join(fields),
                original: None,
                kind: ChangeKind::Added,
                unstaged: true,
            }),
            // Ignored files.
            _ => None,
        };

        status.changes.extend(change);
    }

    status
}

/// Parses a tracked porcelain-v2 record (`1` or `2`). Git's two letters name
/// the staged change, then the working tree's, which tells what the file is now.
fn parse_change(
    fields: &str,
    field_count: usize,
    root: &Path,
    original: Option<&str>,
) -> Option<Change> {
    let mut parts = fields.splitn(field_count, ' ');
    let letters = parts.next()?;
    let path = parts.last()?;
    let mut chars = letters.chars();
    let staged = chars.next().unwrap_or('.');
    let unstaged = chars.next().unwrap_or('.');

    Some(Change {
        path: root.join(path),
        original: original.map(|original| root.join(original)),
        kind: match if unstaged == '.' { staged } else { unstaged } {
            'A' | 'C' => ChangeKind::Added,
            'D' => ChangeKind::Deleted,
            'R' => ChangeKind::Renamed,
            _ => ChangeKind::Modified,
        },
        unstaged: unstaged != '.',
    })
}

fn read_header(header: &str, status: &mut Status) {
    let Some((key, value)) = header.split_once(' ') else {
        return;
    };

    match key {
        "branch.oid" if value != "(initial)" => status.head = Some(value.to_owned()),
        "branch.head" if value != "(detached)" => status.branch = Some(value.to_owned()),
        "branch.upstream" => status.upstream = Some(value.to_owned()),
        "branch.ab" => {
            for count in value.split(' ') {
                if let Some(ahead) = count.strip_prefix('+') {
                    status.ahead = ahead.parse().unwrap_or(0);
                } else if let Some(behind) = count.strip_prefix('-') {
                    status.behind = behind.parse().unwrap_or(0);
                }
            }
        }
        _ => {}
    }
}
