//! Finds the build target of a Swift file: its sources, resources, platform
//! and compiler flags, from `project.pbxproj`, `Package.swift` or, failing
//! those, the folder layout.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{LazyLock, Mutex},
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Mac,
    Ios,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Xcode,
    Package,
    Folder,
}

/// A Swift package target that imports other modules or owns resources.
/// Those are built by `swift build` before the preview compiles.
#[derive(Clone, Debug, PartialEq)]
pub struct PackageBuild {
    pub root: PathBuf,
    pub target: String,
    /// Targets of the root package that must not be linked into a preview.
    pub excluded: Vec<String>,
}

/// Swift packages an Xcode target links, written as the lines of a package
/// manifest. SwiftPM builds them before the preview compiles.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct XcodePackages {
    /// Package dependencies, such as `.package(path: "/Kit")`.
    pub packages: Vec<String>,
    /// Product dependencies, such as `.product(name: "Kit", package: "Kit")`.
    pub products: Vec<String>,
    /// Folders of local packages, watched for edits.
    pub local: Vec<PathBuf>,
    /// The versions Xcode resolved, when it has.
    pub resolved: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub name: String,
    pub kind: Kind,
    pub platform: Platform,
    /// Folder used to describe the target and to watch for related edits.
    pub directory: PathBuf,
    pub sources: Vec<PathBuf>,
    pub resources: Vec<PathBuf>,
    pub swift_flags: Vec<String>,
    /// Deployment target such as `17.0`.
    pub deployment: Option<String>,
    pub package: Option<PackageBuild>,
    /// The name other targets import this one by.
    pub module_name: String,
    /// Swift packages of an Xcode target.
    pub packages: Option<XcodePackages>,
    /// Targets of the same project this one depends on, such as a framework.
    pub modules: Vec<Target>,
}

/// A target or product name as a Swift module name.
pub fn module_name(name: &str) -> String {
    let name = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect::<String>();
    if name.is_empty() { "App".into() } else { name }
}

impl Target {
    pub fn contains(&self, path: &Path) -> bool {
        self.sources.iter().any(|source| source == path)
    }

    pub fn describe(&self) -> String {
        let kind = match self.kind {
            Kind::Xcode => "Xcode target",
            Kind::Package => "Swift package target",
            Kind::Folder => "folder",
        };
        let platform = match self.platform {
            Platform::Mac => "macOS",
            Platform::Ios => "iOS",
        };
        format!("{kind} {} ({platform})", self.name)
    }
}

/// Resolves the target of `file`. Results are cached until the project file changes.
pub fn resolve(file: &Path) -> Target {
    for ancestor in file.ancestors().skip(1) {
        if ancestor.join("Package.swift").is_file()
            && let Some(target) = package_target(ancestor, file)
        {
            return target;
        }
        if let Ok(entries) = fs::read_dir(ancestor) {
            let mut projects = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "xcodeproj"))
                .collect::<Vec<_>>();
            projects.sort();
            for project in projects {
                if let Some(target) = xcode_target(&project, file) {
                    return target;
                }
            }
            if ancestor.join(".git").exists() {
                break;
            }
        }
    }
    folder_target(file)
}

/// Folder fallback: Swift files beside `file` (recursively inside a group
/// folder next to an `.xcodeproj`).
pub fn folder_target(file: &Path) -> Target {
    let directory = file.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut sources = Vec::new();
    if !directory.as_os_str().is_empty() {
        collect(&directory, &mut sources, false, &|path| {
            path.extension().is_some_and(|ext| ext == "swift")
        });
    }
    if !sources.iter().any(|source| source == file) && file.is_absolute() {
        sources.push(file.to_path_buf());
    }
    let name = directory
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Preview".into());
    Target {
        module_name: module_name(&name),
        packages: None,
        modules: Vec::new(),
        name,
        kind: Kind::Folder,
        platform: Platform::Mac,
        directory,
        sources,
        resources: Vec::new(),
        swift_flags: Vec::new(),
        deployment: None,
        package: None,
    }
}

