use anyhow::{Context, Result, bail, ensure};
use platform_windows::update::{HttpBody, hide_console, wait_for_process_exit};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use url::Url;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASE_API: &str = "https://api.github.com/repos/GEORGEWWWU/iMail/releases/latest";
const RELEASE_DOWNLOAD: &str = "https://github.com/GEORGEWWWU/iMail/releases/download/";
const STAGE_PREFIX: &str = ".imail-update-";
const HELPER: &str = "installer.exe";
const DOWNLOAD: &str = "download.exe";
const BACKUP: &str = "previous.exe";
const READY: &str = "ready";
const VERSION: &str = "version";
const MAX_ASSET_SIZE: u64 = 256 * 1024 * 1024;

pub fn display_version() -> &'static str {
    #[cfg(debug_assertions)]
    if std::env::var_os("IMAIL_UPDATE_FIXTURE_PORT").is_some() {
        return "1.0.1";
    }
    CURRENT_VERSION
}

#[derive(Clone)]
pub struct Update {
    pub version: Version,
    pub size: u64,
    download: Url,
    digest: Option<String>,
    checksum: Url,
    asset_name: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Clone, Copy, Default)]
pub struct Progress {
    pub downloaded: u64,
    pub bytes_per_second: u64,
    pub verifying: bool,
}

fn response_bytes(url: &Url, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    HttpBody::get(url)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "Update response exceeds size limit"
    );
    Ok(bytes)
}

pub fn check() -> Result<Option<Update>> {
    let api = Url::parse(RELEASE_API)?;
    let download_base = Url::parse(RELEASE_DOWNLOAD)?;
    #[cfg(debug_assertions)]
    let (api, download_base) = if let Ok(port) = std::env::var("IMAIL_UPDATE_FIXTURE_PORT") {
        let port: u16 = port.parse()?;
        let fixture = Url::parse(&format!("http://127.0.0.1:{port}/latest"))?;
        let downloads = fixture.join("/download/")?;
        (fixture, downloads)
    } else {
        (api, download_base)
    };
    let current = Version::parse(display_version())?;

    let release: Release = serde_json::from_slice(&response_bytes(&api, 1024 * 1024)?)?;
    let version = Version::parse(release.tag_name.trim_start_matches('v'))?;
    if release.draft || release.prerelease || !version.pre.is_empty() || version <= current {
        return Ok(None);
    }
    ensure!(
        release.tag_name == format!("v{version}"),
        "Unrecognized iMail release tag"
    );
    let asset_name = match std::env::consts::ARCH {
        "x86_64" => "iMail-Windows-amd64.exe",
        "aarch64" => "iMail-Windows-arm64.exe",
        arch => bail!("Unsupported iMail update architecture: {arch}"),
    };
    let asset = release
        .assets
        .into_iter()
        .find(|asset| asset.name == asset_name)
        .context("This release has no installer for this architecture")?;
    ensure!(
        (1..=MAX_ASSET_SIZE).contains(&asset.size),
        "Invalid iMail release size"
    );
    let base = download_base.join(&format!("{}/", release.tag_name))?;
    Ok(Some(Update {
        version,
        size: asset.size,
        download: base.join(asset_name)?,
        digest: asset.digest,
        checksum: base.join("SHA256SUMS.txt")?,
        asset_name: asset_name.into(),
    }))
}

fn checksum(update: &Update) -> Result<String> {
    let hash = match &update.digest {
        Some(digest) => digest
            .strip_prefix("sha256:")
            .context("Unsupported release digest")?
            .to_string(),
        None => {
            let text = String::from_utf8(response_bytes(&update.checksum, 32 * 1024)?)?;
            text.lines()
                .find_map(|line| {
                    let (digest, name) = line.split_once(char::is_whitespace)?;
                    (name.trim_start().trim_start_matches('*') == update.asset_name)
                        .then(|| digest.to_owned())
                })
                .context("Missing SHA-256 for this installer")?
        }
    };
    ensure!(
        hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Invalid SHA-256 digest"
    );
    Ok(hash.to_ascii_lowercase())
}

