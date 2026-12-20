//! iOS Simulator devices through `xcrun simctl`.

use super::{COMPILE_TIMEOUT, IOS_BUNDLE_ID, Layout, ios_info_plist, run};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::{LazyLock, Mutex},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub udid: String,
    pub name: String,
    pub runtime: String,
    pub booted: bool,
}

/// Dynamic Type sizes accepted by `simctl ui <device> content_size`.
pub const CONTENT_SIZES: &[(&str, &str)] = &[
    ("extra-small", "Extra Small"),
    ("small", "Small"),
    ("medium", "Medium"),
    ("large", "Large (Default)"),
    ("extra-large", "Extra Large"),
    ("extra-extra-large", "XX Large"),
    ("extra-extra-extra-large", "XXX Large"),
    ("accessibility-medium", "Accessibility Medium"),
    ("accessibility-large", "Accessibility Large"),
    ("accessibility-extra-large", "Accessibility XL"),
    ("accessibility-extra-extra-large", "Accessibility XXL"),
    ("accessibility-extra-extra-extra-large", "Accessibility XXXL"),
];

/// Settings applied to the simulator before launching the preview.
#[derive(Clone, Debug, PartialEq)]
pub struct Launch {
    pub dark: bool,
    pub content_size: &'static str,
    pub layout: Layout,
}

static DEVICES: Mutex<Vec<Device>> = Mutex::new(Vec::new());

/// The device list from the last [`refresh`].
pub fn devices() -> Vec<Device> {
    DEVICES.lock().map(|list| list.clone()).unwrap_or_default()
}

/// Reloads available iOS devices. Blocks; call off the main thread.
pub fn refresh() -> io::Result<Vec<Device>> {
    let output = Command::new("xcrun")
        .args(["simctl", "list", "devices", "available", "-j"])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    let json: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(io::Error::other)?;
    let list = parse_devices(&json);
    if let Ok(mut devices) = DEVICES.lock() {
        *devices = list.clone();
    }
    Ok(list)
}

pub fn parse_devices(json: &serde_json::Value) -> Vec<Device> {
    let mut list = Vec::new();
    let Some(runtimes) = json["devices"].as_object() else {
        return list;
    };
    let mut runtimes = runtimes.iter().collect::<Vec<_>>();
    // Newest runtime first: "com.apple.CoreSimulator.SimRuntime.iOS-26-5".
    runtimes.sort_by_key(|(key, _)| std::cmp::Reverse(runtime_version(key)));
    for (key, devices) in runtimes {
        let Some(version) = key.rsplit('.').next().and_then(|tail| tail.strip_prefix("iOS-")) else {
            continue;
        };
        let runtime = format!("iOS {}", version.replace('-', "."));
        for device in devices.as_array().into_iter().flatten() {
            if device["isAvailable"] == false {
                continue;
            }
            let (Some(udid), Some(name)) = (device["udid"].as_str(), device["name"].as_str()) else {
                continue;
            };
            list.push(Device {
                udid: udid.into(),
                name: name.into(),
                runtime: runtime.clone(),
                booted: device["state"] == "Booted",
            });
        }
    }
    list
}

fn runtime_version(key: &str) -> Vec<u32> {
    key.rsplit('.')
        .next()
        .and_then(|tail| tail.strip_prefix("iOS-"))
        .map(|version| version.split('-').map(|part| part.parse().unwrap_or(0)).collect())
        .unwrap_or_default()
}

fn layout_argument(layout: Layout) -> String {
    match layout {
        Layout::Default => "default".into(),
        Layout::SizeThatFits => "fit".into(),
        Layout::Fixed(width, height) => format!("fixed:{width}x{height}"),
    }
}

const HOST_SOURCE: &str = include_str!("../../swift/helpers/ios_preview_host.swift");
const HOST_DEPLOYMENT: &str = "17.0";
/// Memory use of the preview app above which it is restarted.
const MEMORY_LIMIT: u64 = 350 * 1024 * 1024;

fn host_hash() -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    (HOST_SOURCE, HOST_DEPLOYMENT, ios_info_plist(HOST_DEPLOYMENT)).hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

static HOST_LOCK: Mutex<()> = Mutex::new(());

