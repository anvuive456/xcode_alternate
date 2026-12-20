//! Xcode is required: previews, asset catalogs, SourceKit-LSP and iOS Simulator
//! all run Apple's tools through `xcrun`. This finds an installed Xcode, uses it
//! even when `xcode-select` points at the Command Line Tools, and reports what
//! the user must do when Xcode is missing or not set up yet.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// The Mac App Store page of Xcode.
pub const APP_STORE_URL: &str = "macappstore://apps.apple.com/app/id497799835";

#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// No Xcode app was found.
    Missing,
    /// Xcode is installed but this process does not use it, e.g. it was installed
    /// after launch; a restart picks it up.
    RestartNeeded,
    /// Xcode is installed but its license or first-launch components are pending.
    NeedsSetup { app: PathBuf },
}

/// `…/Xcode.app` for a developer directory inside an Xcode bundle.
fn app_of(developer: &Path) -> Option<PathBuf> {
    let app = developer.parent()?.parent()?;
    (developer.ends_with("Contents/Developer")
        && app.extension().is_some_and(|ext| ext == "app"))
    .then(|| app.to_path_buf())
}

fn selected_developer_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("DEVELOPER_DIR") {
        return Some(PathBuf::from(dir));
    }
    let output = Command::new("/usr/bin/xcode-select").arg("-p").output().ok()?;
    let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (output.status.success() && !path.is_empty()).then(|| PathBuf::from(path))
}

/// Installed Xcode apps, the standard location first.
fn installed_apps() -> Vec<PathBuf> {
    let mut apps = vec![PathBuf::from("/Applications/Xcode.app")];
    if let Ok(output) = Command::new("/usr/bin/mdfind")
        .arg("kMDItemCFBundleIdentifier == com.apple.dt.Xcode")
        .output()
    {
        apps.extend(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(PathBuf::from),
        );
    }
    apps.dedup();
    apps.into_iter()
        .filter(|app| app.join("Contents/Developer/usr/bin/xcodebuild").is_file())
        .collect()
}

/// The developer directory of the Xcode the app uses.
pub fn developer_dir() -> Option<PathBuf> {
    selected_developer_dir().filter(|dir| app_of(dir).is_some_and(|app| app.exists()))
}

/// Points `xcrun` at an installed Xcode when `xcode-select` chose the Command
/// Line Tools, which lack the iOS SDK, actool and simctl. Call first in `main`,
/// before any thread starts.
pub fn use_installed_xcode() {
    if developer_dir().is_some() || std::env::var_os("DEVELOPER_DIR").is_some() {
        return;
    }
    if let Some(app) = installed_apps().into_iter().next() {
        // SAFETY: called at the start of `main`, before other threads exist.
        unsafe { std::env::set_var("DEVELOPER_DIR", app.join("Contents/Developer")) };
    }
}

/// What keeps Xcode from working, if anything. Runs `xcodebuild`, so call it
/// off the main thread.
pub fn check() -> Option<Problem> {
    let Some(developer) = developer_dir() else {
        return Some(if installed_apps().is_empty() {
            Problem::Missing
        } else {
            Problem::RestartNeeded
        });
    };
    let app = app_of(&developer)?;
    let xcodebuild = developer.join("usr/bin/xcodebuild");
    let succeeds = |arguments: &[&str]| {
        Command::new(&xcodebuild)
            .args(arguments)
            .env("DEVELOPER_DIR", &developer)
            .output()
            .is_ok_and(|output| output.status.success())
    };
    if !succeeds(&["-license", "check"]) || !succeeds(&["-checkFirstLaunchStatus"]) {
        return Some(Problem::NeedsSetup { app });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_xcode_developer_directories() {
        assert_eq!(
            app_of(Path::new("/Applications/Xcode-beta.app/Contents/Developer")),
            Some(PathBuf::from("/Applications/Xcode-beta.app"))
        );
        assert_eq!(app_of(Path::new("/Library/Developer/CommandLineTools")), None);
    }
}
