//! Reads an `.xcodeproj` for the project navigator and settings editor, and
//! edits build settings in `project.pbxproj` in place.

use crate::preview::target::{Plist, parse_plist, plist_value_range};
use anyhow::{Context as _, Result, anyhow, bail};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
};

/// A node of the project navigator.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Group {
        id: String,
        name: String,
        path: Option<PathBuf>,
        children: Vec<Node>,
    },
    /// Xcode 16 folder whose contents come from disk.
    Folder {
        id: String,
        name: String,
        path: PathBuf,
    },
    File {
        name: String,
        path: PathBuf,
    },
}

#[derive(Clone, Debug)]
pub struct BuildPhase {
    id: String,
    kind: String,
    pub name: String,
    pub files: Vec<PhaseFile>,
}

impl BuildPhase {
    pub fn accepts_files(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "PBXSourcesBuildPhase"
                | "PBXResourcesBuildPhase"
                | "PBXFrameworksBuildPhase"
                | "PBXCopyFilesBuildPhase"
        )
    }
}

#[derive(Clone, Debug)]
pub struct PhaseFile {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct Configuration {
    pub id: String,
    pub name: String,
    pub settings: BTreeMap<String, String>,
    pub structured: BTreeSet<String>,
}

#[derive(Clone, Debug)]
pub struct TargetInfo {
    /// Object id in project.pbxproj (a scheme's BlueprintIdentifier).
    pub id: String,
    pub name: String,
    /// Product file name such as `App.app` (a scheme's BuildableName).
    pub product_name: String,
    pub product_type: String,
    pub capabilities: Vec<String>,
    pub configurations: Vec<Configuration>,
    pub phases: Vec<BuildPhase>,
}

#[derive(Clone, Debug)]
pub struct XcodeProject {
    /// The `.xcodeproj` bundle.
    pub bundle: PathBuf,
    source: String,
    pub name: String,
    pub groups: Vec<Node>,
    pub configurations: Vec<Configuration>,
    pub targets: Vec<TargetInfo>,
}

/// The first `.xcodeproj` directly inside `folder`.
pub fn find_in(folder: &Path) -> Option<PathBuf> {
    let mut bundles = fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "xcodeproj"))
        .collect::<Vec<_>>();
    bundles.sort();
    bundles.into_iter().next()
}

/// The `.xcodeproj` bundle for a bundle or a `project.pbxproj` path.
pub fn bundle_of(path: &Path) -> Option<PathBuf> {
    if path.extension().is_some_and(|ext| ext == "xcodeproj") {
        return Some(path.to_path_buf());
    }
    if path
        .file_name()
        .is_some_and(|name| name == "project.pbxproj")
    {
        return path
            .parent()
            .filter(|parent| parent.extension().is_some_and(|ext| ext == "xcodeproj"))
            .map(Path::to_path_buf);
    }
    None
}

fn dict<'a>(plist: &'a Plist, key: &str) -> Option<&'a HashMap<String, Plist>> {
    let Plist::Dict(fields) = plist else {
        return None;
    };
    match fields.get(key)? {
        Plist::Dict(fields) => Some(fields),
        _ => None,
    }
}

fn text<'a>(plist: &'a Plist, key: &str) -> Option<&'a str> {
    match plist {
        Plist::Dict(map) => match map.get(key)? {
            Plist::String(value) => Some(value),
            _ => None,
        },
        _ => None,
    }
}

