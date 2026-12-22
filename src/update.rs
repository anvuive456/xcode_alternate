//! Looks for a newer release on GitHub and installs it over the running app.
//!
//! The check runs when the app starts and every few hours after that. A
//! newer release shows an Update button at the right end of the title bar.
//! Updating downloads the release's disk image, checks it against the
//! published SHA-256, replaces the app bundle and offers to restart.

use anyhow::{Context as _, Result, bail};
use gpui_kit::{
    component::{
        Disableable, IconName, Sizable,
        button::{Button, ButtonVariants},
    },
    prelude::*,
    *,
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const LATEST_RELEASE: &str =
    "https://api.github.com/repos/anvuive456/xcode_alternate/releases/latest";
/// The asset every release carries under the same name.
const DISK_IMAGE: &str = "Alternate-Xcode-macOS.dmg";
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// The release page, opened when the app cannot update itself.
    pub page: String,
    disk_image: Option<String>,
    checksum: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    UpToDate,
    Available(Release),
    Installing(Release),
    /// The new version is in place; it runs after a restart.
    Installed(Release),
    Failed(Release, String),
}

pub struct Updater {
    pub state: State,
    _check: Task<()>,
}

struct Shared(Entity<Updater>);

impl Global for Shared {}

/// Starts checking for releases. Call once when the app starts.
pub fn init(cx: &mut App) {
    let updater = cx.new(|cx| {
        let check = cx.spawn(async move |this: WeakEntity<Updater>, cx| {
            loop {
                let found = cx.background_spawn(async { check() }).await;
                let alive = this.update(cx, |this, cx| {
                    // A failed check keeps what an earlier one found.
                    if let Ok(Some(release)) = found
                        && matches!(this.state, State::UpToDate | State::Available(_))
                    {
                        this.set(State::Available(release), cx);
                    }
                });
                if alive.is_err() {
                    return;
                }
                cx.background_executor().timer(CHECK_INTERVAL).await;
            }
        });
        Updater {
            state: State::UpToDate,
            _check: check,
        }
    });
    cx.set_global(Shared(updater));
}

impl Updater {
    fn set(&mut self, state: State, cx: &mut Context<Self>) {
        if self.state != state {
            self.state = state;
            // Every window's title bar shows the button.
            cx.refresh_windows();
        }
    }

    fn install(&mut self, release: Release, bundle: PathBuf, cx: &mut Context<Self>) {
        self.set(State::Installing(release.clone()), cx);
        let work = release.clone();
        let installed = cx.background_spawn(async move { install(&work, &bundle) });
        cx.spawn(async move |this, cx| {
            let installed = installed.await;
            let _ = this.update(cx, |this, cx| {
                this.set(
                    match installed {
                        Ok(()) => State::Installed(release),
                        Err(error) => State::Failed(release, format!("{error:#}")),
                    },
                    cx,
                );
            });
        })
        .detach();
    }
}

