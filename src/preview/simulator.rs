//! iOS Simulator devices through `xcrun simctl`.

use super::{IOS_BUNDLE_ID, Layout, run};
use std::{
    io,
    path::Path,
    process::Command,
    sync::Mutex,
    time::Duration,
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

/// Boots the device if needed, shows Simulator, installs the app and launches it.
pub fn launch(
    udid: &str,
    app: &Path,
    settings: &Launch,
    work: &Path,
    output: &mut String,
) -> io::Result<()> {
    let timeout = Duration::from_secs(180);
    let booted = devices()
        .iter()
        .any(|device| device.udid == udid && device.booted);
    if !booted {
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
    }
    apply_settings(udid, settings, work, output);
    run(
        Command::new("xcrun").args(["simctl", "install", udid]).arg(app),
        work,
        output,
        timeout,
    )?;
    let _ = Command::new("xcrun")
        .args(["simctl", "terminate", udid, IOS_BUNDLE_ID])
        .output();
    run(
        Command::new("xcrun")
            .args(["simctl", "launch", udid, IOS_BUNDLE_ID])
            .arg("-AlternatePreviewLayout")
            .arg(layout_argument(settings.layout)),
        work,
        output,
        timeout,
    )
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
        let result = launch(
            &device.udid,
            artifact.app.as_ref().unwrap(),
            &settings,
            artifact.directory(),
            &mut output,
        );
        assert!(result.is_ok(), "{result:?}\n{output}");
        let running = Command::new("xcrun")
            .args(["simctl", "spawn", &device.udid, "launchctl", "list"])
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&running.stdout).contains(IOS_BUNDLE_ID),
            "{output}"
        );
    }
}