fn transfer(
    mut source: impl Read,
    mut destination: impl Write,
    size: u64,
    cancelled: &AtomicBool,
    mut report: impl FnMut(Progress),
) -> Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 32 * 1024];
    let mut downloaded = 0;
    let mut last_downloaded = 0;
    let mut sampled_at = Instant::now();
    loop {
        ensure!(!cancelled.load(Ordering::Relaxed), "Update cancelled");
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        downloaded += count as u64;
        ensure!(downloaded <= size, "Update size exceeds release metadata");
        destination.write_all(&buffer[..count])?;
        hash.update(&buffer[..count]);
        let elapsed = sampled_at.elapsed();
        if elapsed >= Duration::from_millis(200) {
            report(Progress {
                downloaded,
                bytes_per_second: ((downloaded - last_downloaded) as f64 / elapsed.as_secs_f64())
                    as u64,
                verifying: false,
            });
            sampled_at = Instant::now();
            last_downloaded = downloaded;
        }
    }
    ensure!(!cancelled.load(Ordering::Relaxed), "Update cancelled");
    ensure!(downloaded == size, "Incomplete iMail download");
    destination.flush()?;
    report(Progress {
        downloaded,
        bytes_per_second: 0,
        verifying: true,
    });
    Ok(format!("{:x}", hash.finalize()))
}

/// Owns the temporary files until the installer process takes over.
pub struct StagedUpdate {
    directory: PathBuf,
    executable: PathBuf,
    handed_off: bool,
}

impl Drop for StagedUpdate {
    fn drop(&mut self) {
        if !self.handed_off {
            clean_stage(&self.directory);
        }
    }
}

pub fn download(
    update: &Update,
    cancelled: &AtomicBool,
    report: impl FnMut(Progress),
) -> Result<StagedUpdate> {
    let executable = std::env::current_exe()?;
    let parent = executable
        .parent()
        .context("iMail install directory is unavailable")?;
    let directory = parent.join(format!("{STAGE_PREFIX}{}", uuid::Uuid::new_v4()));
    // Stay on the same volume so replacement and rollback use renames.
    fs::create_dir(&directory).context("Unable to write to the iMail install directory")?;
    let staged = StagedUpdate {
        directory,
        executable,
        handed_off: false,
    };
    let expected = checksum(update)?;
    ensure!(!cancelled.load(Ordering::Relaxed), "Update cancelled");
    let file = File::create_new(staged.directory.join(DOWNLOAD))?;
    let actual = transfer(
        HttpBody::get(&update.download)?,
        &file,
        update.size,
        cancelled,
        report,
    )?;
    ensure!(actual == expected, "iMail SHA-256 verification failed");
    file.sync_all()?;
    fs::write(staged.directory.join(VERSION), update.version.to_string())?;
    ensure!(!cancelled.load(Ordering::Relaxed), "Update cancelled");
    fs::copy(&staged.executable, staged.directory.join(HELPER))?;
    ensure!(!cancelled.load(Ordering::Relaxed), "Update cancelled");
    Ok(staged)
}

impl StagedUpdate {
    pub fn start_installer(mut self) -> Result<()> {
        let mut command = Command::new(self.directory.join(HELPER));
        command
            .arg("--install-update")
            .arg(std::process::id().to_string())
            .arg(
                self.executable
                    .file_name()
                    .context("iMail executable name is unavailable")?,
            );
        if std::env::args_os().any(|arg| arg == "--allow-multi") {
            command.arg("--allow-multi");
        }
        hide_console(&mut command);
        command
            .spawn()
            .context("Could not start the iMail installer")?;
        self.handed_off = true;
        Ok(())
    }
}