/// The version of this build. `ALTERNATE_XCODE_VERSION` overrides it, to try
/// the update flow against the current release.
pub fn current_version() -> String {
    std::env::var("ALTERNATE_XCODE_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into())
}

/// The Update button for a title bar, when there is something to show.
pub fn button(cx: &App) -> Option<AnyElement> {
    let updater = cx.try_global::<Shared>()?.0.clone();
    let state = updater.read(cx).state.clone();
    let button = Button::new("update-app").xsmall().primary();
    let button = match state {
        State::UpToDate => return None,
        State::Available(release) => button
            .icon(IconName::ArrowDown)
            .label("Update")
            .tooltip(format!("Update to Alternate Xcode {}", release.version))
            .accessibility_label(format!("Update to version {}", release.version))
            .on_click(move |_, _, cx| match app_bundle() {
                Some(bundle) => updater.update(cx, |updater, cx| {
                    updater.install(release.clone(), bundle, cx);
                }),
                // Not running from an app bundle, such as a development build.
                None => cx.open_url(&release.page),
            }),
        State::Installing(release) => button
            .label("Updating…")
            .loading(true)
            .disabled(true)
            .tooltip(format!("Downloading Alternate Xcode {}", release.version)),
        State::Installed(release) => button
            .icon(IconName::RefreshCw)
            .label("Restart to Update")
            .tooltip(format!(
                "Alternate Xcode {} is installed. Restart to use it.",
                release.version
            ))
            .on_click(|_, window, cx| {
                if let Some(bundle) = app_bundle() {
                    relaunch_after_exit(&bundle);
                }
                // The usual quit, so unsaved files are asked about first.
                window.dispatch_action(Box::new(crate::Quit), cx);
            }),
        State::Failed(release, error) => button
            .icon(IconName::ArrowDown)
            .label("Update")
            .tooltip(format!("The update did not install: {error}. Click to open the download page."))
            .accessibility_label("Open the download page")
            .on_click(move |_, _, cx| cx.open_url(&release.page)),
    };
    Some(div().flex_none().pr_2().child(button).into_any_element())
}

/// True when dotted version `candidate` is later than `current`. A leading
/// `v` and anything after a `-` or `+` are ignored.
fn is_newer(candidate: &str, current: &str) -> bool {
    let parts = |version: &str| -> Vec<u64> {
        version
            .trim()
            .trim_start_matches('v')
            .split(['-', '+'])
            .next()
            .unwrap_or_default()
            .split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    let (mut candidate, mut current) = (parts(candidate), parts(current));
    let length = candidate.len().max(current.len());
    candidate.resize(length, 0);
    current.resize(length, 0);
    candidate > current
}

/// The release described by GitHub's JSON, when it is newer than `current`.
fn newer_release(release: &Value, current: &str) -> Option<Release> {
    let tag = release["tag_name"].as_str()?;
    if release["draft"] == true || release["prerelease"] == true || !is_newer(tag, current) {
        return None;
    }
    let asset = |name: &str| {
        release["assets"].as_array().into_iter().flatten().find_map(|asset| {
            (asset["name"] == name)
                .then(|| asset["browser_download_url"].as_str().map(str::to_owned))
                .flatten()
        })
    };
    Some(Release {
        version: tag.trim_start_matches('v').to_owned(),
        page: release["html_url"].as_str()?.to_owned(),
        disk_image: asset(DISK_IMAGE),
        checksum: asset(&format!("{DISK_IMAGE}.sha256")),
    })
}

/// Downloads `url` with curl, which follows the system's proxy settings.
fn download(url: &str, to: Option<&Path>, seconds: u32) -> Result<Vec<u8>> {
    let mut command = Command::new("/usr/bin/curl");
    command
        .args(["--fail", "--location", "--silent", "--show-error"])
        .args(["--max-time", &seconds.to_string()])
        .args(["--header", "Accept: application/vnd.github+json"])
        .args(["--user-agent", "AlternateXcode"]);
    if let Some(to) = to {
        command.arg("--output").arg(to);
    }
    let output = command.arg(url).output().context("Could not run curl")?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(output.stdout)
}

fn check() -> Result<Option<Release>> {
    let release = serde_json::from_slice(&download(LATEST_RELEASE, None, 20)?)?;
    Ok(newer_release(&release, &current_version()))
}

/// The `.app` bundle this process runs from, if it runs from one.
fn app_bundle() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?.canonicalize().ok()?;
    executable
        .ancestors()
        .find(|path| path.extension().is_some_and(|ext| ext == "app"))
        .map(Path::to_path_buf)
}

fn succeed(command: &mut Command, what: &str) -> Result<Vec<u8>> {
    let output = command.output().with_context(|| format!("Could not {what}"))?;
    if !output.status.success() {
        bail!("Could not {what}: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(output.stdout)
}

fn old_bundle(bundle: &Path) -> PathBuf {
    bundle.with_extension("app.old")
}

/// Replaces `bundle` with the app from the release's disk image. The running
/// process keeps working from the previous bundle, moved aside until exit.
fn install(release: &Release, bundle: &Path) -> Result<()> {
    let url = release
        .disk_image
        .as_deref()
        .with_context(|| format!("The release has no {DISK_IMAGE}"))?;
    let work = tempfile::tempdir()?;
    let image = work.path().join(DISK_IMAGE);
    download(url, Some(&image), 1800)?;

    if let Some(checksum) = &release.checksum {
        let published = String::from_utf8_lossy(&download(checksum, None, 60)?).into_owned();
        let published = published.split_whitespace().next().unwrap_or_default().to_owned();
        let sum = succeed(
            Command::new("/usr/bin/shasum").args(["-a", "256"]).arg(&image),
            "check the download",
        )?;
        let actual = String::from_utf8_lossy(&sum);
        if published.is_empty() || !actual.starts_with(&published) {
            bail!("The download does not match its published checksum");
        }
    }

    let volume = work.path().join("volume");
    succeed(
        Command::new("/usr/bin/hdiutil")
            .args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"])
            .arg(&volume)
            .arg(&image),
        "open the disk image",
    )?;
    let staged = bundle.with_extension("app.update");
    let copied = (|| {
        let app = fs::read_dir(&volume)?
            .flatten()
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))
            .context("The disk image has no app")?;
        let _ = fs::remove_dir_all(&staged);
        succeed(
            Command::new("/usr/bin/ditto").arg(&app).arg(&staged),
            "copy the new version next to the app",
        )
    })();
    let _ = Command::new("/usr/bin/hdiutil").args(["detach", "-force"]).arg(&volume).output();
    copied?;

    let verified = succeed(
        Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&staged),
        "verify the new version",
    );
    if verified.is_err() || !staged.join("Contents/Info.plist").is_file() {
        let _ = fs::remove_dir_all(&staged);
        verified?;
        bail!("The new version is not a complete app");
    }

    let old = old_bundle(bundle);
    let _ = fs::remove_dir_all(&old);
    fs::rename(bundle, &old).context("Could not move the current version aside")?;
    if let Err(error) = fs::rename(&staged, bundle) {
        let _ = fs::rename(&old, bundle);
        let _ = fs::remove_dir_all(&staged);
        return Err(error).context("Could not put the new version in place");
    }
    Ok(())
}