fn collect(
    directory: &Path,
    found: &mut Vec<PathBuf>,
    recursive: bool,
    keep: &dyn Fn(&Path) -> bool,
) {
    const LIMIT: usize = 2000;
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut entries = entries.flatten().collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if found.len() >= LIMIT {
            return;
        }
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if keep(&path) {
            found.push(path);
        } else if kind.is_dir() && recursive && is_source_folder(&name) {
            collect(&path, found, recursive, keep);
        }
    }
}

fn is_source_folder(name: &str) -> bool {
    !name.contains('.') && !matches!(name, "build" | "DerivedData")
}

/// `directory` and the folders below it that a recursive `collect` reads.
/// Their modification times change when a file is added, removed or renamed.
fn source_folders(directory: &Path, found: &mut Vec<PathBuf>) {
    found.push(directory.to_path_buf());
    for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
        if found.len() >= 2000 {
            return;
        }
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && is_source_folder(&entry.file_name().to_string_lossy())
        {
            source_folders(&entry.path(), found);
        }
    }
}

fn mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|meta| meta.modified()).ok()
}

// ---------------------------------------------------------------------------
// OpenStep property lists (project.pbxproj)

#[derive(Clone, Debug, PartialEq)]
pub enum Plist {
    String(String),
    Array(Vec<Plist>),
    Dict(HashMap<String, Plist>),
}

impl Plist {
    fn get(&self, key: &str) -> Option<&Plist> {
        match self {
            Plist::Dict(map) => map.get(key),
            _ => None,
        }
    }

