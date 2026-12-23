//! Build settings for SourceKit-LSP in projects it cannot read itself.
//!
//! SourceKit-LSP understands Swift packages, build servers and compilation
//! databases, but not `.xcodeproj` files. Without settings every file is its
//! own module, so a type declared in a sibling file is "not in scope". For
//! Xcode and plain-folder targets this writes a `compile_commands.json` listing
//! the whole target into the cache folder and points SourceKit-LSP at it.

use crate::preview::target::{self, Kind, Platform, Target};
use serde_json::json;
use std::{
    collections::HashMap,
    fs,
    path::{Component, Path, PathBuf},
    process::Command,
    sync::{LazyLock, Mutex},
};

/// The workspace root to open and extra `sourcekit-lsp` arguments.
#[derive(PartialEq)]
pub struct Settings {
    pub root: PathBuf,
    pub arguments: Vec<String>,
    /// Shown in the status bar, e.g. "Xcode target PocketTasks (iOS)".
    pub description: Option<String>,
    /// The compiler arguments written for the target. SourceKit-LSP reads
    /// them once, so a session is out of date when they change.
    pub compile: Vec<String>,
}

/// Settings for `file`, given the root SourceKit-LSP would pick by itself.
pub fn for_file(file: &Path, default_root: PathBuf, has_build_system: bool) -> Settings {
    let plain = Settings {
        root: default_root.clone(),
        arguments: Vec::new(),
        description: None,
        compile: Vec::new(),
    };
    if has_build_system {
        return plain;
    }
    let target = target::resolve(file);
    if target.kind == Kind::Package {
        return plain;
    }
    let root = match target.kind {
        Kind::Xcode => file
            .ancestors()
            .skip(1)
            .find(|dir| has_xcodeproj(dir))
            .map(Path::to_path_buf)
            .unwrap_or(default_root),
        _ => default_root,
    };
    // Packages and dependency targets are importable once a preview or
    // `prepare_dependencies` has built them; this only looks.
    let imports = crate::preview::dependency_imports(file, false)
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .map(|flag| flag.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let Some(compile) =
        sdk_path(target.platform).map(|sdk| arguments(file, &target, &sdk, &imports))
    else {
        return plain;
    };
    match write_database(&root, &target.name, &compile) {
        Some(database) => Settings {
            arguments: vec![
                "--compilation-db-search-path".into(),
                // SourceKit-LSP only honours search paths relative to the root.
                relative_path(&root, &database).to_string_lossy().into_owned(),
            ],
            description: Some(target.describe()),
            root,
            compile,
        },
        None => plain,
    }
}

fn has_xcodeproj(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.path().extension().is_some_and(|ext| ext == "xcodeproj"))
    })
}

/// Builds the Swift packages and dependency targets of `file`'s target for
/// SourceKit-LSP, unless they are built already. Returns whether the target
/// has any; a running session may then be out of date. Slow the first time;
/// call it off the main thread.
pub fn prepare_dependencies(file: &Path) -> std::io::Result<bool> {
    if !crate::preview::has_dependencies(file) {
        return Ok(false);
    }
    crate::preview::dependency_imports(file, true).map(|_| true)
}

/// The compiler arguments shared by every file of the target. `imports` are
/// the search paths of its packages and dependency targets, when built.
pub fn arguments(file: &Path, target: &Target, sdk: &str, imports: &[String]) -> Vec<String> {
    let module = target
        .name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect::<String>();
    let triple = match target.platform {
        Platform::Ios => format!(
            "{}-apple-ios{}-simulator",
            std::env::consts::ARCH,
            // Dependencies are built for this version; importing them from
            // an older one is an error.
            if target.packages.is_some() || !target.modules.is_empty() {
                crate::preview::dependency_deployment(target)
            } else {
                target.deployment.clone().unwrap_or_else(|| "17.0".into())
            }
        ),
        Platform::Mac => format!(
            "{}-apple-macos{}",
            std::env::consts::ARCH,
            target.deployment.as_deref().unwrap_or("14.0")
        ),
    };
    let mut sources = target.sources.clone();
    if !sources.iter().any(|source| source == file) {
        sources.push(file.to_path_buf());
    }
    let mut arguments = vec![
        "swiftc".to_owned(),
        "-module-name".into(),
        if module.is_empty() { "App".into() } else { module },
        "-sdk".into(),
        sdk.into(),
        "-target".into(),
        triple,
    ];
    // Without main.swift, @main marks the entry point and no file is a script.
    if !sources
        .iter()
        .any(|source| source.file_name().is_some_and(|name| name == "main.swift"))
    {
        arguments.push("-parse-as-library".into());
    }
    arguments.extend(target.swift_flags.iter().cloned());
    arguments.extend(imports.iter().cloned());
    arguments.extend(sources.iter().map(|path| path.to_string_lossy().into_owned()));
    arguments
}

