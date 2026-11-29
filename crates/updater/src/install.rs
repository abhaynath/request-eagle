use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::http_client::{AsyncBody, HttpClient};
use rustix::fs::{Access, AtFlags, CWD, accessat};
use sha2::{Digest, Sha256};
use smol::{
    fs::File,
    io::{AsyncReadExt, AsyncWriteExt},
};

use super::{UpdateManifest, UpdateStatus, service};

const EXPECTED_TEAM_ID: &str = "P2M3JQ4DR5";

pub(super) struct PreparedUpdate {
    pub(super) current_app: PathBuf,
    pub(super) new_app: PathBuf,
    pub(super) work_dir: tempfile::TempDir,
}

impl PreparedUpdate {
    pub(super) fn launch_installer(self) -> Result<(), String> {
        self.installer(std::process::id(), Duration::from_secs(120))
            .spawn()
            .map_err(|error| format!("Could not start the update installer: {error}"))?;

        // The installer now owns these files and removes them after relaunch.
        let _ = self.work_dir.keep();

        Ok(())
    }

    /// Replaces the app once `pid` quits and opens the new version. The
    /// previous version comes back unless the new one calls `confirm_startup`
    /// within `confirmation_timeout`.
    pub(super) fn installer(&self, pid: u32, confirmation_timeout: Duration) -> Command {
        const SCRIPT: &str = r#"
pid="$1"
current_app="$2"
new_app="$3"
work_dir="$4"
confirmation_timeout="$5"
backup="${current_app}.previous"

while kill -0 "$pid" 2>/dev/null; do
  sleep 0.2
done

# Keep the current version until the new one confirms that it started.
rm -rf "$backup"
if ! mv "$current_app" "$backup"; then
  rm -rf "$work_dir"
  open "$current_app"
  exit 1
fi

if ! mv "$new_app" "$current_app"; then
  rm -rf "$current_app"
  mv "$backup" "$current_app"
  rm -rf "$work_dir"
  open "$current_app"
  exit 1
fi

open "$current_app"

# open returns as soon as the app launches. The new version removes the
# backup once its window opens; until then it can still crash or hang.
waited=0
while [ -e "$backup" ] && [ "$waited" -lt "$confirmation_timeout" ]; do
  sleep 1
  waited=$((waited + 1))
done

if [ -e "$backup" ]; then
  # Stop a hung new version, or open would only bring it to the front.
  # pkill takes a regular expression, so escape the bundle path.
  executable="$(printf '%s' "$current_app/Contents/MacOS/" | sed 's/[][\.*^$()+?{}|]/\\&/g')"
  pkill -KILL -f "$executable"
  sleep 1

  # It may have confirmed just before it stopped.
  if [ -e "$backup" ]; then
    rm -rf "$current_app"
    mv "$backup" "$current_app"
  fi

  open "$current_app"
fi

rm -rf "$work_dir"
"#;

        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", SCRIPT, "request-eagle-updater"])
            .arg(pid.to_string())
            .arg(&self.current_app)
            .arg(&self.new_app)
            .arg(self.work_dir.path())
            .arg(confirmation_timeout.as_secs().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        command
    }
}

/// Tells the installer that this version started, so it keeps it instead of
/// restoring the previous version. Every release must call this once its
/// window opens.
pub fn confirm_startup() {
    let Ok(app) = current_app_bundle() else {
        return;
    };

    if let Err(error) = remove_previous_version(&app) {
        eprintln!("Could not remove the previous version of Request Eagle: {error}");
    }
}

pub(super) fn remove_previous_version(app: &Path) -> io::Result<()> {
    let backup = app.with_extension("app.previous");

    if let Some(install_dir) = app.parent()
        && backup.exists()
    {
        // The installer restores whatever is at the backup path, so it must
        // never see a partly deleted copy. Move the backup away in one step.
        let removed = tempfile::Builder::new()
            .prefix(".request-eagle-previous-")
            .tempdir_in(install_dir)?;
        fs::rename(&backup, removed.path().join("Request Eagle.app"))?;

        removed.close()?;
    }

    Ok(())
}

pub(super) async fn download_and_prepare_update(
    manifest: &UpdateManifest,
    http_client: Arc<dyn HttpClient>,
    progress: smol::channel::Sender<UpdateStatus>,
) -> Result<PreparedUpdate, String> {
    let current_app = current_app_bundle()?;
    let install_dir = current_app
        .parent()
        .ok_or_else(|| "The installed app has no parent directory.".to_string())?;

    if accessat(
        CWD,
        install_dir,
        Access::WRITE_OK | Access::EXEC_OK,
        AtFlags::EACCESS,
    )
    .is_err()
    {
        return Err(format!(
            "{} is not writable. Move Request Eagle to a folder owned by your user and try again.",
            install_dir.display()
        ));
    }

    let work_dir = tempfile::Builder::new()
        .prefix("request-eagle-update-")
        .tempdir()
        .map_err(|error| format!("Could not create the update directory: {error}"))?;

    let archive = work_dir.path().join("Request Eagle.zip");
    download_update(
        &manifest.url,
        &archive,
        http_client,
        |downloaded_bytes, total_bytes| {
            let _ = progress.try_send(UpdateStatus::Downloading {
                version: manifest.version.clone(),
                downloaded_bytes,
                total_bytes,
            });
        },
    )
    .await?;

    let _ = progress.try_send(UpdateStatus::Verifying(manifest.version.clone()));

    verify_sha256(&archive, &manifest.sha256)?;

    let status = Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(&archive)
        .arg(work_dir.path())
        .status()
        .map_err(|error| format!("Could not extract the update: {error}"))?;

    if !status.success() {
        return Err("The update archive could not be extracted.".into());
    }

    let new_app = work_dir.path().join("Request Eagle.app");
    verify_apple_signature(&new_app)?;

    Ok(PreparedUpdate {
        current_app,
        new_app,
        work_dir,
    })
}

pub(super) async fn download_update(
    url: &str,
    destination: &Path,
    http_client: Arc<dyn HttpClient>,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    let mut response = http_client
        .get(url, AsyncBody::empty(), true)
        .await
        .map_err(|error| format!("Could not download the update: {error}"))?;
    if !response.status().is_success() {
        return Err(service::github_error(&mut response, "update archive").await);
    }

    let total_bytes = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|total| *total > 0);
    let mut downloaded_bytes = 0;
    let mut last_progress = Instant::now();

