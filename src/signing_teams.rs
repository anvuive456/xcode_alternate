//! Discover team IDs and display names from locally installed provisioning profiles.
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

pub fn installed() -> BTreeMap<String, String> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return BTreeMap::new();
    };
    let directories = [
        home.join("Library/Developer/Xcode/UserData/Provisioning Profiles"),
        home.join("Library/MobileDevice/Provisioning Profiles"),
    ];
    let mut teams = BTreeMap::new();
    for directory in directories {
        let Ok(profiles) = fs::read_dir(directory) else {
            continue;
        };
        for entry in profiles.flatten() {
            let path = entry.path();
            if !path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| matches!(ext, "mobileprovision" | "provisionprofile"))
            {
                continue;
            }
            let Ok(profile) = Command::new("/usr/bin/security")
                .args(["cms", "-D", "-i"])
                .arg(path)
                .output()
            else {
                continue;
            };
            if !profile.status.success() {
                continue;
            }
            if let Some(id) = field(&profile.stdout, "TeamIdentifier.0") {
                let name = field(&profile.stdout, "TeamName").unwrap_or_default();
                teams
                    .entry(id)
                    .and_modify(|existing: &mut String| {
                        if existing.is_empty() {
                            *existing = name.clone();
                        }
                    })
                    .or_insert(name);
            }
        }
    }
    teams
}

fn field(profile: &[u8], key: &str) -> Option<String> {
    let mut command = Command::new("/usr/bin/plutil")
        .args(["-extract", key, "raw", "-expect", "string", "-o", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let written = command.stdin.take()?.write_all(profile);
    let output = command.wait_with_output().ok()?;
    written.ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}