/// The persistent preview app, built once per version of its source.
fn host_app(output: &mut String) -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?;
    let app = PathBuf::from(home)
        .join("Library/Caches/Alternate Xcode")
        .join(format!("PreviewHost-iOS-{}.app", host_hash()));
    let _guard = HOST_LOCK.lock();
    if app.join("AlternatePreview").is_file() {
        return Ok(app);
    }
    output.push_str("Building the iOS preview app (first run only)…\n");
    let work = tempfile::tempdir()?;
    let staging = work.path().join("AlternatePreview.app");
    fs::create_dir(&staging)?;
    fs::write(work.path().join("main.swift"), HOST_SOURCE)?;
    let triple = format!("{}-apple-ios{HOST_DEPLOYMENT}-simulator", std::env::consts::ARCH);
    run(
        Command::new("xcrun")
            .args(["--sdk", "iphonesimulator", "swiftc", "-O", "-parse-as-library"])
            .args(["-target", &triple, "-module-name", "AlternatePreview", "main.swift"])
            .arg("-o")
            .arg(staging.join("AlternatePreview")),
        work.path(),
        output,
        COMPILE_TIMEOUT,
    )?;
    fs::write(staging.join("Info.plist"), ios_info_plist(HOST_DEPLOYMENT))?;
    run(
        Command::new("codesign")
            .args(["--force", "--sign", "-", "--timestamp=none"])
            .arg(&staging),
        work.path(),
        output,
        COMPILE_TIMEOUT,
    )?;
    fs::create_dir_all(app.parent().expect("cache folder"))?;
    let _ = fs::remove_dir_all(&app);
    fs::rename(&staging, &app)?;
    Ok(app)
}

/// Container paths per device and kind; `simctl get_app_container` takes ~100 ms.
static CONTAINERS: LazyLock<Mutex<HashMap<(String, String), PathBuf>>> =
    LazyLock::new(Default::default);

fn container(udid: &str, kind: &str) -> Option<PathBuf> {
    let key = (udid.to_owned(), kind.to_owned());
    if let Some(path) = CONTAINERS.lock().ok()?.get(&key).filter(|path| path.is_dir()) {
        return Some(path.clone());
    }
    let path = lookup_container(udid, kind)?;
    CONTAINERS.lock().ok()?.insert(key, path.clone());
    Some(path)
}

fn forget_containers(udid: &str) {
    if let Ok(mut containers) = CONTAINERS.lock() {
        containers.retain(|(device, _), _| device != udid);
    }
}

fn lookup_container(udid: &str, kind: &str) -> Option<PathBuf> {
    let output = Command::new("xcrun")
        .args(["simctl", "get_app_container", udid, IOS_BUNDLE_ID, kind])
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    (output.status.success() && path.is_dir()).then_some(path)
}

fn boot(udid: &str, work: &Path, output: &mut String) -> io::Result<()> {
    let booted = devices()
        .iter()
        .any(|device| device.udid == udid && device.booted);
    if booted {
        return Ok(());
    }
    let timeout = Duration::from_secs(180);
    // Fails harmlessly when the device is already booted.
    let _ = run(
        Command::new("xcrun").args(["simctl", "boot", udid]),
        work,
        output,
        timeout,
    );
    run(
        Command::new("xcrun").args(["simctl", "bootstatus", udid, "-b"]),
        work,
        output,
        timeout,
    )?;
    let _ = refresh();
    Ok(())
}

/// Settings last applied per device, to skip unchanged `simctl ui` calls.
static APPLIED: LazyLock<Mutex<HashMap<String, (bool, &'static str)>>> =
    LazyLock::new(Default::default);

fn hash_folder(folder: &Path) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    let mut pending = vec![folder.to_path_buf()];
    let mut files = Vec::new();
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    for file in files {
        file.strip_prefix(folder).unwrap_or(&file).hash(&mut hasher);
        fs::read(&file).unwrap_or_default().hash(&mut hasher);
    }
    hasher.finish()
}

fn copy_into(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            fs::create_dir_all(&target)?;
            copy_into(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Waits for the preview app to report on `name`. `None` means no answer.
fn wait_for_status(folder: &Path, name: &str, timeout: Duration) -> Option<Result<(), String>> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Ok(status) = fs::read_to_string(folder.join("status")) {
            if status == format!("loaded {name}") {
                return Some(Ok(()));
            }
            if let Some(reason) = status.strip_prefix(&format!("failed {name}: ")) {
                return Some(Err(reason.to_owned()));
            }
        }
        thread::sleep(Duration::from_millis(15));
    }
    None
}