/// Opens `bundle` once this process has ended, and removes the version the
/// update moved aside. If the user cancels quitting, it waits for the next quit.
fn relaunch_after_exit(bundle: &Path) {
    let script = r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; rm -rf "$2"; open "$3""#;
    let _ = Command::new("/bin/sh")
        .args(["-c", script, "sh"])
        .arg(std::process::id().to_string())
        .arg(old_bundle(bundle))
        .arg(bundle)
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[::core::prelude::v1::test]
    fn compares_versions_by_number() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("0.10.0", "0.9.3"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(is_newer("0.1.1", "0.1"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(!is_newer("0.2.0-beta.1", "0.2.0"));
    }

    #[::core::prelude::v1::test]
    fn reads_the_fixed_name_assets_of_a_newer_release() {
        let release = json!({
            "tag_name": "v0.2.0",
            "html_url": "https://example.com/releases/tag/v0.2.0",
            "assets": [
                {"name": "Alternate-Xcode-0.2.0-universal.dmg", "browser_download_url": "https://example.com/versioned.dmg"},
                {"name": "Alternate-Xcode-macOS.dmg", "browser_download_url": "https://example.com/app.dmg"},
                {"name": "Alternate-Xcode-macOS.dmg.sha256", "browser_download_url": "https://example.com/app.dmg.sha256"},
            ],
        });
        let found = newer_release(&release, "0.1.0").unwrap();
        assert_eq!(found.version, "0.2.0");
        assert_eq!(found.disk_image.as_deref(), Some("https://example.com/app.dmg"));
        assert_eq!(found.checksum.as_deref(), Some("https://example.com/app.dmg.sha256"));
        assert_eq!(newer_release(&release, "0.2.0"), None);

        let mut prerelease = release.clone();
        prerelease["prerelease"] = json!(true);
        assert_eq!(newer_release(&prerelease, "0.1.0"), None);
    }

    /// Makes a signed app with `marker` in it and a disk image holding it.
    fn disk_image(folder: &Path, marker: &str) -> PathBuf {
        let app = folder.join("stage/Alternate Xcode.app");
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        fs::create_dir_all(app.join("Contents/Resources")).unwrap();
        fs::write(
            app.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.alternatexcode.update-test</string>
<key>CFBundleExecutable</key><string>app</string>
</dict></plist>"#,
        )
        .unwrap();
        fs::copy("/usr/bin/true", app.join("Contents/MacOS/app")).unwrap();
        fs::write(app.join("Contents/Resources/marker"), marker).unwrap();
        succeed(Command::new("/usr/bin/codesign").args(["--force", "--sign", "-"]).arg(&app), "sign").unwrap();
        let image = folder.join(DISK_IMAGE);
        succeed(
            Command::new("/usr/bin/hdiutil")
                .args(["create", "-quiet", "-fs", "HFS+", "-format", "UDZO", "-srcfolder"])
                .arg(folder.join("stage"))
                .arg(&image),
            "create the image",
        )
        .unwrap();
        image
    }

    #[::core::prelude::v1::test]
    fn installs_a_verified_release_over_the_app_and_rejects_a_bad_checksum() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let image = disk_image(&root, "new");
        let sum = succeed(Command::new("/usr/bin/shasum").args(["-a", "256"]).arg(&image), "sum").unwrap();
        fs::write(root.join("good.sha256"), &sum).unwrap();
        fs::write(root.join("bad.sha256"), format!("{}  {DISK_IMAGE}\n", "0".repeat(64))).unwrap();

        let bundle = root.join("Applications/Alternate Xcode.app");
        fs::create_dir_all(bundle.join("Contents/Resources")).unwrap();
        fs::write(bundle.join("Contents/Resources/marker"), "old").unwrap();
        let release = |checksum: &str| Release {
            version: "9.9.9".into(),
            page: String::new(),
            disk_image: Some(format!("file://{}", image.display())),
            checksum: Some(format!("file://{}", root.join(checksum).display())),
        };

        let error = install(&release("bad.sha256"), &bundle).unwrap_err();
        assert!(error.to_string().contains("checksum"), "{error:#}");
        assert_eq!(fs::read_to_string(bundle.join("Contents/Resources/marker")).unwrap(), "old");

        install(&release("good.sha256"), &bundle).unwrap();
        assert_eq!(fs::read_to_string(bundle.join("Contents/Resources/marker")).unwrap(), "new");
        // The running app keeps its files until it exits.
        assert_eq!(fs::read_to_string(old_bundle(&bundle).join("Contents/Resources/marker")).unwrap(), "old");
        assert!(!bundle.with_extension("app.update").exists());
    }
}