fn list<'a>(plist: &'a Plist, key: &str) -> Vec<&'a str> {
    match plist {
        Plist::Dict(map) => match map.get(key) {
            Some(Plist::Array(items)) => items
                .iter()
                .filter_map(|item| match item {
                    Plist::String(value) => Some(value.as_str()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn setting_text(value: &Plist) -> String {
    fn json(value: &Plist) -> serde_json::Value {
        match value {
            Plist::String(value) => serde_json::Value::String(value.clone()),
            Plist::Array(items) => serde_json::Value::Array(items.iter().map(json).collect()),
            Plist::Dict(entries) => serde_json::Value::Object(
                entries
                    .iter()
                    .map(|(key, value)| (key.clone(), json(value)))
                    .collect(),
            ),
        }
    }
    match value {
        Plist::String(value) => value.clone(),
        _ => json(value).to_string(),
    }
}

fn encode_setting(value: &serde_json::Value) -> Result<String> {
    Ok(match value {
        serde_json::Value::String(value) => quote(value),
        serde_json::Value::Array(values) => format!(
            "({})",
            values
                .iter()
                .map(encode_setting)
                .collect::<Result<Vec<_>>>()?
                .join(", ")
        ),
        serde_json::Value::Object(entries) => {
            let fields = entries
                .iter()
                .map(|(key, value)| Ok(format!("{} = {};", quote(key), encode_setting(value)?)))
                .collect::<Result<Vec<_>>>()?;
            format!("{{ {} }}", fields.join(" "))
        }
        _ => bail!("Use quoted strings for values inside lists and dictionaries"),
    })
}

pub fn load(bundle: &Path) -> Result<XcodeProject> {
    let root = bundle
        .parent()
        .context("Project has no folder")?
        .to_path_buf();
    let source = fs::read_to_string(bundle.join("project.pbxproj"))
        .with_context(|| format!("Could not read {}", bundle.display()))?;
    let plist = parse_plist(&source).context("project.pbxproj could not be parsed")?;
    let Some(Plist::Dict(objects)) = (match &plist {
        Plist::Dict(map) => map.get("objects"),
        _ => None,
    }) else {
        bail!("project.pbxproj has no objects");
    };
    let object = |id: &str| objects.get(id);
    let project = text(&plist, "rootObject")
        .and_then(object)
        .context("project.pbxproj has no root object")?;

    let configurations_of = |list_id: Option<&str>| -> Vec<Configuration> {
        let Some(list_object) = list_id.and_then(object) else {
            return Vec::new();
        };
        list(list_object, "buildConfigurations")
            .into_iter()
            .filter_map(|id| {
                let config = object(id)?;
                let settings = match config {
                    Plist::Dict(map) => match map.get("buildSettings") {
                        Some(Plist::Dict(settings)) => settings
                            .iter()
                            .map(|(key, value)| (key.clone(), setting_text(value)))
                            .collect(),
                        _ => BTreeMap::new(),
                    },
                    _ => BTreeMap::new(),
                };
                let structured = match config {
                    Plist::Dict(map) => match map.get("buildSettings") {
                        Some(Plist::Dict(values)) => values
                            .iter()
                            .filter(|(_, v)| !matches!(v, Plist::String(_)))
                            .map(|(k, _)| k.clone())
                            .collect(),
                        _ => BTreeSet::new(),
                    },
                    _ => BTreeSet::new(),
                };
                Some(Configuration {
                    structured,
                    id: id.to_owned(),
                    name: text(config, "name").unwrap_or("Configuration").to_owned(),
                    settings,
                })
            })
            .collect()
    };

    fn node(
        id: &str,
        parent: &Path,
        root: &Path,
        objects: &HashMap<String, Plist>,
        depth: usize,
    ) -> Option<Node> {
        let item = objects.get(id)?;
        let path = match (text(item, "sourceTree"), text(item, "path")) {
            (Some("<group>"), Some(path)) => Some(parent.join(path)),
            (Some("<group>"), None) => None,
            (Some("SOURCE_ROOT"), Some(path)) => Some(root.join(path)),
            (Some("<absolute>"), Some(path)) => Some(PathBuf::from(path)),
            _ => return None,
        };
        let name = text(item, "name")
            .map(str::to_owned)
            .or_else(|| {
                path.as_ref()
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_default();
        match text(item, "isa") {
            Some("PBXGroup" | "PBXVariantGroup") if depth < 32 => {
                let base = path.clone().unwrap_or_else(|| parent.to_path_buf());
                let children = list(item, "children")
                    .into_iter()
                    .filter_map(|child| node(child, &base, root, objects, depth + 1))
                    .collect();
                Some(Node::Group {
                    id: id.to_owned(),
                    name,
                    path,
                    children,
                })
            }
            Some("PBXFileSystemSynchronizedRootGroup") => Some(Node::Folder {
                id: id.to_owned(),
                name,
                path: path?,
            }),
            Some("PBXFileReference") => Some(Node::File { name, path: path? }),
            _ => None,
        }
    }

    let groups = text(project, "mainGroup")
        .and_then(object)
        .map(|main| {
            list(main, "children")
                .into_iter()
                .filter_map(|child| node(child, &root, &root, objects, 0))
                // Built products are not on disk.
                .filter(|node| !matches!(node, Node::Group { name, .. } if name == "Products"))
                .collect()
        })
        .unwrap_or_default();

    let file_name = |build_file: &str| -> Option<String> {
        let reference = object(build_file)?;
        let file = text(reference, "fileRef")
            .or_else(|| text(reference, "productRef"))
            .and_then(object)?;
        text(file, "name")
            .or_else(|| text(file, "path"))
            .or_else(|| text(file, "productName"))
            .map(|name| name.rsplit('/').next().unwrap_or(name).to_owned())
    };
    let target_attributes =
        dict(project, "attributes").and_then(|attrs| match attrs.get("TargetAttributes") {
            Some(Plist::Dict(fields)) => Some(fields),
            _ => None,
        });
    let targets = list(project, "targets")
        .into_iter()
        .filter_map(|id| Some((id, object(id)?)))
        .map(|(id, target)| {
            let mut capabilities = target_attributes
                .and_then(|attrs| attrs.get(id))
                .and_then(|attrs| dict(attrs, "SystemCapabilities"))
                .into_iter()
                .flatten()
                .filter(|(_, capability)| text(capability, "enabled") == Some("1"))
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>();
            capabilities.sort();
            let phases = list(target, "buildPhases")
                .into_iter()
                .filter_map(|id| Some((id, object(id)?)))
                .map(|(id, phase)| {
                    let name = text(phase, "name").map(str::to_owned).unwrap_or_else(|| {
                        match text(phase, "isa") {
                            Some("PBXSourcesBuildPhase") => "Compile Sources",
                            Some("PBXResourcesBuildPhase") => "Copy Bundle Resources",
                            Some("PBXFrameworksBuildPhase") => "Link Binary With Libraries",
                            Some("PBXShellScriptBuildPhase") => "Run Script",
                            Some("PBXCopyFilesBuildPhase") => "Copy Files",
                            _ => "Build Phase",
                        }
                        .to_owned()
                    });
                    BuildPhase {
                        id: id.to_owned(),
                        kind: text(phase, "isa").unwrap_or_default().to_owned(),
                        name,
                        files: list(phase, "files")
                            .into_iter()
                            .map(|id| PhaseFile {
                                id: id.to_owned(),
                                name: file_name(id).unwrap_or_else(|| id.to_owned()),
                            })
                            .collect(),
                    }
                })
                .collect();
            let name = text(target, "name").unwrap_or("Target").to_owned();
            let product_name = text(target, "productReference")
                .and_then(object)
                .and_then(|product| text(product, "path"))
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    let product_type = text(target, "productType").unwrap_or_default();
                    let suffix = if product_type.ends_with(".application") {
                        ".app"
                    } else if product_type.contains("framework") {
                        ".framework"
                    } else if product_type.contains("bundle") {
                        ".xctest"
                    } else {
                        ""
                    };
                    format!("{name}{suffix}")
                });
            TargetInfo {
                id: id.to_owned(),
                product_name,
                capabilities,
                name,
                product_type: text(target, "productType").unwrap_or_default().to_owned(),
                configurations: configurations_of(text(target, "buildConfigurationList")),
                phases,
            }
        })
        .collect();

    Ok(XcodeProject {
        name: bundle
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default(),
        bundle: bundle.to_path_buf(),
        source,
        groups,
        configurations: configurations_of(text(project, "buildConfigurationList")),
        targets,
    })
}

impl XcodeProject {
    pub fn configurations(&self, target: Option<usize>) -> &[Configuration] {
        match target {
            Some(index) => self
                .targets
                .get(index)
                .map(|t| t.configurations.as_slice())
                .unwrap_or(&[]),
            None => &self.configurations,
        }
    }

    pub fn setting(
        &self,
        target: Option<usize>,
        configuration: &str,
        key: &str,
    ) -> Option<(String, Level, bool)> {
        let lookup = |configs: &[Configuration]| {
            configs
                .iter()
                .find(|c| c.name == configuration)
                .and_then(|c| {
                    c.settings
                        .get(key)
                        .map(|v| (v.clone(), c.structured.contains(key)))
                })
        };
        if let Some(index) = target
            && let Some((value, structured)) = self
                .targets
                .get(index)
                .and_then(|t| lookup(&t.configurations))
        {
            return Some((value, Level::Target, structured));
        }
        lookup(&self.configurations).map(|(value, structured)| (value, Level::Project, structured))
    }

    pub fn keys(&self, target: Option<usize>, configuration: &str) -> Vec<String> {
        self.configurations
            .iter()
            .chain(self.configurations(target))
            .filter(|c| c.name == configuration)
            .flat_map(|c| c.settings.keys().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// Save one setting in exactly the selected configuration. Preserve
    /// comments, other settings and configurations; reject stale editors.
    pub fn save_setting(
        &self,
        target: Option<usize>,
        configuration: &str,
        key: &str,
        value: &str,
    ) -> Result<()> {
        let config = self
            .configurations(target)
            .iter()
            .find(|c| c.name == configuration)
            .context("Selected build configuration no longer exists")?;
        if key.is_empty() || key.contains(['\n', '\r', '\0']) {
            bail!("Invalid build setting name");
        }
        let encoded = if let Some((previous, _, true)) = self.setting(target, configuration, key) {
            let previous: serde_json::Value = serde_json::from_str(&previous)?;
            let value: serde_json::Value =
                serde_json::from_str(value).context("Enter a valid JSON list or dictionary")?;
            if previous.is_array() != value.is_array() || previous.is_object() != value.is_object()
            {
                bail!("Keep the original list or dictionary type");
            }
            encode_setting(&value)?
        } else {
            quote(value)
        };
        let edited = set_build_setting(&self.source, &config.id, key, &encoded)?;
        self.persist(&edited)
    }

    /// Save one plain setting in every configuration of the target (or the
    /// project), as Xcode does for the options on the General page.
    pub fn save_setting_everywhere(
        &self,
        target: Option<usize>,
        key: &str,
        value: &str,
    ) -> Result<()> {
        if key.is_empty() || key.contains(['\n', '\r', '\0']) {
            bail!("Invalid build setting name");
        }
        let configurations = self.configurations(target);
        if configurations.is_empty() {
            bail!("No build configurations to change");
        }
        let encoded = quote(value);
        let mut edited = self.source.clone();
        for config in configurations {
            edited = set_build_setting(&edited, &config.id, key, &encoded)?;
        }
        self.persist(&edited)
    }

    fn persist(&self, edited: &str) -> Result<()> {
        let file = self.bundle.join("project.pbxproj");
        if fs::read_to_string(&file)? != self.source {
            bail!("Project changed on disk. Reload the project before editing again.");
        }
        parse_plist(edited).context("Edited project.pbxproj would not parse")?;
        use std::io::Write;
        let mut temporary = tempfile::NamedTempFile::new_in(&self.bundle)?;
        temporary
            .as_file()
            .set_permissions(fs::metadata(&file)?.permissions())?;
        temporary.write_all(edited.as_bytes())?;
        temporary.as_file().sync_all()?;
        temporary.persist(&file).map_err(|e| e.error)?;
        Ok(())
    }
    fn phase(&self, target: usize, phase: usize) -> Result<&BuildPhase> {
        self.targets
            .get(target)
            .and_then(|t| t.phases.get(phase))
            .context("Build phase no longer exists")
    }

    fn objects(&self) -> Result<HashMap<String, Plist>> {
        let Some(Plist::Dict(mut project)) = parse_plist(&self.source) else {
            bail!("Invalid project");
        };
        let Some(Plist::Dict(objects)) = project.remove("objects") else {
            bail!("Missing project objects");
        };
        Ok(objects)
    }

    pub fn phase_candidates(&self, target: usize, phase: usize) -> Result<Vec<(String, String)>> {
        let phase = self.phase(target, phase)?;
        let objects = self.objects()?;
        let present = phase
            .files
            .iter()
            .filter_map(|file| {
                objects.get(&file.id).and_then(|object| {
                    text(object, "fileRef").or_else(|| text(object, "productRef"))
                })
            })
            .collect::<BTreeSet<_>>();
        let mut candidates = objects
            .iter()
            .filter_map(|(id, object)| {
                if present.contains(id.as_str()) {
                    return None;
                }
                let isa = text(object, "isa")?;
                let file_type = text(object, "explicitFileType")
                    .or_else(|| text(object, "lastKnownFileType"))
                    .unwrap_or_default();
                let is_source = file_type.starts_with("sourcecode.");
                let is_library = file_type.starts_with("compiled.mach-o.")
                    || matches!(
                        file_type,
                        "archive.ar"
                            | "wrapper.framework"
                            | "wrapper.xcframework"
                            | "sourcecode.text-based-dylib-definition"
                    );
                let eligible = match phase.kind.as_str() {
                    "PBXSourcesBuildPhase" => {
                        isa == "PBXFileReference"
                            && is_source
                            && !is_library
                            && !file_type.ends_with(".h")
                    }
                    "PBXResourcesBuildPhase" => {
                        isa == "PBXVariantGroup"
                            || (isa == "PBXFileReference" && !is_source && !is_library)
                    }
                    "PBXFrameworksBuildPhase" => {
                        isa == "XCSwiftPackageProductDependency"
                            || (isa == "PBXFileReference" && is_library)
                    }
                    "PBXCopyFilesBuildPhase" => isa == "PBXFileReference",
                    _ => false,
                };
                let name = text(object, "path")
                    .or_else(|| text(object, "name"))
                    .or_else(|| text(object, "productName"))?;
                eligible.then(|| (id.clone(), name.to_owned()))
            })
            .collect::<Vec<_>>();
        candidates.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
        Ok(candidates)
    }

    pub fn update_phase_file(
        &self,
        target: usize,
        phase: usize,
        id: &str,
        add: bool,
    ) -> Result<()> {
        let model = self.phase(target, phase)?;
        // Shared phase objects would change multiple targets at once.
        if self
            .targets
            .iter()
            .flat_map(|t| &t.phases)
            .filter(|p| p.id == model.id)
            .count()
            != 1
        {
            bail!("This phase is shared by multiple targets");
        }
        let range = plist_value_range(&self.source, &["objects", &model.id, "files"])
            .context("Build phase has no file list")?;
        let mut ids = model
            .files
            .iter()
            .map(|file| file.id.clone())
            .collect::<Vec<_>>();
        let mut object_entry = None;
        if add {
            if !self
                .phase_candidates(target, phase)?
                .iter()
                .any(|(candidate, _)| candidate == id)
            {
                bail!("This file cannot be added to the selected phase");
            }
            let objects = self.objects()?;
            let build_id = (1u64..)
                .map(|n| format!("{n:024X}"))
                .find(|key| !objects.contains_key(key))
                .context("No unused object ID")?;
            let reference = if text(&objects[id], "isa") == Some("XCSwiftPackageProductDependency")
            {
                "productRef"
            } else {
                "fileRef"
            };
            object_entry = Some(format!(
                "\n\t\t{build_id} = {{isa = PBXBuildFile; {reference} = {}; }};",
                quote(id)
            ));
            ids.push(build_id);
        } else {
            let index = ids
                .iter()
                .position(|entry| entry == id)
                .context("File is no longer in this phase")?;
            ids.remove(index);
        }
        let mut edited = self.source.clone();
        let mut files = String::from("(\n");
        for file in ids {
            use std::fmt::Write;
            writeln!(files, "\t\t\t\t{},", quote(&file))?;
        }
        files.push_str("\t\t\t)");
        edited.replace_range(range, &files);
        if let Some(entry) = object_entry {
            let objects =
                plist_value_range(&edited, &["objects"]).context("Missing project objects")?;
            edited.insert_str(objects.start + 1, &entry);
        }
        // Removed build-file objects stay available to any other references.
        self.persist(&edited)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Level {
    Target,
    Project,
}

/// Quotes a value the way Xcode does when it contains other characters.
fn quote(value: &str) -> String {
    let plain = !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_$./".contains(&byte));
    if plain {
        return value.to_owned();
    }
    let mut quoted = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// Byte offset just after the `}` matching the `{` at `open`, skipping
/// strings and comments.
fn matching_brace(source: &str, open: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut at = open;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                at += 1;
                while at < bytes.len() && bytes[at] != b'"' {
                    if bytes[at] == b'\\' {
                        at += 1;
                    }
                    at += 1;
                }
            }
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                at = source[at + 2..].find("*/").map(|end| at + 2 + end + 1)?;
            }
            b'/' if bytes.get(at + 1) == Some(&b'/') => {
                at = source[at..].find('\n').map(|end| at + end)?;
            }
            b'{' | b'(' => depth += 1,
            b'}' | b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            _ => {}
        }
        at += 1;
    }
    None
}

/// Replaces or inserts `key = value;` in the `buildSettings` of the
/// configuration object `id`, keeping keys sorted like Xcode.
pub fn set_build_setting(source: &str, id: &str, key: &str, value: &str) -> Result<String> {
    // The object definition: `\t\tID /* comment */ = {`.
    let start = source
        .match_indices(id)
        .map(|(at, _)| at)
        .find(|&at| {
            let rest = &source[at + id.len()..];
            let rest = rest.trim_start();
            let rest = match rest.strip_prefix("/*") {
                Some(comment) => comment
                    .split_once("*/")
                    .map_or("", |(_, rest)| rest)
                    .trim_start(),
                None => rest,
            };
            rest.starts_with('=') && source[..at].ends_with(['\t', ' ', '\n'])
        })
        .ok_or_else(|| anyhow!("Configuration {id} not found"))?;
    let object_open = start
        + source[start..]
            .find('{')
            .context("Malformed configuration")?;
    let object_end = matching_brace(source, object_open).context("Malformed configuration")?;
    let settings_at = source[object_open..object_end]
        .find("buildSettings")
        .map(|at| object_open + at)
        .context("Configuration has no build settings")?;
    let open = settings_at
        + source[settings_at..]
            .find('{')
            .context("Malformed settings")?;
    let close = matching_brace(source, open).context("Malformed settings")? - 1;

    // Scan tokens rather than splitting on '=': conditional setting keys may
    // contain '=', and comments/quoted strings may contain delimiters.
    fn trivia(text: &str, mut at: usize) -> Result<usize> {
        loop {
            while text.as_bytes().get(at).is_some_and(u8::is_ascii_whitespace) {
                at += 1;
            }
            if text[at..].starts_with("/*") {
                at += 2 + text[at + 2..].find("*/").context("Unclosed comment")? + 2;
            } else if text[at..].starts_with("//") {
                at = text[at..].find('\n').map_or(text.len(), |n| at + n);
            } else {
                return Ok(at);
            }
        }
    }
    fn token_end(text: &str, at: usize) -> Result<usize> {
        let bytes = text.as_bytes();
        match bytes.get(at) {
            Some(b'"') => {
                let mut end = at + 1;
                while end < bytes.len() {
                    if bytes[end] == b'"' {
                        return Ok(end + 1);
                    }
                    end += if bytes[end] == b'\\' { 2 } else { 1 };
                }
                bail!("Unclosed quoted setting")
            }
            Some(b'(' | b'{') => matching_brace(text, at).context("Malformed setting"),
            Some(_) => Ok(at
                + text[at..]
                    .find(|c: char| c.is_whitespace() || c == '=' || c == ';')
                    .unwrap_or(text.len() - at)),
            None => bail!("Missing setting value"),
        }
    }
    let body = &source[open + 1..close];
    let mut entries = Vec::new();
    let mut at = trivia(body, 0)?;
    while at < body.len() {
        let entry_start = at;
        let key_end = token_end(body, at)?;
        let name = match parse_plist(&format!("{{ {} = value; }}", &body[at..key_end])) {
            Some(Plist::Dict(map)) => map.into_keys().next().context("Missing setting key")?,
            _ => bail!("Malformed setting key"),
        };
        let equals = trivia(body, key_end)?;
        if body.as_bytes().get(equals) != Some(&b'=') {
            bail!("Malformed setting assignment");
        }
        let value_start = trivia(body, equals + 1)?;
        let value_end = token_end(body, value_start)?;
        let semicolon = trivia(body, value_end)?;
        if value_end == value_start || body.as_bytes().get(semicolon) != Some(&b';') {
            bail!("Malformed setting value");
        }
        entries.push((name, value_start, value_end, entry_start));
        at = trivia(body, semicolon + 1)?;
    }
    let mut result = source.to_owned();
    if let Some((_, value_start, value_end, _)) = entries.iter().find(|entry| entry.0 == key) {
        result.replace_range(open + 1 + value_start..open + 1 + value_end, value);
        return Ok(result);
    }
    let indent = entries
        .first()
        .and_then(|entry| {
            let line_start = body[..entry.3].rfind('\n')? + 1;
            let indent = &body[line_start..entry.3];
            indent
                .chars()
                .all(char::is_whitespace)
                .then(|| indent.to_owned())
        })
        .unwrap_or_else(|| "\t\t\t\t".into());
    if let Some(entry) = entries.iter().find(|entry| entry.0.as_str() > key) {
        result.insert_str(
            open + 1 + entry.3,
            &format!("{} = {};\n{indent}", quote(key), value),
        );
    } else {
        let line_start = source[..close].rfind('\n').map_or(close, |at| at + 1);
        if source[line_start..close].chars().all(char::is_whitespace) {
            result.insert_str(
                line_start,
                &format!("{indent}{} = {};\n", quote(key), value),
            );
        } else {
            result.insert_str(close, &format!("\n{indent}{} = {};\n", quote(key), value));
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"// !$*UTF8*$!
{
	objects = {
		C1 /* Debug */ = {
			isa = XCBuildConfiguration;
			buildSettings = {
				CURRENT_PROJECT_VERSION = 1;
				LD_RUNPATH_SEARCH_PATHS = (
					"$(inherited)",
					"@executable_path/Frameworks",
				);
				PRODUCT_BUNDLE_IDENTIFIER = dev.example.app;
				SWIFT_VERSION = 5.0;
			};
			name = Debug;
		};
	};
	rootObject = C1;
}
"#;

    #[test]
    fn replaces_existing_setting() {
        let edited = set_build_setting(
            SAMPLE,
            "C1",
            "PRODUCT_BUNDLE_IDENTIFIER",
            &quote("dev.example.new app"),
        )
        .unwrap();
        assert!(edited.contains("PRODUCT_BUNDLE_IDENTIFIER = \"dev.example.new app\";"));
        assert!(edited.contains("\"@executable_path/Frameworks\","));
        assert!(parse_plist(&edited).is_some());
    }

    #[test]
    fn inserts_new_setting_in_sorted_position() {
        let edited = set_build_setting(SAMPLE, "C1", "MARKETING_VERSION", "2.0").unwrap();
        let marketing = edited.find("\t\t\t\tMARKETING_VERSION = 2.0;\n").unwrap();
        assert!(marketing > edited.find("LD_RUNPATH_SEARCH_PATHS").unwrap());
        assert!(marketing < edited.find("PRODUCT_BUNDLE_IDENTIFIER").unwrap());
        let last =
            set_build_setting(SAMPLE, "C1", "TARGETED_DEVICE_FAMILY", &quote("1,2")).unwrap();
        assert!(
            last.contains(
                "SWIFT_VERSION = 5.0;\n\t\t\t\tTARGETED_DEVICE_FAMILY = \"1,2\";\n\t\t\t};"
            )
        );
        assert!(parse_plist(&last).is_some());
    }

    #[test]
    fn general_options_save_in_every_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/iOS/PocketTasks.xcodeproj");
        let bundle = dir.path().join("PocketTasks.xcodeproj");
        fs::create_dir(&bundle).unwrap();
        fs::copy(example.join("project.pbxproj"), bundle.join("project.pbxproj")).unwrap();
        let project = load(&bundle).unwrap();
        let key = "INFOPLIST_KEY_UISupportedInterfaceOrientations_iPhone";
        let value = "UIInterfaceOrientationPortrait UIInterfaceOrientationLandscapeLeft";
        project.save_setting_everywhere(Some(0), key, value).unwrap();
        let reloaded = load(&bundle).unwrap();
        for config in reloaded.configurations(Some(0)) {
            assert_eq!(reloaded.setting(Some(0), &config.name, key).map(|s| s.0).as_deref(), Some(value));
        }
        // The project-level configurations are untouched.
        assert!(reloaded.configurations(None).iter().all(|c| !c.settings.contains_key(key)));
        // A stale project refuses to overwrite newer changes on disk.
        assert!(project.save_setting_everywhere(Some(0), key, "x").is_err());
    }

    #[test]
    fn loads_example_project_tree_and_settings() {
        let bundle =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/iOS/PocketTasks.xcodeproj");
        let project = load(&bundle).unwrap();
        assert_eq!(project.name, "PocketTasks");
        let Node::Group { name, children, .. } = &project.groups[0] else {
            panic!("expected a group: {:?}", project.groups);
        };
        assert_eq!(name, "PocketTasks");
        assert!(
            children
                .iter()
                .any(|node| matches!(node, Node::File { name, .. } if name == "ContentView.swift"))
        );
        assert_eq!(project.targets[0].name, "PocketTasks");
        assert_eq!(
            project
                .setting(Some(0), "Debug", "PRODUCT_BUNDLE_IDENTIFIER")
                .map(|s| s.0)
                .as_deref(),
            Some("dev.alternatexcode.examples.pockettasks")
        );
        assert_eq!(
            project
                .setting(Some(0), "Debug", "IPHONEOS_DEPLOYMENT_TARGET")
                .map(|s| s.1),
            Some(Level::Project)
        );
        assert!(
            project.targets[0].phases[0]
                .files
                .iter()
                .any(|file| file.name == "ContentView.swift")
        );

        // Editing a copy keeps the project valid.
        let source = fs::read_to_string(bundle.join("project.pbxproj")).unwrap();
        let ids = project
            .configurations(Some(0))
            .iter()
            .map(|c| c.id.clone())
            .collect::<Vec<_>>();
        let mut edited = source.clone();
        for id in &ids {
            edited = set_build_setting(&edited, id, "MARKETING_VERSION", "1.1").unwrap();
        }
        assert_eq!(
            edited.matches("MARKETING_VERSION = 1.1;").count(),
            ids.len()
        );
        assert!(parse_plist(&edited).is_some());
    }

    #[test]
    fn edits_conditional_keys_and_preserves_comments_and_lists() {
        let source = SAMPLE.replace(
            "CURRENT_PROJECT_VERSION = 1;",
            r#"/* retain this */
                "CODE_SIGN_IDENTITY[sdk=iphoneos*]" = "Apple Development";
                CURRENT_PROJECT_VERSION = 1 /* retain this too */;"#,
        );
        let edited = set_build_setting(
            &source,
            "C1",
            "CODE_SIGN_IDENTITY[sdk=iphoneos*]",
            &quote("Team \"One\""),
        )
        .unwrap();
        let edited = set_build_setting(&edited, "C1", "CURRENT_PROJECT_VERSION", "12").unwrap();
        assert!(edited.contains("/* retain this */"));
        assert!(edited.contains("CURRENT_PROJECT_VERSION = 12 /* retain this too */;"));
        assert!(edited.contains("LD_RUNPATH_SEARCH_PATHS = ("));
        assert!(parse_plist(&edited).is_some());
        for body in ["", "A = one;", "A = one; Z = last;"] {
            let source =
                format!("{{ objects = {{ C1 = {{ buildSettings = {{ {body} }}; }}; }}; }}");
            let edited = set_build_setting(&source, "C1", "B", "new").unwrap();
            assert!(parse_plist(&edited).is_some(), "{edited}");
            assert!(edited.contains("B = new;"));
        }
    }

    #[test]
    fn saves_only_selected_configuration_and_rejects_stale_or_structured_edits() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Copy.xcodeproj");
        fs::create_dir(&bundle).unwrap();
        let source = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("examples/iOS/PocketTasks.xcodeproj/project.pbxproj"),
        )
        .unwrap();
        let file = bundle.join("project.pbxproj");
        fs::write(&file, &source).unwrap();
        let project = load(&bundle).unwrap();
        let release = project.setting(Some(0), "Release", "PRODUCT_BUNDLE_IDENTIFIER");
        let project_debug = project
            .configurations
            .iter()
            .find(|c| c.name == "Debug")
            .unwrap()
            .settings
            .clone();
        project
            .save_setting(
                Some(0),
                "Debug",
                "PRODUCT_BUNDLE_IDENTIFIER",
                "dev.test.edited",
            )
            .unwrap();
        let reloaded = load(&bundle).unwrap();
        assert_eq!(
            reloaded
                .setting(Some(0), "Debug", "PRODUCT_BUNDLE_IDENTIFIER")
                .unwrap()
                .0,
            "dev.test.edited"
        );
        assert_eq!(
            reloaded.setting(Some(0), "Release", "PRODUCT_BUNDLE_IDENTIFIER"),
            release
        );
        assert_eq!(
            reloaded
                .configurations
                .iter()
                .find(|c| c.name == "Debug")
                .unwrap()
                .settings,
            project_debug
        );
        assert!(
            project
                .save_setting(Some(0), "Debug", "MARKETING_VERSION", "2.0")
                .unwrap_err()
                .to_string()
                .contains("changed on disk")
        );
        let before = fs::read_to_string(&file).unwrap();
        assert!(
            reloaded
                .save_setting(Some(0), "Missing", "MARKETING_VERSION", "2.0")
                .is_err()
        );
        assert!(
            reloaded
                .save_setting(Some(0), "Debug", "LD_RUNPATH_SEARCH_PATHS", "bad")
                .is_err()
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), before);
        // A target override must leave the inherited project value untouched.
        let inherited = reloaded.setting(None, "Debug", "IPHONEOS_DEPLOYMENT_TARGET");
        reloaded
            .save_setting(Some(0), "Debug", "IPHONEOS_DEPLOYMENT_TARGET", "18.0")
            .unwrap();
        let final_project = load(&bundle).unwrap();
        assert_eq!(
            final_project.setting(None, "Debug", "IPHONEOS_DEPLOYMENT_TARGET"),
            inherited
        );
        assert_eq!(
            final_project
                .setting(Some(0), "Debug", "IPHONEOS_DEPLOYMENT_TARGET")
                .unwrap()
                .1,
            Level::Target
        );
    }
    #[test]
    fn edits_phase_membership_and_preserves_structured_settings() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Copy.xcodeproj");
        fs::create_dir(&bundle).unwrap();
        let sample = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples/iOS/PocketTasks.xcodeproj/project.pbxproj");
        fs::copy(sample, bundle.join("project.pbxproj")).unwrap();
        let project = load(&bundle).unwrap();
        let source_phase = &project.targets[0].phases[0];
        let removed = source_phase
            .files
            .iter()
            .find(|file| file.name == "ContentView.swift")
            .unwrap();
        project.update_phase_file(0, 0, &removed.id, false).unwrap();
        assert!(project.update_phase_file(0, 0, &removed.id, false).is_err());
        let project = load(&bundle).unwrap();
        assert!(
            !project.targets[0].phases[0]
                .files
                .iter()
                .any(|file| file.name == "ContentView.swift")
        );
        let candidates = project.phase_candidates(0, 0).unwrap();
        let (id, _) = candidates
            .iter()
            .find(|(_, name)| name.ends_with("ContentView.swift"))
            .unwrap();
        project.update_phase_file(0, 0, id, true).unwrap();
        let project = load(&bundle).unwrap();
        assert!(
            project.targets[0].phases[0]
                .files
                .iter()
                .any(|file| file.name == "ContentView.swift")
        );
        assert!(
            !project
                .phase_candidates(0, 0)
                .unwrap()
                .iter()
                .any(|(candidate, _)| candidate == id)
        );
        let release = project.setting(Some(0), "Release", "LD_RUNPATH_SEARCH_PATHS");
        let value = r#"["$(inherited)","@executable_path/Frameworks","A path with spaces"]"#;
        project
            .save_setting(Some(0), "Debug", "LD_RUNPATH_SEARCH_PATHS", value)
            .unwrap();
        let project = load(&bundle).unwrap();
        assert_eq!(
            project
                .setting(Some(0), "Debug", "LD_RUNPATH_SEARCH_PATHS")
                .unwrap()
                .0,
            value
        );
        assert_eq!(
            project.setting(Some(0), "Release", "LD_RUNPATH_SEARCH_PATHS"),
            release
        );
    }
}
