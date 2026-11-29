use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::command::{GitError, run};
use crate::status::{Interrupted, Status, parse};

/// Paths go to Git on its standard input, separated by NUL.
const FROM_INPUT: [&str; 2] = ["--pathspec-from-file=-", "--pathspec-file-nul"];

/// How long reading the status and the like may take before Git is stopped.
const TIMEOUT: Duration = Duration::from_secs(60);
/// Pulling and pushing wait on the network, and committing on the hooks the
/// repository runs first.
const LONG_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// A Git repository, found by the folder that holds its `.git`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Repository {
    root: PathBuf,
}

impl Repository {
    /// The repository whose working tree holds `path`. It is found by its
    /// `.git`, without running Git, so nothing runs for folders outside
    /// repositories. `path` does not have to exist anymore.
    pub fn containing(path: &Path) -> Option<Self> {
        real_path(path)
            .ancestors()
            .find(|folder| folder.join(".git").exists())
            .map(|root| Self {
                root: root.to_path_buf(),
            })
    }

    /// Makes a new repository in `path`, creating the folder if needed. Its
    /// first branch is `main`, unless the user chose another name in their
    /// Git settings.
    pub fn init(path: &Path) -> Result<Self, GitError> {
        fs::create_dir_all(path)?;
        let repository = Self {
            root: real_path(path),
        };
        let chosen = repository
            .git(["config", "--get", "init.defaultBranch"])
            .is_ok();
        let args: &[&str] = if chosen {
            &["init"]
        } else {
            &["init", "--initial-branch=main"]
        };
        repository.git(args)?;

        Ok(repository)
    }

    /// The folder of the working tree.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The working tree's folder name, which names the repository.
    pub fn name(&self) -> String {
        self.root
            .file_name()
            .unwrap_or(self.root.as_os_str())
            .to_string_lossy()
            .into_owned()
    }

    /// The branch, how it compares with its upstream, and the changes not
    /// committed in the folders and files of `scope`.
    pub fn status(&self, scope: &[PathBuf]) -> Result<Status, GitError> {
        let paths = self.relative(scope);
        let args = [
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            // Each new file, rather than only the new folder that holds it.
            "--untracked-files=all",
            "--",
        ]
        .into_iter()
        .map(OsStr::new)
        .chain(paths.iter().map(|path| path.as_os_str()));

        let mut status = parse(&self.git(args)?, &self.root);
        status.remotes = self.git(["remote"])?.lines().map(str::to_owned).collect();
        status.interrupted = self.interrupted()?;
        status.conflicted |= self.has_conflicts()?;

        Ok(status)
    }

    /// Commits every change in `scope` and nothing else, leaving changes
    /// elsewhere, such as a project's code, as they are, staged or not.
    /// Returns whether there was anything to commit.
    pub fn commit(&self, scope: &[PathBuf], message: &str) -> Result<bool, GitError> {
        let changes = self.status(scope)?.changes;
        if changes.is_empty() {
            return Ok(false);
        }

        // New files must be known to Git before a commit can take them. A
        // staged deletion or rename is in neither the working tree nor what
        // is staged anymore, so adding it would fail.
        let unstaged = self.pathspecs(
            changes
                .iter()
                .filter(|change| change.unstaged)
                .map(|change| change.path.as_path()),
        );
        if !unstaged.is_empty() {
            self.git_with(
                ["add", "--all"].into_iter().chain(FROM_INPUT),
                Some(&unstaged),
                TIMEOUT,
            )?;
        }

        // Adding can leave nothing to commit, as for a file added and then
        // deleted, which a commit could not find.
        let changes = self.status(scope)?.changes;
        if changes.is_empty() {
            return Ok(false);
        }

        // Given paths, a commit takes only those and leaves what else is
        // staged for later.
        let paths = self.pathspecs(
            changes
                .iter()
                .flat_map(|change| std::iter::once(&change.path).chain(&change.original))
                .map(PathBuf::as_path),
        );
        self.git_with(
            ["commit", "--message", message, "--only"]
                .into_iter()
                .chain(FROM_INPUT),
            Some(&paths),
            LONG_TIMEOUT,
        )?;

        Ok(true)
    }

    /// Takes the upstream's new commits. Local changes are put aside and
    /// back around it. Unless the user chose how in their Git settings, the
    /// local commits are replayed on top, which keeps the history straight.
    pub fn pull(&self) -> Result<(), GitError> {
        if self.upstream()?.is_none() {
            return Err(GitError::NoUpstream);
        }

        let chosen = self.git(["config", "--get", "pull.rebase"]).is_ok();
        let args: &[&str] = if chosen {
            &["pull", "--autostash"]
        } else {
            &["pull", "--autostash", "--rebase"]
        };

        match self.git_with(args, None, LONG_TIMEOUT) {
            // Putting local changes back can conflict too, and Git still
            // reports success then.
            Ok(_) if self.has_conflicts()? => Err(GitError::Conflicts),
            Ok(_) => Ok(()),
            // What Git says then names commits rather than the conflict.
            Err(GitError::Failed(_)) if self.interrupted()?.is_some() => Err(GitError::Conflicts),
            Err(error) => Err(error),
        }
    }