/// Shows a preview library in the persistent preview app: boots the device and
/// installs the app when needed, then swaps the library in without a relaunch.
pub fn present(
    udid: &str,
    library: &Path,
    support: &[PathBuf],
    resources: Option<&Path>,
    settings: &Launch,
    work: &Path,
    output: &mut String,
) -> io::Result<()> {
    boot(udid, work, output)?;
    let hash = host_hash();
    let installed = container(udid, "data").is_some_and(|data| {
        fs::read_to_string(data.join("Library/Preview/host")).is_ok_and(|marker| marker == hash)
    });
    let mut relaunch = false;
    if !installed {
        let app = host_app(output)?;
        let _ = Command::new("xcrun")
            .args(["simctl", "terminate", udid, IOS_BUNDLE_ID])
            .output();
        run(
            Command::new("xcrun").args(["simctl", "install", udid]).arg(&app),
            work,
            output,
            Duration::from_secs(120),
        )?;
        forget_containers(udid);
        relaunch = true;
    }
    let data = container(udid, "data")
        .ok_or_else(|| io::Error::other("The preview app is not installed on the simulator"))?;
    let folder = data.join("Library/Preview");
    fs::create_dir_all(&folder)?;
    fs::write(folder.join("host"), &hash)?;

    // Resources live in the app bundle (Bundle.main); a change needs a relaunch.
    let resource_hash = resources.map(hash_folder).unwrap_or(0).to_string();
    let previous = fs::read_to_string(folder.join("resources")).unwrap_or_default();
    if previous != resource_hash || relaunch {
        if let (Some(resources), Some(app)) = (resources, container(udid, "app")) {
            copy_into(resources, &app)?;
        }
        fs::write(folder.join("resources"), &resource_hash)?;
        if previous != resource_hash && !relaunch {
            let _ = Command::new("xcrun")
                .args(["simctl", "terminate", udid, IOS_BUNDLE_ID])
                .output();
            relaunch = true;
        }
    }

    // Swift libraries stay loaded after dlclose, so each swap keeps its
    // build in memory (about 0.4 MB). Past the limit, restart the app; the
    // new process loads only the latest build.
    let memory = fs::read_to_string(folder.join("memory"))
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok());
    if !relaunch && memory.is_some_and(|bytes| bytes > MEMORY_LIMIT) {
        let _ = Command::new("xcrun")
            .args(["simctl", "terminate", udid, IOS_BUNDLE_ID])
            .output();
        let _ = fs::remove_file(folder.join("memory"));
        output.push_str("Restarted the preview app to free memory held by earlier builds.\n");
        relaunch = true;
    }

    let state = (settings.dark, settings.content_size);
    let unchanged = APPLIED
        .lock()
        .ok()
        .is_some_and(|applied| applied.get(udid) == Some(&state));
    if !unchanged {
        apply_settings(udid, settings, work, output);
        if let Ok(mut applied) = APPLIED.lock() {
            applied.insert(udid.to_owned(), state);
        }
    }

    // A fresh name per build: dlopen caches by path.
    let name = format!(
        "preview-{}.dylib",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|time| time.as_nanos())
            .unwrap_or_default()
    );
    // Libraries the preview links against (the target module) sit beside it.
    for dependency in support {
        if let Some(file) = dependency.file_name()
            && !folder.join(file).exists()
        {
            fs::copy(dependency, folder.join(file))?;
        }
    }
    fs::copy(library, folder.join(&name))?;
    // Keep the few most recent previews; older ones are no longer needed.
    let mut old = fs::read_dir(&folder)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|file| file.to_string_lossy().starts_with("preview-"))
        })
        .filter(|path| path.file_name().is_some_and(|file| file != name.as_str()))
        .collect::<Vec<_>>();
    old.sort();
    for path in old.iter().rev().skip(2) {
        let _ = fs::remove_file(path);
    }
    let temporary = folder.join("current.tmp");
    fs::write(&temporary, format!("{name}\n{}\n", layout_argument(settings.layout)))?;
    fs::rename(&temporary, folder.join("current"))?;

    let report = |result: Result<(), String>| {
        result.map_err(|reason| io::Error::other(format!("The preview could not load: {reason}")))
    };
    if !relaunch && let Some(result) = wait_for_status(&folder, &name, Duration::from_millis(1500)) {
        return report(result);
    }
    // Not running (first use, after a crash or a resource change): launch it.
    run(
        Command::new("xcrun").args(["simctl", "launch", udid, IOS_BUNDLE_ID]),
        work,
        output,
        Duration::from_secs(60),
    )?;
    match wait_for_status(&folder, &name, Duration::from_secs(10)) {
        Some(result) => report(result),
        None => Err(io::Error::other(
            "The preview app did not respond; it may have crashed. See the simulator log.",
        )),
    }
}