fn write_database(root: &Path, target: &str, arguments: &[String]) -> Option<PathBuf> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let entries = arguments
        .iter()
        .skip_while(|argument| !argument.ends_with(".swift"))
        .map(|source| json!({"directory": root, "file": source, "arguments": arguments}))
        .collect::<Vec<_>>();
    let mut hasher = DefaultHasher::new();
    (root, target).hash(&mut hasher);
    let directory = PathBuf::from(std::env::var_os("HOME")?)
        .join("Library/Caches/Alternate Xcode/sourcekit")
        .join(format!("{:016x}", hasher.finish()));
    fs::create_dir_all(&directory).ok()?;
    fs::write(
        directory.join("compile_commands.json"),
        serde_json::to_vec_pretty(&entries).ok()?,
    )
    .ok()?;
    Some(directory)
}

static SDKS: LazyLock<Mutex<HashMap<&'static str, Option<String>>>> =
    LazyLock::new(Default::default);

fn sdk_path(platform: Platform) -> Option<String> {
    let sdk = match platform {
        Platform::Ios => "iphonesimulator",
        Platform::Mac => "macosx",
    };
    let mut cache = SDKS.lock().ok()?;
    cache
        .entry(sdk)
        .or_insert_with(|| {
            Command::new("xcrun")
                .args(["--sdk", sdk, "--show-sdk-path"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
                .filter(|path| !path.is_empty())
        })
        .clone()
}

/// `to` expressed relative to `from`, using `..` where needed.
pub fn relative_path(from: &Path, to: &Path) -> PathBuf {
    let from = from.canonicalize().unwrap_or_else(|_| from.to_path_buf());
    let to = to.canonicalize().unwrap_or_else(|_| to.to_path_buf());
    let from = from.components().collect::<Vec<Component>>();
    let to = to.components().collect::<Vec<Component>>();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut path = PathBuf::new();
    for _ in common..from.len() {
        path.push("..");
    }
    for component in &to[common..] {
        path.push(component);
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_climb_to_common_ancestor() {
        assert_eq!(
            relative_path(Path::new("/a/b/c"), Path::new("/a/x/y")),
            PathBuf::from("../../x/y")
        );
        assert_eq!(relative_path(Path::new("/a"), Path::new("/a/b")), PathBuf::from("b"));
    }

    #[test]
    fn settings_change_when_a_file_joins_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let app = root.join("App");
        fs::create_dir_all(&app).unwrap();
        let view = app.join("Home.swift");
        fs::write(&view, "").unwrap();
        let project = root.join("App.xcodeproj");
        fs::create_dir(&project).unwrap();
        fs::write(
            project.join("project.pbxproj"),
            r#"{ objects = {
  P = { isa = PBXProject; mainGroup = G; targets = ( T ); };
  G = { isa = PBXGroup; children = ( S ); sourceTree = "<group>"; };
  S = { isa = PBXFileSystemSynchronizedRootGroup; path = App; sourceTree = "<group>"; };
  T = { isa = PBXNativeTarget; name = App; fileSystemSynchronizedGroups = ( S ); buildPhases = ( ); };
}; rootObject = P; }"#,
        )
        .unwrap();
        let before = for_file(&view, app.clone(), false);
        assert!(before == for_file(&view, app.clone(), false));

        let model = app.join("HomeViewModel.swift");
        fs::write(&model, "").unwrap();
        let after = for_file(&view, app, false);
        assert!(before != after);
        assert!(after.compile.contains(&model.to_string_lossy().into_owned()));
    }

    #[test]
    fn example_ios_target_lists_every_file_for_sourcekit() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples/iOS/PocketTasks/PocketTasksApp.swift");
        let target = target::resolve(&file);
        let arguments = arguments(&file, &target, "/SDK", &[]);
        assert!(arguments.windows(2).any(|pair| pair == ["-module-name", "PocketTasks"]));
        assert!(arguments.iter().any(|arg| arg.ends_with("-apple-ios17.0-simulator")));
        assert!(arguments.contains(&"-parse-as-library".to_owned()));
        assert!(arguments.iter().any(|arg| arg.ends_with("ContentView.swift")));
        assert!(arguments.iter().any(|arg| arg.ends_with("PocketTasksApp.swift")));
    }
}