    /// Pushes the branch. A branch without an upstream yet is pushed to the
    /// remote named `origin`, or the only other, and tracks it from then on.
    pub fn push(&self) -> Result<(), GitError> {
        if self.upstream()?.is_some() {
            return self.git_with(["push"], None, LONG_TIMEOUT).map(drop);
        }

        let remotes = self.git(["remote"])?;
        let remote = remotes
            .lines()
            .find(|remote| *remote == "origin")
            .or_else(|| remotes.lines().next())
            .ok_or(GitError::NoRemote)?;

        self.git_with(
            ["push", "--set-upstream", remote, "HEAD"],
            None,
            LONG_TIMEOUT,
        )
        .map(drop)
    }

    /// Learns about the upstream's new commits without taking them. It runs
    /// unasked, so nothing asks for a password meanwhile.
    pub fn fetch(&self) -> Result<(), GitError> {
        run(&self.root, ["fetch", "--quiet"], None, TIMEOUT, false).map(drop)
    }

    pub fn add_remote(&self, name: &str, url: &str) -> Result<(), GitError> {
        self.git(["remote", "add", name, url]).map(drop)
    }

    pub fn remove_remote(&self, name: &str) -> Result<(), GitError> {
        self.git(["remote", "remove", name]).map(drop)
    }

    fn upstream(&self) -> Result<Option<String>, GitError> {
        match self.git([
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ]) {
            Ok(upstream) => Ok(Some(upstream.trim().to_owned())),
            Err(GitError::Failed(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Whether files are left with conflicting changes in them.
    fn has_conflicts(&self) -> Result<bool, GitError> {
        Ok(!self
            .git(["diff", "--name-only", "--diff-filter=U"])?
            .trim()
            .is_empty())
    }

    /// A merge or rebase that stopped and waits to be finished.
    fn interrupted(&self) -> Result<Option<Interrupted>, GitError> {
        let paths = self.git([
            "rev-parse",
            "--git-path",
            "MERGE_HEAD",
            "--git-path",
            "rebase-merge",
            "--git-path",
            "rebase-apply",
        ])?;
        let exists: Vec<bool> = paths
            .lines()
            .map(|path| self.root.join(path).exists())
            .collect();

        Ok(match exists.as_slice() {
            [true, ..] => Some(Interrupted::Merge),
            [_, true, ..] | [_, _, true] => Some(Interrupted::Rebase),
            _ => None,
        })
    }

    /// `paths` relative to the working tree, as Git runs in it. Absolute
    /// paths could name the working tree through a link that Git does not
    /// follow.
    fn relative(&self, paths: &[PathBuf]) -> Vec<PathBuf> {
        paths
            .iter()
            .filter_map(|path| {
                let path = real_path(path);
                let path = path.strip_prefix(&self.root).ok()?;

                Some(if path.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    path.to_path_buf()
                })
            })
            .collect()
    }

    /// The changed paths, and those renamed files had, for Git's standard
    /// input, as there can be more than a command line holds.
    fn pathspecs<'a>(&self, paths: impl IntoIterator<Item = &'a Path>) -> Vec<u8> {
        let mut input = Vec::new();
        for path in paths {
            if let Ok(path) = path.strip_prefix(&self.root) {
                input.extend_from_slice(path.as_os_str().as_encoded_bytes());
                input.push(0);
            }
        }

        input
    }

    fn git(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<String, GitError> {
        self.git_with(args, None, TIMEOUT)
    }

    fn git_with(
        &self,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        input: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<String, GitError> {
        run(&self.root, args, input, timeout, true)
    }
}

/// `path` with the links in it followed, as Git sees it, so that a folder
/// reached through a link is found in its repository and compares with the
/// paths of changes. The part of `path` that does not exist stays as it is.
pub fn real_path(path: &Path) -> PathBuf {
    // Followed links come back as verbatim paths on Windows, which Git does
    // not take, and links are rare there.
    if cfg!(windows) {
        return path.to_path_buf();
    }

    let mut missing = Vec::new();
    let mut existing = path;
    loop {
        if let Ok(mut real) = fs::canonicalize(existing) {
            real.extend(missing.iter().rev());
            return real;
        }

        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name);
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}