/// Applies appearance and Dynamic Type to a booted device.
pub fn apply_settings(udid: &str, settings: &Launch, work: &Path, output: &mut String) {
    let timeout = Duration::from_secs(30);
    let appearance = if settings.dark { "dark" } else { "light" };
    let _ = run(
        Command::new("xcrun").args(["simctl", "ui", udid, "appearance", appearance]),
        work,
        output,
        timeout,
    );
    let _ = run(
        Command::new("xcrun").args(["simctl", "ui", udid, "content_size", settings.content_size]),
        work,
        output,
        timeout,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_simctl_devices_newest_runtime_first() {
        let json = serde_json::json!({"devices": {
            "com.apple.CoreSimulator.SimRuntime.iOS-17-5": [
                {"udid": "A", "name": "iPhone 15", "state": "Shutdown", "isAvailable": true}
            ],
            "com.apple.CoreSimulator.SimRuntime.watchOS-11-0": [
                {"udid": "W", "name": "Watch", "state": "Shutdown", "isAvailable": true}
            ],
            "com.apple.CoreSimulator.SimRuntime.iOS-26-5": [
                {"udid": "B", "name": "iPhone 17e", "state": "Booted", "isAvailable": true},
                {"udid": "C", "name": "Broken", "state": "Shutdown", "isAvailable": false}
            ]
        }});
        let devices = parse_devices(&json);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].name, "iPhone 17e");
        assert_eq!(devices[0].runtime, "iOS 26.5");
        assert!(devices[0].booted);
        assert_eq!(devices[1].udid, "A");
    }
}

#[cfg(test)]
mod device_tests {
    use super::*;
    use crate::preview::{Destination, Request, build};

    /// Boots a real simulator; run with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn launches_example_on_first_simulator() {
        let device = refresh().unwrap().into_iter().next().expect("no iOS simulator");
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples/iOS/PocketTasks/ContentView.swift");
        let built = build(&Request {
            source: std::fs::read_to_string(&file).unwrap(),
            file: file.clone(),
            index: 0,
            overrides: Default::default(),
            destination: Destination::Simulator {
                udid: device.udid.clone(),
                name: device.name.clone(),
            },
        });
        let artifact = built.artifact.expect(&built.output);
        let mut output = String::new();
        let settings = Launch {
            dark: true,
            content_size: "accessibility-large",
            layout: Layout::Default,
        };
        let started = Instant::now();
        let result = present(
            &device.udid,
            &artifact.library,
            &artifact.support,
            artifact.resources.as_deref(),
            &settings,
            artifact.directory(),
            &mut output,
        );
        assert!(result.is_ok(), "{result:?}\n{output}");
        println!("first present: {:.2}s", started.elapsed().as_secs_f64());
        // Later builds swap the library in the running app.
        for round in 0..3 {
            let started = Instant::now();
            let built = build(&Request {
                source: std::fs::read_to_string(&file).unwrap(),
                file: file.clone(),
                index: 0,
                overrides: Default::default(),
                destination: Destination::Simulator {
                    udid: device.udid.clone(),
                    name: device.name.clone(),
                },
            });
            let artifact = built.artifact.expect(&built.output);
            let compiled = started.elapsed();
            let result = present(
                &device.udid,
                &artifact.library,
                &artifact.support,
                artifact.resources.as_deref(),
                &settings,
                artifact.directory(),
                &mut output,
            );
            assert!(result.is_ok(), "{result:?}\n{output}");
            println!(
                "round {round}: compile {:.2}s, swap {:.2}s",
                compiled.as_secs_f64(),
                (started.elapsed() - compiled).as_secs_f64()
            );
        }
    }
}
