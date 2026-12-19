//! Reads an `.xcodeproj` for the project navigator and settings editor, and
//! edits build settings in `project.pbxproj` in place.

use crate::preview::target::{Plist, parse_plist};
use anyhow::{Context as _, Result, anyhow, bail};
use std::{
    collections::{BTreeMap, HashMap},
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
    Folder { id: String, name: String, path: PathBuf },
    File { name: String, path: PathBuf },
}

#[derive(Clone, Debug)]
pub struct BuildPhase {
    pub name: String,
    pub files: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Configuration {
    pub id: String,
    pub name: String,
    pub settings: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct TargetInfo {
    pub name: String,
    pub product_type: String,
    pub configurations: Vec<Configuration>,
    pub phases: Vec<BuildPhase>,
}

#[derive(Clone, Debug)]
pub struct XcodeProject {
    /// The `.xcodeproj` bundle.
    pub bundle: PathBuf,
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
    if path.file_name().is_some_and(|name| name == "project.pbxproj") {
        return path
            .parent()
            .filter(|parent| parent.extension().is_some_and(|ext| ext == "xcodeproj"))
            .map(Path::to_path_buf);
    }
    None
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
    match value {
        Plist::String(value) => value.clone(),
        Plist::Array(items) => items.iter().map(setting_text).collect::<Vec<_>>().join(" "),
        Plist::Dict(_) => String::new(),
    }
}

pub fn load(bundle: &Path) -> Result<XcodeProject> {
    let root = bundle.parent().context("Project has no folder")?.to_path_buf();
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
                Some(Configuration {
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
    let targets = list(project, "targets")
        .into_iter()
        .filter_map(object)
        .map(|target| {
            let phases = list(target, "buildPhases")
                .into_iter()
                .filter_map(object)
                .map(|phase| {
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
                        name,
                        files: list(phase, "files")
                            .into_iter()
                            .filter_map(file_name)
                            .collect(),
                    }
                })
                .collect();
            TargetInfo {
                name: text(target, "name").unwrap_or("Target").to_owned(),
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
        groups,
        configurations: configurations_of(text(project, "buildConfigurationList")),
        targets,
    })
}

impl XcodeProject {
    /// A setting of `target` in its Debug configuration, falling back to the project.
    pub fn setting(&self, target: Option<usize>, key: &str) -> Option<(String, Level)> {
        let debug = |configs: &[Configuration]| {
            configs
                .iter()
                .find(|config| config.name == "Debug")
                .or(configs.first())
                .and_then(|config| config.settings.get(key).cloned())
        };
        if let Some(target) = target.and_then(|index| self.targets.get(index))
            && let Some(value) = debug(&target.configurations)
        {
            return Some((value, Level::Target));
        }
        debug(&self.configurations).map(|value| (value, Level::Project))
    }

    /// Every setting key of the target and the project, sorted.
    pub fn keys(&self, target: Option<usize>) -> Vec<String> {
        let mut keys = self
            .configurations
            .iter()
            .flat_map(|config| config.settings.keys().cloned())
            .collect::<Vec<_>>();
        if let Some(target) = target.and_then(|index| self.targets.get(index)) {
            keys.extend(
                target
                    .configurations
                    .iter()
                    .flat_map(|config| config.settings.keys().cloned()),
            );
        }
        keys.sort();
        keys.dedup();
        keys
    }

    /// Configuration ids that an edit of `target` (or the project) applies to.
    pub fn configuration_ids(&self, target: Option<usize>) -> Vec<String> {
        match target.and_then(|index| self.targets.get(index)) {
            Some(target) => target.configurations.iter().map(|c| c.id.clone()).collect(),
            None => self.configurations.iter().map(|c| c.id.clone()).collect(),
        }
    }

    /// Sets `key` in every configuration of `target` (or the project) and saves.
    pub fn save_setting(&self, target: Option<usize>, key: &str, value: &str) -> Result<()> {
        let file = self.bundle.join("project.pbxproj");
        let mut source = fs::read_to_string(&file)?;
        for id in self.configuration_ids(target) {
            source = set_build_setting(&source, &id, key, value)?;
        }
        // Make sure the result still parses before replacing the project.
        parse_plist(&source).context("Edited project.pbxproj would not parse")?;
        fs::write(&file, source)?;
        Ok(())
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
                Some(comment) => comment.split_once("*/").map_or("", |(_, rest)| rest).trim_start(),
                None => rest,
            };
            rest.starts_with('=') && source[..at].ends_with(['\t', ' ', '\n'])
        })
        .ok_or_else(|| anyhow!("Configuration {id} not found"))?;
    let object_open = start + source[start..].find('{').context("Malformed configuration")?;
    let object_end = matching_brace(source, object_open).context("Malformed configuration")?;
    let settings_at = source[object_open..object_end]
        .find("buildSettings")
        .map(|at| object_open + at)
        .context("Configuration has no build settings")?;
    let open = settings_at + source[settings_at..].find('{').context("Malformed settings")?;
    let close = matching_brace(source, open).context("Malformed settings")? - 1;

    // Walk the top-level `KEY = value;` entries of the settings dictionary.
    let body = &source[open + 1..close];
    let mut entries = Vec::new();
    let mut at = 0;
    while at < body.len() {
        let rest = &body[at..];
        let trimmed = rest.trim_start();
        if trimmed.is_empty() {
            break;
        }
        let entry_start = at + (rest.len() - trimmed.len());
        let name_end = trimmed
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(trimmed.len());
        let name = trimmed[..name_end].trim_matches('"').to_owned();
        let equals = entry_start + trimmed.find('=').context("Malformed setting")?;
        let value_start = equals + 1 + (body[equals + 1..].len() - body[equals + 1..].trim_start().len());
        let value_end = if matches!(body.as_bytes()[value_start], b'(' | b'{') {
            matching_brace(body, value_start).context("Malformed setting")?
        } else if body.as_bytes()[value_start] == b'"' {
            let mut end = value_start + 1;
            let bytes = body.as_bytes();
            while end < bytes.len() && bytes[end] != b'"' {
                if bytes[end] == b'\\' {
                    end += 1;
                }
                end += 1;
            }
            end + 1
        } else {
            value_start + body[value_start..].find(';').context("Malformed setting")?
        };
        let semicolon = value_end + body[value_end..].find(';').context("Malformed setting")?;
        entries.push((name, value_start, value_end, entry_start));
        at = semicolon + 1;
    }

    let mut result = source.to_owned();
    if let Some((_, value_start, value_end, _)) = entries.iter().find(|entry| entry.0 == key) {
        result.replace_range(open + 1 + value_start..open + 1 + value_end, &quote(value));
        return Ok(result);
    }
    // Insert before the first key that sorts after it, matching indentation.
    let indent = entries
        .first()
        .map(|entry| {
            let line_start = body[..entry.3].rfind('\n').map_or(0, |at| at + 1);
            body[line_start..entry.3].to_owned()
        })
        .unwrap_or_else(|| "\t\t\t\t".into());
    let line = format!("{indent}{} = {};\n", quote(key), quote(value));
    let insert_at = match entries.iter().find(|entry| entry.0.as_str() > key) {
        Some(entry) => {
            let line_start = body[..entry.3].rfind('\n').map_or(0, |at| at + 1);
            open + 1 + line_start
        }
        None => {
            let line_start = source[..close].rfind('\n').map_or(close, |at| at + 1);
            line_start
        }
    };
    result.insert_str(insert_at, &line);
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
        let edited = set_build_setting(SAMPLE, "C1", "PRODUCT_BUNDLE_IDENTIFIER", "dev.example.new app").unwrap();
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
        let last = set_build_setting(SAMPLE, "C1", "TARGETED_DEVICE_FAMILY", "1,2").unwrap();
        assert!(last.contains("SWIFT_VERSION = 5.0;\n\t\t\t\tTARGETED_DEVICE_FAMILY = \"1,2\";\n\t\t\t};"));
        assert!(parse_plist(&last).is_some());
    }

    #[test]
    fn loads_example_project_tree_and_settings() {
        let bundle = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/iOS/PocketTasks.xcodeproj");
        let project = load(&bundle).unwrap();
        assert_eq!(project.name, "PocketTasks");
        let Node::Group { name, children, .. } = &project.groups[0] else {
            panic!("expected a group: {:?}", project.groups);
        };
        assert_eq!(name, "PocketTasks");
        assert!(children.iter().any(|node| matches!(node, Node::File { name, .. } if name == "ContentView.swift")));
        assert_eq!(project.targets[0].name, "PocketTasks");
        assert_eq!(
            project.setting(Some(0), "PRODUCT_BUNDLE_IDENTIFIER").map(|s| s.0).as_deref(),
            Some("dev.alternatexcode.examples.pockettasks")
        );
        assert_eq!(project.setting(Some(0), "IPHONEOS_DEPLOYMENT_TARGET").map(|s| s.1), Some(Level::Project));
        assert!(project.targets[0].phases[0].files.contains(&"ContentView.swift".to_owned()));

        // Editing a copy keeps the project valid.
        let source = fs::read_to_string(bundle.join("project.pbxproj")).unwrap();
        let ids = project.configuration_ids(Some(0));
        let mut edited = source.clone();
        for id in &ids {
            edited = set_build_setting(&edited, id, "MARKETING_VERSION", "1.1").unwrap();
        }
        assert_eq!(edited.matches("MARKETING_VERSION = 1.1;").count(), ids.len());
        assert!(parse_plist(&edited).is_some());
    }
}