    on_progress(downloaded_bytes, total_bytes);

    let mut destination = File::create(destination)
        .await
        .map_err(|error| format!("Could not create the update archive: {error}"))?;

    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let bytes_read = response
            .body_mut()
            .read(&mut buffer)
            .await
            .map_err(|error| format!("Could not read the update download: {error}"))?;

        if bytes_read == 0 {
            break;
        }

        destination
            .write_all(&buffer[..bytes_read])
            .await
            .map_err(|error| format!("Could not write the update archive: {error}"))?;

        downloaded_bytes += bytes_read as u64;

        // Keep large downloads responsive without redrawing for every chunk.
        if last_progress.elapsed() >= Duration::from_millis(100) {
            on_progress(downloaded_bytes, total_bytes);
            last_progress = Instant::now();
        }
    }

    destination
        .flush()
        .await
        .map_err(|error| format!("Could not finish writing the update archive: {error}"))?;

    on_progress(downloaded_bytes, total_bytes);

    if let Some(total) = total_bytes
        && downloaded_bytes != total
    {
        return Err("The update download was incomplete. Please try again.".into());
    }

    Ok(())
}

pub(super) fn verify_sha256(path: &Path, expected: &str) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|error| format!("Could not read the update: {error}"))?;
    let actual = format!("{:x}", Sha256::digest(bytes));

    if actual.eq_ignore_ascii_case(expected.trim()) {
        Ok(())
    } else {
        Err("The update checksum does not match the release manifest.".into())
    }
}

fn verify_apple_signature(app: &Path) -> Result<(), String> {
    if !app.join("Contents/MacOS/request-eagle").is_file() {
        return Err("The update does not contain a valid Request Eagle app bundle.".into());
    }

    run_verify_tool(
        "/usr/bin/codesign",
        &["--verify", "--deep", "--strict", "--verbose=2"],
        app,
        "verify the Apple signature",
        Some("Apple rejected the update signature"),
    )?;

    let details = run_verify_tool(
        "/usr/bin/codesign",
        &["--display", "--verbose=4"],
        app,
        "inspect the Apple signature",
        None,
    )?;

    if !details.contains(&format!("TeamIdentifier={EXPECTED_TEAM_ID}"))
        || !details.contains("Authority=Developer ID Application:")
    {
        return Err("The update was not signed by the expected Apple Developer team.".into());
    }

    run_verify_tool(
        "/usr/sbin/spctl",
        &["--assess", "--type", "execute", "--verbose=2"],
        app,
        "ask Gatekeeper to verify the update",
        Some("Gatekeeper rejected the update"),
    )?;

    Ok(())
}

fn run_verify_tool(
    tool: &str,
    args: &[&str],
    app: &Path,
    action: &str,
    reject_error: Option<&str>,
) -> Result<String, String> {
    let output = Command::new(tool)
        .args(args)
        .arg(app)
        .output()
        .map_err(|error| format!("Could not {action}: {error}"))?;
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

    if let Some(prefix) = reject_error
        && !output.status.success()
    {
        return Err(format!("{prefix}: {}", stderr.trim()));
    }

    Ok(stderr)
}

pub(super) fn current_app_bundle() -> Result<PathBuf, String> {
    let executable =
        env::current_exe().map_err(|error| format!("Could not locate Request Eagle: {error}"))?;

    // Request Eagle.app/Contents/MacOS/request-eagle → Request Eagle.app
    let app = executable
        .ancestors()
        .nth(3)
        .ok_or_else(|| "Request Eagle is not running from an app bundle.".to_string())?;

    if app.extension().and_then(|value| value.to_str()) != Some("app") {
        return Err("Automatic updates are only available from Request Eagle.app.".into());
    }

    Ok(app.to_path_buf())
}