    fn str(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Plist::String(text) => Some(text),
            _ => None,
        }
    }

    fn list(&self, key: &str) -> Vec<&str> {
        match self.get(key) {
            Some(Plist::Array(items)) => items
                .iter()
                .filter_map(|item| match item {
                    Plist::String(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect(),
            Some(Plist::String(text)) => text.split_whitespace().collect(),
            _ => Vec::new(),
        }
    }
}

pub fn parse_plist(text: &str) -> Option<Plist> {
    let mut parser = PlistParser {
        bytes: text.as_bytes(),
        text,
        at: 0,
    };
    parser.value()
}

/// Locate an existing value without rewriting the surrounding OpenStep file.
pub(crate) fn plist_value_range(text: &str, keys: &[&str]) -> Option<std::ops::Range<usize>> {
    fn find(parser: &mut PlistParser<'_>, keys: &[&str]) -> Option<std::ops::Range<usize>> {
        let Some((wanted, rest)) = keys.split_first() else {
            parser.skip();
            let start = parser.at;
            parser.value()?;
            return Some(start..parser.at);
        };
        parser.expect(b'{')?;
        while parser.peek()? != b'}' {
            let Plist::String(key) = parser.value()? else {
                return None;
            };
            parser.expect(b'=')?;
            if key == *wanted {
                return find(parser, rest);
            }
            parser.value()?;
            parser.expect(b';')?;
        }
        None
    }
    find(
        &mut PlistParser {
            bytes: text.as_bytes(),
            text,
            at: 0,
        },
        keys,
    )
}

struct PlistParser<'a> {
    bytes: &'a [u8],
    text: &'a str,
    at: usize,
}

impl PlistParser<'_> {
    fn skip(&mut self) {
        loop {
            while self.at < self.bytes.len() && self.bytes[self.at].is_ascii_whitespace() {
                self.at += 1;
            }
            let rest = &self.text[self.at..];
            if rest.starts_with("//") {
                self.at += rest.find('\n').unwrap_or(rest.len());
            } else if rest.starts_with("/*") {
                self.at += rest.find("*/").map_or(rest.len(), |end| end + 2);
            } else {
                return;
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip();
        self.bytes.get(self.at).copied()
    }

    fn expect(&mut self, byte: u8) -> Option<()> {
        (self.peek()? == byte).then(|| self.at += 1)
    }

    fn value(&mut self) -> Option<Plist> {
        match self.peek()? {
            b'{' => {
                self.at += 1;
                let mut map = HashMap::new();
                loop {
                    if self.peek()? == b'}' {
                        self.at += 1;
                        return Some(Plist::Dict(map));
                    }
                    let Plist::String(key) = self.value()? else {
                        return None;
                    };
                    self.expect(b'=')?;
                    let value = self.value()?;
                    self.expect(b';')?;
                    map.insert(key, value);
                }
            }
            b'(' => {
                self.at += 1;
                let mut items = Vec::new();
                loop {
                    if self.peek()? == b')' {
                        self.at += 1;
                        return Some(Plist::Array(items));
                    }
                    items.push(self.value()?);
                    if self.peek()? == b',' {
                        self.at += 1;
                    }
                }
            }
            b'"' => {
                self.at += 1;
                let mut text = String::new();
                let mut chars = self.text[self.at..].char_indices();
                while let Some((offset, c)) = chars.next() {
                    match c {
                        '"' => {
                            self.at += offset + 1;
                            return Some(Plist::String(text));
                        }
                        '\\' => match chars.next()?.1 {
                            'n' => text.push('\n'),
                            't' => text.push('\t'),
                            other => text.push(other),
                        },
                        _ => text.push(c),
                    }
                }
                None
            }
            _ => {
                let start = self.at;
                while self.at < self.bytes.len() {
                    let byte = self.bytes[self.at];
                    if byte.is_ascii_alphanumeric() || b"_$./:-+".contains(&byte) {
                        self.at += 1;
                    } else {
                        break;
                    }
                }
                (self.at > start).then(|| Plist::String(self.text[start..self.at].to_owned()))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Xcode projects

type Cache<T> = Mutex<HashMap<PathBuf, (Option<SystemTime>, T)>>;

/// The project file and every synchronized folder, with the modification
/// times seen when the targets were read.
type Stamps = Vec<(PathBuf, Option<SystemTime>)>;

static XCODE_CACHE: LazyLock<Mutex<HashMap<PathBuf, XcodeTargets>>> =
    LazyLock::new(Default::default);

type XcodeTargets = (Stamps, Vec<Target>);

fn xcode_target(project: &Path, file: &Path) -> Option<Target> {
    let pbxproj = project.join("project.pbxproj");
    let targets = {
        let mut cache = XCODE_CACHE.lock().ok()?;
        match cache.get(&pbxproj) {
            Some((stamps, targets))
                if stamps.iter().all(|(path, stamp)| mtime(path) == *stamp) =>
            {
                targets.clone()
            }
            _ => {
                let mut watched = vec![pbxproj.clone()];
                let targets = xcode_targets(project, &mut watched).unwrap_or_default();
                // Read after the targets, so a change made meanwhile is seen next time.
                let stamps = watched
                    .into_iter()
                    .map(|path| {
                        let stamp = mtime(&path);
                        (path, stamp)
                    })
                    .collect();
                cache.insert(pbxproj, (stamps, targets.clone()));
                targets
            }
        }
    };
    if let Some(target) = targets.iter().find(|target| target.contains(file)) {
        return Some(target.clone());
    }
    // A Swift file inside a target's folder that the project does not list
    // yet, such as one just created: it can only compile with that target.
    if file.extension().is_none_or(|ext| ext != "swift") {
        return None;
    }
    let mut target = targets
        .into_iter()
        .filter(|target| !target.sources.is_empty() && file.starts_with(&target.directory))
        .max_by_key(|target| target.directory.components().count())?;
    target.sources.push(file.to_path_buf());
    target.sources.sort();
    Some(target)
}

/// Reads the targets and adds every synchronized folder to `watched`.
fn xcode_targets(project: &Path, watched: &mut Vec<PathBuf>) -> Option<Vec<Target>> {
    let root = project.parent()?.to_path_buf();
    let plist = parse_plist(&fs::read_to_string(project.join("project.pbxproj")).ok()?)?;
    let objects = plist.get("objects")?;
    let object = |id: &str| objects.get(id);
    let project_object = object(plist.str("rootObject")?)?;

    // Resolve every file reference and synchronized folder to a path.
    let mut paths: HashMap<String, PathBuf> = HashMap::new();
    let mut pending = vec![(project_object.str("mainGroup")?.to_owned(), root.clone())];
    while let Some((id, parent)) = pending.pop() {
        let Some(item) = object(&id) else {
            continue;
        };
        let path = match (item.str("sourceTree"), item.str("path")) {
            (Some("<group>"), Some(path)) => parent.join(path),
            (Some("<group>"), None) => parent.clone(),
            (Some("SOURCE_ROOT"), Some(path)) => root.join(path),
            (Some("SOURCE_ROOT"), None) => root.clone(),
            (Some("<absolute>"), Some(path)) => PathBuf::from(path),
            _ => continue,
        };
        for child in item.list("children") {
            pending.push((child.to_owned(), path.clone()));
        }
        paths.insert(id, path);
    }

    let settings_of = |list: Option<&str>| -> HashMap<String, Plist> {
        let Some(list) = list.and_then(object) else {
            return HashMap::new();
        };
        let wanted = list.str("defaultConfigurationName").unwrap_or("Debug");
        let configs = list.list("buildConfigurations");
        let chosen = configs
            .iter()
            .filter_map(|id| object(id))
            .find(|config| config.str("name") == Some("Debug"))
            .or_else(|| {
                configs
                    .iter()
                    .filter_map(|id| object(id))
                    .find(|config| config.str("name") == Some(wanted))
            });
        match chosen.and_then(|config| config.get("buildSettings")) {
            Some(Plist::Dict(map)) => map.clone(),
            _ => HashMap::new(),
        }
    };
    let project_settings = settings_of(project_object.str("buildConfigurationList"));

    // Package references by id: the manifest line, the name products refer to
    // the package by, and the folder when it is a local package.
    let mut references: HashMap<&str, (String, String, Option<PathBuf>)> = HashMap::new();
    for id in project_object.list("packageReferences") {
        let Some(reference) = object(id) else {
            continue;
        };
        if let Some(path) = reference.str("relativePath") {
            let folder = root.join(path);
            let folder = folder.canonicalize().unwrap_or(folder);
            let identity = folder
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let line = format!(".package(path: {:?})", folder.to_string_lossy());
            references.insert(id, (line, identity, Some(folder)));
        } else if let Some(url) = reference.str("repositoryURL") {
            let requirement = reference.get("requirement");
            let value = |key: &str| requirement.and_then(|r| r.str(key)).unwrap_or_default();
            let version = match value("kind") {
                "upToNextMinorVersion" => format!(".upToNextMinor(from: {:?})", value("minimumVersion")),
                "exactVersion" => format!("exact: {:?}", value("version")),
                "versionRange" => {
                    format!("{:?}..<{:?}", value("minimumVersion"), value("maximumVersion"))
                }
                "branch" => format!("branch: {:?}", value("branch")),
                "revision" => format!("revision: {:?}", value("revision")),
                _ => format!("from: {:?}", value("minimumVersion")),
            };
            let identity = url
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .trim_end_matches(".git")
                .to_owned();
            references.insert(id, (format!(".package(url: {url:?}, {version})"), identity, None));
        }
    }
    let bundle_resolved = project.join("project.xcworkspace/xcshareddata/swiftpm/Package.resolved");
    let resolved = bundle_resolved.is_file().then_some(bundle_resolved);

    let mut targets = Vec::new();
    // Ids of the targets each kept target depends on, in the same order.
    let mut ids = Vec::new();
    let mut dependencies: Vec<Vec<String>> = Vec::new();
    for id in project_object.list("targets") {
        let Some(target) = object(id) else {
            continue;
        };
        if target.str("isa") != Some("PBXNativeTarget") {
            continue;
        }
        let name = target.str("name").unwrap_or("Target").to_owned();
        let product = target.str("productType").unwrap_or_default();
        if product.contains("test") {
            continue;
        }
        let mut sources = Vec::new();
        let mut resources = Vec::new();
        for phase in target.list("buildPhases").into_iter().filter_map(object) {
            let into = match phase.str("isa") {
                Some("PBXSourcesBuildPhase") => &mut sources,
                Some("PBXResourcesBuildPhase") => &mut resources,
                _ => continue,
            };
            for build_file in phase.list("files").into_iter().filter_map(object) {
                if let Some(path) = build_file.str("fileRef").and_then(|id| paths.get(id)) {
                    into.push(path.clone());
                }
            }
        }
        // Xcode 16 folders: every file inside belongs to the target unless excluded.
        for group_id in target.list("fileSystemSynchronizedGroups") {
            let (Some(group), Some(directory)) = (object(group_id), paths.get(group_id)) else {
                continue;
            };
            let mut excluded = Vec::new();
            for exception in group.list("exceptions").into_iter().filter_map(object) {
                if exception.str("target") == Some(id) {
                    excluded.extend(
                        exception
                            .list("membershipExceptions")
                            .into_iter()
                            .map(|path| directory.join(path)),
                    );
                }
            }
            source_folders(directory, watched);
            let mut found = Vec::new();
            collect(directory, &mut found, true, &|path| {
                path.extension().is_some_and(|ext| {
                    matches!(
                        ext.to_str(),
                        Some(
                            "swift"
                                | "xcassets"
                                | "json"
                                | "png"
                                | "jpg"
                                | "strings"
                                | "ttf"
                                | "otf"
                        )
                    )
                })
            });
            for path in found.into_iter().filter(|path| !excluded.contains(path)) {
                if path.extension().is_some_and(|ext| ext == "swift") {
                    sources.push(path);
                } else {
                    resources.push(path);
                }
            }
        }
        sources.retain(|path| path.extension().is_some_and(|ext| ext == "swift"));
        sources.sort();
        sources.dedup();
        resources.sort();
        resources.dedup();

        let mut settings = project_settings.clone();
        settings.extend(settings_of(target.str("buildConfigurationList")));
        let setting = |key: &str| -> Vec<String> {
            match settings.get(key) {
                Some(Plist::String(text)) => text.split_whitespace().map(str::to_owned).collect(),
                Some(Plist::Array(items)) => items
                    .iter()
                    .filter_map(|item| match item {
                        Plist::String(text) => Some(text.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            }
            .into_iter()
            .filter(|value| value != "$(inherited)")
            .collect()
        };
        let sdk = setting("SDKROOT").into_iter().next().unwrap_or_default();
        let platform = if sdk.starts_with("iphone") {
            Platform::Ios
        } else {
            Platform::Mac
        };
        let mut swift_flags = Vec::new();
        for condition in setting("SWIFT_ACTIVE_COMPILATION_CONDITIONS") {
            swift_flags.push("-D".into());
            swift_flags.push(condition);
        }
        if let Some(version) = setting("SWIFT_VERSION").into_iter().next() {
            let version = version.strip_suffix(".0").unwrap_or(&version).to_owned();
            if matches!(version.as_str(), "4" | "4.2" | "5" | "6") {
                swift_flags.push("-swift-version".into());
                swift_flags.push(version);
            }
        }
        swift_flags.extend(setting("OTHER_SWIFT_FLAGS"));
        let deployment = setting(match platform {
            Platform::Ios => "IPHONEOS_DEPLOYMENT_TARGET",
            Platform::Mac => "MACOSX_DEPLOYMENT_TARGET",
        })
        .into_iter()
        .next();
        let directory = common_directory(&sources).unwrap_or_else(|| root.clone());
        let mut packages = XcodePackages {
            resolved: resolved.clone(),
            ..Default::default()
        };
        for product in target.list("packageProductDependencies").into_iter().filter_map(object) {
            let Some(product_name) = product.str("productName") else {
                continue;
            };
            // Xcode leaves the package out for local ones; find it by its manifest.
            let reference = product.str("package").and_then(|id| references.get(id)).or_else(|| {
                references.values().find(|(_, _, folder)| {
                    folder.as_ref().is_some_and(|folder| {
                        fs::read_to_string(folder.join("Package.swift"))
                            .is_ok_and(|manifest| manifest.contains(&format!("{product_name:?}")))
                    })
                })
            });
            let Some((line, identity, folder)) = reference else {
                continue;
            };
            if !packages.packages.contains(line) {
                packages.packages.push(line.clone());
                packages.local.extend(folder.clone());
            }
            packages
                .products
                .push(format!(".product(name: {product_name:?}, package: {identity:?})"));
        }
        let named = |key: &str| {
            setting(key).into_iter().next().filter(|value| !value.contains('$'))
        };
        let module = named("PRODUCT_MODULE_NAME")
            .or_else(|| named("PRODUCT_NAME"))
            .unwrap_or_else(|| name.clone());
        ids.push(id.to_owned());
        dependencies.push(
            target
                .list("dependencies")
                .into_iter()
                .filter_map(object)
                .filter_map(|dependency| dependency.str("target"))
                .map(str::to_owned)
                .collect(),
        );
        targets.push(Target {
            module_name: module_name(&module),
            packages: (!packages.products.is_empty()).then_some(packages),
            modules: Vec::new(),
            name,
            kind: Kind::Xcode,
            platform,
            directory,
            sources,
            resources,
            swift_flags,
            deployment,
            package: None,
        });
    }
    // Attach dependency targets. The depth limit ends dependency cycles.
    fn with_modules(
        index: usize,
        targets: &[Target],
        ids: &[String],
        dependencies: &[Vec<String>],
        depth: usize,
    ) -> Target {
        let mut target = targets[index].clone();
        if depth < 8 {
            target.modules = dependencies[index]
                .iter()
                .filter_map(|id| ids.iter().position(|other| other == id))
                .filter(|other| *other != index && !targets[*other].sources.is_empty())
                .map(|other| with_modules(other, targets, ids, dependencies, depth + 1))
                .collect();
        }
        target
    }
    Some(
        (0..targets.len())
            .map(|index| with_modules(index, &targets, &ids, &dependencies, 0))
            .collect(),
    )
}

fn common_directory(paths: &[PathBuf]) -> Option<PathBuf> {
    let mut common = paths.first()?.parent()?.to_path_buf();
    for path in paths {
        while !path.starts_with(&common) {
            common = common.parent()?.to_path_buf();
        }
    }
    Some(common)
}

// ---------------------------------------------------------------------------
// Swift packages

static PACKAGE_CACHE: LazyLock<Cache<Option<serde_json::Value>>> = LazyLock::new(Default::default);

fn dump_package(root: &Path) -> Option<serde_json::Value> {
    let manifest = root.join("Package.swift");
    let stamp = mtime(&manifest);
    let mut cache = PACKAGE_CACHE.lock().ok()?;
    if let Some((cached, value)) = cache.get(root)
        && *cached == stamp
    {
        return value.clone();
    }
    let value = Command::new("xcrun")
        .args(["swift", "package", "dump-package", "--package-path"])
        .arg(root)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice(&output.stdout).ok());
    cache.insert(root.to_path_buf(), (stamp, value.clone()));
    value
}

fn package_target(root: &Path, file: &Path) -> Option<Target> {
    package_target_from(root, file, &dump_package(root)?)
}

pub fn package_target_from(
    root: &Path,
    file: &Path,
    manifest: &serde_json::Value,
) -> Option<Target> {
    let targets = manifest["targets"].as_array()?;
    let directory_of = |target: &serde_json::Value| -> Option<PathBuf> {
        let name = target["name"].as_str()?;
        if let Some(path) = target["path"].as_str() {
            return Some(root.join(path));
        }
        let folders: &[&str] = if target["type"] == "test" {
            &["Tests", "Sources", "Source", "src"]
        } else {
            &["Sources", "Source", "src", "srcs"]
        };
        folders
            .iter()
            .map(|folder| root.join(folder).join(name))
            .find(|path| path.is_dir())
    };
    // A package that names iOS but not macOS is an iOS package.
    let minimum = |platform: &str| {
        manifest["platforms"].as_array().into_iter().flatten().find_map(|entry| {
            (entry["platformName"] == platform)
                .then(|| entry["version"].as_str().map(str::to_owned))
                .flatten()
        })
    };
    let (platform, deployment) = match (minimum("ios"), minimum("macos")) {
        (Some(ios), None) => (Platform::Ios, Some(ios)),
        (_, mac) => (Platform::Mac, mac),
    };
    let excluded = targets
        .iter()
        .filter(|target| target["type"] != "regular")
        .filter_map(|target| target["name"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    for target in targets {
        if target["type"] != "regular" && target["type"] != "executable" {
            continue;
        }
        let Some(directory) = directory_of(target) else {
            continue;
        };
        if !file.starts_with(&directory) {
            continue;
        }
        let exclude = target["exclude"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|path| path.as_str().map(|path| directory.join(path)))
            .collect::<Vec<_>>();
        let mut sources = Vec::new();
        collect(&directory, &mut sources, true, &|path| {
            path.extension().is_some_and(|ext| ext == "swift")
        });
        sources.retain(|path| !exclude.iter().any(|excluded| path.starts_with(excluded)));
        let resources = target["resources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|resource| resource["path"].as_str().map(|path| directory.join(path)))
            .collect::<Vec<_>>();
        let name = target["name"].as_str()?.to_owned();
        let has_dependencies = target["dependencies"]
            .as_array()
            .is_some_and(|items| !items.is_empty());
        let package = (has_dependencies || !resources.is_empty()).then(|| PackageBuild {
            root: root.to_path_buf(),
            target: name.clone(),
            excluded: excluded.clone(),
        });
        return Some(Target {
            module_name: module_name(&name),
            packages: None,
            modules: Vec::new(),
            name,
            kind: Kind::Package,
            platform,
            directory,
            sources,
            resources,
            swift_flags: Vec::new(),
            deployment: deployment.clone(),
            package,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openstep_plist() {
        let text = r#"// !$*UTF8*$!
{ a = 1; /* note */ list = ( "x y", z, ); nested = { "key" = "va\"l"; }; }"#;
        let plist = parse_plist(text).unwrap();
        assert_eq!(plist.str("a"), Some("1"));
        assert_eq!(plist.list("list"), ["x y", "z"]);
        assert_eq!(plist.get("nested").unwrap().str("key"), Some("va\"l"));
    }

    #[test]
    fn reads_example_xcode_targets() {
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
        let ios = examples.join("iOS/PocketTasks/ContentView.swift");
        let target = resolve(&ios);
        assert_eq!(target.name, "PocketTasks");
        assert_eq!(target.kind, Kind::Xcode);
        assert_eq!(target.platform, Platform::Ios);
        assert_eq!(target.deployment.as_deref(), Some("17.0"));
        assert_eq!(target.sources.len(), 2);
        assert!(target.contains(&ios));
        assert!(
            target
                .swift_flags
                .windows(2)
                .any(|w| w == ["-swift-version", "5"])
        );
        assert!(target.swift_flags.windows(2).any(|w| w == ["-D", "DEBUG"]));

        let mac = resolve(&examples.join("macOS/DeskNotes/ContentView.swift"));
        assert_eq!(mac.name, "DeskNotes");
        assert_eq!(mac.platform, Platform::Mac);
    }

    #[test]
    fn reads_synchronized_folders_and_exceptions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let app = root.join("App");
        fs::create_dir_all(app.join("Assets.xcassets")).unwrap();
        for name in ["A.swift", "B.swift", "Skip.swift"] {
            fs::write(app.join(name), "").unwrap();
        }
        let project = root.join("App.xcodeproj");
        fs::create_dir(&project).unwrap();
        fs::write(
            project.join("project.pbxproj"),
            r#"{ objects = {
  P = { isa = PBXProject; mainGroup = G; targets = ( T ); };
  G = { isa = PBXGroup; children = ( S ); sourceTree = "<group>"; };
  S = { isa = PBXFileSystemSynchronizedRootGroup; exceptions = ( E ); path = App; sourceTree = "<group>"; };
  E = { isa = PBXFileSystemSynchronizedBuildFileExceptionSet; membershipExceptions = ( Skip.swift ); target = T; };
  T = { isa = PBXNativeTarget; name = App; fileSystemSynchronizedGroups = ( S ); buildPhases = ( ); buildConfigurationList = L; };
  L = { isa = XCConfigurationList; buildConfigurations = ( C ); };
  C = { isa = XCBuildConfiguration; name = Debug; buildSettings = { SDKROOT = macosx; OTHER_SWIFT_FLAGS = "$(inherited) -warnings-as-errors"; }; };
}; rootObject = P; }"#,
        )
        .unwrap();
        let target = resolve(&app.join("A.swift"));
        assert_eq!(target.kind, Kind::Xcode);
        assert_eq!(target.sources, [app.join("A.swift"), app.join("B.swift")]);
        assert_eq!(target.resources, [app.join("Assets.xcassets")]);
        assert_eq!(target.swift_flags, ["-warnings-as-errors"]);
    }

    #[test]
    fn sees_files_added_to_a_synchronized_folder_later() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let views = root.join("App/Views");
        fs::create_dir_all(&views).unwrap();
        fs::create_dir_all(root.join("App/ViewModels")).unwrap();
        fs::write(views.join("Home.swift"), "").unwrap();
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
        assert_eq!(resolve(&views.join("Home.swift")).sources, [views.join("Home.swift")]);

        let model = root.join("App/ViewModels/HomeViewModel.swift");
        fs::write(&model, "").unwrap();
        let target = resolve(&views.join("Home.swift"));
        assert_eq!(target.sources, [model, views.join("Home.swift")]);
    }

    #[test]
    fn unlisted_file_in_a_target_folder_joins_that_target() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let app = root.join("App");
        fs::create_dir_all(app.join("ViewModels")).unwrap();
        fs::create_dir_all(root.join("Tools")).unwrap();
        fs::write(app.join("Home.swift"), "").unwrap();
        let project = root.join("App.xcodeproj");
        fs::create_dir(&project).unwrap();
        fs::write(
            project.join("project.pbxproj"),
            r#"{ objects = {
  P = { isa = PBXProject; mainGroup = G; targets = ( T ); };
  G = { isa = PBXGroup; children = ( A ); sourceTree = "<group>"; };
  A = { isa = PBXGroup; children = ( H ); path = App; sourceTree = "<group>"; };
  H = { isa = PBXFileReference; path = Home.swift; sourceTree = "<group>"; };
  T = { isa = PBXNativeTarget; name = App; buildPhases = ( B ); buildConfigurationList = L; };
  B = { isa = PBXSourcesBuildPhase; files = ( F ); };
  F = { isa = PBXBuildFile; fileRef = H; };
  L = { isa = XCConfigurationList; buildConfigurations = ( C ); };
  C = { isa = XCBuildConfiguration; name = Debug; buildSettings = { SDKROOT = iphoneos; }; };
}; rootObject = P; }"#,
        )
        .unwrap();
        let model = app.join("ViewModels/HomeViewModel.swift");
        let target = resolve(&model);
        assert_eq!(target.kind, Kind::Xcode);
        assert_eq!(target.platform, Platform::Ios);
        assert_eq!(target.sources, [app.join("Home.swift"), model]);
        // Outside the target's folder nothing ties the file to the target.
        assert_eq!(resolve(&root.join("Tools/Script.swift")).kind, Kind::Folder);
    }

    #[test]
    fn finds_package_target_from_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let sources = root.join("Sources/Cards");
        fs::create_dir_all(&sources).unwrap();
        fs::write(sources.join("Card.swift"), "").unwrap();
        fs::write(sources.join("Badge.swift"), "").unwrap();
        let manifest = serde_json::json!({"targets": [
            {"name": "Cards", "type": "regular", "dependencies": [{"byName": ["Models", null]}], "resources": [{"path": "Media", "rule": {"process": {}}}]},
            {"name": "Models", "type": "regular", "dependencies": []},
            {"name": "CardsTests", "type": "test", "dependencies": []}
        ]});
        let target = package_target_from(&root, &sources.join("Card.swift"), &manifest).unwrap();
        assert_eq!(target.name, "Cards");
        assert_eq!(target.sources.len(), 2);
        assert_eq!(target.resources, [sources.join("Media")]);
        let package = target.package.unwrap();
        assert_eq!(package.target, "Cards");
        assert_eq!(package.excluded, ["CardsTests"]);
    }
}