fn stage_dir(directory: &Path) -> bool {
    directory
        .file_name()
        .and_then(OsStr::to_str)
        .and_then(|name| name.strip_prefix(STAGE_PREFIX))
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

fn clean_stage(directory: &Path) {
    for name in [DOWNLOAD, HELPER, READY, VERSION] {
        let _ = fs::remove_file(directory.join(name));
    }
    // A backup that could not be restored must survive cleanup.
    let _ = fs::remove_dir(directory);
}

fn spawn_app(executable: &Path, allow_multi: bool, args: &[&OsStr]) -> Result<Child> {
    let mut command = Command::new(executable);
    command
        .args(args)
        .current_dir(executable.parent().context("Missing iMail directory")?);
    if allow_multi {
        command.arg("--allow-multi");
    }
    hide_console(&mut command);
    Ok(command.spawn()?)
}

fn install(directory: &Path, executable: &Path, allow_multi: bool) -> Result<()> {
    let backup = directory.join(BACKUP);
    if let Err(error) = fs::copy(executable, &backup)
        .and_then(|_| File::options().write(true).open(&backup)?.sync_all())
    {
        let _ = fs::remove_file(&backup);
        return Err(error).context("Could not back up iMail");
    }
    // Replace the executable in one same-volume rename.
    if let Err(error) = fs::rename(directory.join(DOWNLOAD), executable) {
        let _ = fs::remove_file(&backup);
        return Err(error).context("Could not replace iMail");
    }
    let mut replacement = None;
    let outcome = (|| {
        let pid = std::process::id().to_string();
        let child = replacement.insert(spawn_app(
            executable,
            allow_multi,
            &[
                OsStr::new("--update-ready"),
                directory.as_os_str(),
                OsStr::new(&pid),
            ],
        )?);
        let deadline = Instant::now() + Duration::from_secs(25);
        while Instant::now() < deadline {
            if child.try_wait()?.is_some() {
                bail!("The new iMail exited during startup");
            }
            if directory.join(READY).is_file() {
                let _ = fs::remove_file(&backup);
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("The new iMail did not start in time");
    })();
    if outcome.is_err() {
        if let Some(mut child) = replacement {
            // Only terminate the replacement process we launched.
            let _ = child.kill();
            let _ = child.wait();
        }
        fs::rename(&backup, executable)
            .context("Could not restore iMail. The backup remains in the update directory")?;
    }
    outcome
}

pub fn run_installer(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let parent: u32 = args
        .next()
        .and_then(|arg| arg.to_str()?.parse().ok())
        .context("Missing iMail process ID")?;
    let name = args.next().context("Missing iMail executable name")?;
    let allow_multi = args.any(|arg| arg == "--allow-multi");
    let helper = std::env::current_exe()?;
    let directory = helper.parent().context("Missing installer directory")?;
    ensure!(
        helper.file_name() == Some(OsStr::new(HELPER)) && stage_dir(directory),
        "Invalid installer path"
    );
    let file = Path::new(&name);
    ensure!(
        file.file_name() == Some(&name)
            && !name.to_string_lossy().contains(':')
            && file
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
        "Invalid iMail filename"
    );
    let executable = directory
        .parent()
        .context("Missing installation directory")?
        .join(name);
    wait_for_process_exit(parent, 30_000)?;
    if let Err(error) = install(directory, &executable, allow_multi) {
        let _ = fs::write(directory.join("error.txt"), format!("{error:#}"));
        if !directory.join(BACKUP).exists() {
            let pid = std::process::id().to_string();
            spawn_app(
                &executable,
                allow_multi,
                &[
                    OsStr::new("--update-failed"),
                    directory.as_os_str(),
                    OsStr::new(&pid),
                ],
            )?;
        }
        return Err(error);
    }
    Ok(())
}

pub fn finish_restart(directory: PathBuf, installer_pid: u32, success: bool) {
    let Ok(executable) = std::env::current_exe() else {
        return;
    };
    if !stage_dir(&directory) || directory.parent() != executable.parent() {
        return;
    }
    if success
        && (!fs::read_to_string(directory.join(VERSION))
            .is_ok_and(|version| version == CURRENT_VERSION)
            || fs::write(directory.join(READY), []).is_err())
    {
        return;
    }
    std::thread::spawn(move || {
        if wait_for_process_exit(installer_pid, 30_000).is_ok() {
            let _ = fs::remove_file(directory.join("error.txt"));
            clean_stage(&directory);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_reports_verified_size_and_checks_full_payload() {
        let payload = b"iMail";
        let mut bytes = Vec::new();
        let mut progress = Progress::default();
        let result = transfer(
            &payload[..],
            &mut bytes,
            payload.len() as u64,
            &AtomicBool::new(false),
            |sample| progress = sample,
        )
        .unwrap();
        assert_eq!(bytes, payload);
        assert_eq!(result, format!("{:x}", Sha256::digest(payload)));
        assert_eq!(progress.downloaded, payload.len() as u64);
        assert!(progress.verifying);
        assert!(
            transfer(
                &payload[..],
                Vec::new(),
                20,
                &AtomicBool::new(false),
                |_| {}
            )
            .is_err()
        );
    }

    #[test]
    fn cancellation_does_not_write_a_pending_download() {
        let mut bytes = Vec::new();
        let result = transfer(&b"iMail"[..], &mut bytes, 5, &AtomicBool::new(true), |_| {});
        assert!(result.is_err());
        assert!(bytes.is_empty());
    }
}
