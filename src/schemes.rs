//! Xcode schemes: listing, creating, editing and managing `.xcscheme` files.
//!
//! A scheme is XML. It is read into a small element tree that keeps every
//! element and attribute, including ones this editor does not show (pre and
//! post actions, StoreKit files, locations…), and written back in Xcode's
//! layout. Visibility lives in the per-user `xcschememanagement.plist`.

use crate::xcodeproj::TargetInfo;
use anyhow::{Context as _, Result, anyhow, bail};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

// ---------------------------------------------------------------------------
// Element tree

#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Element>,
    pub text: Option<String>,
}

impl Element {
    pub fn new(name: &str, attrs: &[(&str, &str)]) -> Self {
        Self {
            name: name.into(),
            attrs: attrs
                .iter()
                .map(|(key, value)| ((*key).into(), (*value).into()))
                .collect(),
            children: Vec::new(),
            text: None,
        }
    }

    fn with(mut self, children: Vec<Element>) -> Self {
        self.children = children;
        self
    }

    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    pub fn set_attr(&mut self, key: &str, value: &str) {
        match self.attrs.iter_mut().find(|(name, _)| name == key) {
            Some(attr) => attr.1 = value.into(),
            None => self.attrs.push((key.into(), value.into())),
        }
    }

    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|child| child.name == name)
    }

    /// The child `name`, created at the end when missing.
    pub fn ensure_child(&mut self, name: &str) -> &mut Element {
        if let Some(index) = self.children.iter().position(|child| child.name == name) {
            return &mut self.children[index];
        }
        self.children.push(Element::new(name, &[]));
        self.children.last_mut().expect("just pushed")
    }

    pub fn parse(text: &str) -> Result<Element> {
        let document = roxmltree::Document::parse(text).context("Invalid scheme XML")?;
        fn convert(node: roxmltree::Node<'_, '_>) -> Element {
            let text = node
                .children()
                .filter(|child| child.is_text())
                .filter_map(|child| child.text())
                .collect::<String>();
            Element {
                name: node.tag_name().name().to_owned(),
                attrs: node
                    .attributes()
                    .map(|attr| (attr.name().to_owned(), attr.value().to_owned()))
                    .collect(),
                children: node.children().filter(|n| n.is_element()).map(convert).collect(),
                text: (!text.trim().is_empty()).then_some(text),
            }
        }
        Ok(convert(document.root_element()))
    }

    /// Serializes like Xcode: one attribute per line, three-space indents.
    pub fn to_xml(&self) -> String {
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        self.write(&mut out, 0);
        out
    }

    fn write(&self, out: &mut String, depth: usize) {
        let indent = "   ".repeat(depth);
        out.push_str(&indent);
        out.push('<');
        out.push_str(&self.name);
        for (index, (key, value)) in self.attrs.iter().enumerate() {
            out.push('\n');
            out.push_str(&indent);
            out.push_str("   ");
            out.push_str(key);
            out.push_str(" = \"");
            out.push_str(&escape(value));
            out.push('"');
            if index + 1 == self.attrs.len() {
                // Closing bracket follows the last attribute.
            }
        }
        out.push_str(">\n");
        if let Some(text) = &self.text {
            out.push_str(&indent);
            out.push_str("   ");
            out.push_str(&escape(text.trim()));
            out.push('\n');
        }
        for child in &self.children {
            child.write(out, depth + 1);
        }
        out.push_str(&indent);
        out.push_str("</");
        out.push_str(&self.name);
        out.push_str(">\n");
    }
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            _ => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Locations and listing

#[derive(Clone, Debug, PartialEq)]
pub struct Scheme {
    pub name: String,
    pub path: PathBuf,
    /// Stored in `xcshareddata` (committed) rather than the user's data.
    pub shared: bool,
    pub shown: bool,
}

fn user_data(bundle: &Path) -> Option<PathBuf> {
    let user = std::env::var_os("USER")?;
    let mut name = user;
    name.push(".xcuserdatad");
    Some(bundle.join("xcuserdata").join(name))
}

fn shared_dir(bundle: &Path) -> PathBuf {
    bundle.join("xcshareddata/xcschemes")
}

fn user_dir(bundle: &Path) -> Option<PathBuf> {
    user_data(bundle).map(|data| data.join("xcschemes"))
}

fn management_file(bundle: &Path) -> Option<PathBuf> {
    user_dir(bundle).map(|dir| dir.join("xcschememanagement.plist"))
}

/// The key of a scheme in `SchemeUserState`.
fn state_key(name: &str, shared: bool) -> String {
    if shared {
        format!("{name}.xcscheme_^#shared#^_")
    } else {
        format!("{name}.xcscheme")
    }
}

fn read_management(bundle: &Path) -> serde_json::Value {
    let Some(file) = management_file(bundle).filter(|file| file.is_file()) else {
        return serde_json::json!({});
    };
    Command::new("plutil")
        .args(["-convert", "json", "-o", "-"])
        .arg(&file)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice(&output.stdout).ok())
        .unwrap_or_else(|| serde_json::json!({}))
}

fn write_management(bundle: &Path, value: &serde_json::Value) -> Result<()> {
    let file = management_file(bundle).context("Unknown user")?;
    fs::create_dir_all(file.parent().context("Invalid scheme folder")?)?;
    let json = tempfile::NamedTempFile::new()?;
    fs::write(json.path(), serde_json::to_vec(value)?)?;
    let status = Command::new("plutil")
        .args(["-convert", "xml1", "-o"])
        .arg(&file)
        .arg(json.path())
        .status()?;
    if !status.success() {
        bail!("Could not write xcschememanagement.plist");
    }
    Ok(())
}

/// Schemes of the project, shared ones first, each sorted by name.
pub fn list(bundle: &Path) -> Vec<Scheme> {
    let management = read_management(bundle);
    let mut schemes = Vec::new();
    for (directory, shared) in [(Some(shared_dir(bundle)), true), (user_dir(bundle), false)] {
        let Some(directory) = directory else {
            continue;
        };
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        let mut found = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "xcscheme"))
            .filter_map(|path| {
                let name = path.file_stem()?.to_str()?.to_owned();
                let shown = management["SchemeUserState"][state_key(&name, shared)]["isShown"]
                    .as_bool()
                    .unwrap_or(true);
                Some(Scheme {
                    name,
                    path,
                    shared,
                    shown,
                })
            })
            .collect::<Vec<_>>();
        found.sort_by_key(|scheme| scheme.name.to_lowercase());
        schemes.extend(found);
    }
    schemes
}

fn valid_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.contains(['/', ':', '\0']) || name.starts_with('.') {
        bail!("Enter a scheme name without slashes or colons");
    }
    Ok(name)
}

fn ensure_free(bundle: &Path, name: &str) -> Result<()> {
    if list(bundle).iter().any(|scheme| scheme.name.eq_ignore_ascii_case(name)) {
        bail!("A scheme named “{name}” already exists");
    }
    Ok(())
}

fn location(bundle: &Path, name: &str, shared: bool) -> Result<PathBuf> {
    let directory = if shared {
        shared_dir(bundle)
    } else {
        user_dir(bundle).context("Unknown user")?
    };
    fs::create_dir_all(&directory)?;
    Ok(directory.join(format!("{name}.xcscheme")))
}

pub fn set_shown(bundle: &Path, scheme: &Scheme, shown: bool) -> Result<()> {
    let mut management = read_management(bundle);
    if !management.is_object() {
        management = serde_json::json!({});
    }
    let states = management
        .as_object_mut()
        .expect("object")
        .entry("SchemeUserState")
        .or_insert_with(|| serde_json::json!({}));
    let state = states
        .as_object_mut()
        .context("Invalid scheme management")?
        .entry(state_key(&scheme.name, scheme.shared))
        .or_insert_with(|| serde_json::json!({}));
    state
        .as_object_mut()
        .context("Invalid scheme management")?
        .insert("isShown".into(), serde_json::Value::Bool(shown));
    write_management(bundle, &management)
}

/// Moves a scheme between the shared and the user folder.
pub fn set_shared(bundle: &Path, scheme: &Scheme, shared: bool) -> Result<()> {
    if scheme.shared == shared {
        return Ok(());
    }
    let destination = location(bundle, &scheme.name, shared)?;
    if destination.exists() {
        bail!("“{}” already exists there", scheme.name);
    }
    fs::rename(&scheme.path, &destination)?;
    // Move the scheme's user state (visibility, order) to its new key.
    let mut management = read_management(bundle);
    if let Some(states) = management["SchemeUserState"].as_object_mut()
        && let Some(state) = states.remove(&state_key(&scheme.name, scheme.shared))
    {
        states.insert(state_key(&scheme.name, shared), state);
        write_management(bundle, &management)?;
    }
    Ok(())
}

pub fn delete(scheme: &Scheme) -> Result<()> {
    fs::remove_file(&scheme.path).with_context(|| format!("Could not delete “{}”", scheme.name))
}

pub fn rename(bundle: &Path, scheme: &Scheme, name: &str) -> Result<()> {
    let name = valid_name(name)?;
    if name == scheme.name {
        return Ok(());
    }
    if !name.eq_ignore_ascii_case(&scheme.name) {
        ensure_free(bundle, name)?;
    }
    fs::rename(&scheme.path, location(bundle, name, scheme.shared)?)?;
    Ok(())
}

pub fn duplicate(bundle: &Path, scheme: &Scheme, name: &str) -> Result<PathBuf> {
    let name = valid_name(name)?;
    ensure_free(bundle, name)?;
    let destination = location(bundle, name, scheme.shared)?;
    fs::copy(&scheme.path, &destination)?;
    Ok(destination)
}

/// A name like "App Copy", "App Copy 2" that is not taken yet.
pub fn copy_name(bundle: &Path, name: &str) -> String {
    let taken = list(bundle);
    let free = |candidate: &str| {
        !taken
            .iter()
            .any(|scheme| scheme.name.eq_ignore_ascii_case(candidate))
    };
    let first = format!("{name} Copy");
    if free(&first) {
        return first;
    }
    (2..)
        .map(|number| format!("{name} Copy {number}"))
        .find(|candidate| free(candidate))
        .expect("an unused name")
}

// ---------------------------------------------------------------------------
// New schemes

fn container(bundle: &Path) -> String {
    format!(
        "container:{}",
        bundle
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    )
}

fn buildable_reference(target: &TargetInfo, container: &str) -> Element {
    Element::new(
        "BuildableReference",
        &[
            ("BuildableIdentifier", "primary"),
            ("BlueprintIdentifier", &target.id),
            ("BuildableName", &target.product_name),
            ("BlueprintName", &target.name),
            ("ReferencedContainer", container),
        ],
    )
}

fn runnable(target: &TargetInfo, container: &str) -> Element {
    if target.product_type.ends_with(".application")
        || target.product_type.ends_with(".tool")
    {
        Element::new("BuildableProductRunnable", &[("runnableDebuggingMode", "0")])
            .with(vec![buildable_reference(target, container)])
    } else {
        Element::new("MacroExpansion", &[]).with(vec![buildable_reference(target, container)])
    }
}

/// The scheme Xcode generates for a target.
pub fn template(bundle: &Path, target: &TargetInfo) -> Element {
    let container = container(bundle);
    let entry = Element::new(
        "BuildActionEntry",
        &[
            ("buildForTesting", "YES"),
            ("buildForRunning", "YES"),
            ("buildForProfiling", "YES"),
            ("buildForArchiving", "YES"),
            ("buildForAnalyzing", "YES"),
        ],
    )
    .with(vec![buildable_reference(target, &container)]);
    let debugger = ("selectedDebuggerIdentifier", "Xcode.DebuggerFoundation.Debugger.LLDB");
    let launcher = ("selectedLauncherIdentifier", "Xcode.DebuggerFoundation.Launcher.LLDB");
    Element::new("Scheme", &[("LastUpgradeVersion", "1600"), ("version", "1.7")]).with(vec![
        Element::new(
            "BuildAction",
            &[
                ("parallelizeBuildables", "YES"),
                ("buildImplicitDependencies", "YES"),
                ("buildArchitectures", "Automatic"),
            ],
        )
        .with(vec![Element::new("BuildActionEntries", &[]).with(vec![entry])]),
        Element::new(
            "TestAction",
            &[
                ("buildConfiguration", "Debug"),
                debugger,
                launcher,
                ("shouldUseLaunchSchemeArgsEnv", "YES"),
                ("shouldAutocreateTestPlan", "YES"),
            ],
        ),
        Element::new(
            "LaunchAction",
            &[
                ("buildConfiguration", "Debug"),
                debugger,
                launcher,
                ("launchStyle", "0"),
                ("useCustomWorkingDirectory", "NO"),
                ("ignoresPersistentStateOnLaunch", "NO"),
                ("debugDocumentVersioning", "YES"),
                ("debugServiceExtension", "internal"),
                ("allowLocationSimulation", "YES"),
            ],
        )
        .with(vec![runnable(target, &container)]),
        Element::new(
            "ProfileAction",
            &[
                ("buildConfiguration", "Release"),
                ("shouldUseLaunchSchemeArgsEnv", "YES"),
                ("savedToolIdentifier", ""),
                ("useCustomWorkingDirectory", "NO"),
                ("debugDocumentVersioning", "YES"),
            ],
        )
        .with(vec![runnable(target, &container)]),
        Element::new("AnalyzeAction", &[("buildConfiguration", "Debug")]),
        Element::new(
            "ArchiveAction",
            &[
                ("buildConfiguration", "Release"),
                ("revealArchiveInOrganizer", "YES"),
            ],
        ),
    ])
}

pub fn create(bundle: &Path, target: &TargetInfo, name: &str, shared: bool) -> Result<PathBuf> {
    let name = valid_name(name)?;
    ensure_free(bundle, name)?;
    let path = location(bundle, name, shared)?;
    fs::write(&path, template(bundle, target).to_xml())?;
    Ok(path)
}

// ---------------------------------------------------------------------------
// Editing

#[derive(Clone, Debug, PartialEq)]
pub struct BuildEntry {
    pub target_id: String,
    pub name: String,
    pub running: bool,
    pub testing: bool,
    pub profiling: bool,
    pub archiving: bool,
    pub analyzing: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Argument {
    pub value: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub enabled: bool,
}

/// The options the scheme editor shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub build: Vec<BuildEntry>,
    pub run_configuration: String,
    /// BlueprintIdentifier of the target launched by Run.
    pub run_target: Option<String>,
    pub arguments: Vec<Argument>,
    pub environment: Vec<Variable>,
    pub test_configuration: String,
    pub profile_configuration: String,
    pub analyze_configuration: String,
    pub archive_configuration: String,
    pub reveal_archive: bool,
}

fn yes(element: &Element, key: &str) -> bool {
    element.attr(key) == Some("YES")
}

fn flag(value: bool) -> &'static str {
    if value { "YES" } else { "NO" }
}

fn configuration(root: &Element, action: &str, fallback: &str) -> String {
    root.child(action)
        .and_then(|action| action.attr("buildConfiguration"))
        .unwrap_or(fallback)
        .to_owned()
}

pub fn read(path: &Path) -> Result<Settings> {
    let root = Element::parse(&fs::read_to_string(path)?)?;
    settings(&root)
}

pub fn settings(root: &Element) -> Result<Settings> {
    if root.name != "Scheme" {
        bail!("Not an Xcode scheme");
    }
    let build = root
        .child("BuildAction")
        .and_then(|action| action.child("BuildActionEntries"))
        .map(|entries| {
            entries
                .children
                .iter()
                .filter(|entry| entry.name == "BuildActionEntry")
                .filter_map(|entry| {
                    let reference = entry.child("BuildableReference")?;
                    Some(BuildEntry {
                        target_id: reference.attr("BlueprintIdentifier")?.to_owned(),
                        name: reference.attr("BlueprintName").unwrap_or("Target").to_owned(),
                        running: yes(entry, "buildForRunning"),
                        testing: yes(entry, "buildForTesting"),
                        profiling: yes(entry, "buildForProfiling"),
                        archiving: yes(entry, "buildForArchiving"),
                        analyzing: yes(entry, "buildForAnalyzing"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let launch = root.child("LaunchAction");
    let run_target = launch.and_then(|launch| {
        ["BuildableProductRunnable", "MacroExpansion"]
            .iter()
            .find_map(|name| launch.child(name))
            .and_then(|runnable| runnable.child("BuildableReference"))
            .and_then(|reference| reference.attr("BlueprintIdentifier"))
            .map(str::to_owned)
    });
    let arguments = launch
        .and_then(|launch| launch.child("CommandLineArguments"))
        .map(|list| {
            list.children
                .iter()
                .map(|argument| Argument {
                    value: argument.attr("argument").unwrap_or_default().to_owned(),
                    enabled: yes(argument, "isEnabled"),
                })
                .collect()
        })
        .unwrap_or_default();
    let environment = launch
        .and_then(|launch| launch.child("EnvironmentVariables"))
        .map(|list| {
            list.children
                .iter()
                .map(|variable| Variable {
                    name: variable.attr("key").unwrap_or_default().to_owned(),
                    value: variable.attr("value").unwrap_or_default().to_owned(),
                    enabled: yes(variable, "isEnabled"),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Settings {
        build,
        run_configuration: configuration(root, "LaunchAction", "Debug"),
        run_target,
        arguments,
        environment,
        test_configuration: configuration(root, "TestAction", "Debug"),
        profile_configuration: configuration(root, "ProfileAction", "Release"),
        analyze_configuration: configuration(root, "AnalyzeAction", "Debug"),
        archive_configuration: configuration(root, "ArchiveAction", "Release"),
        reveal_archive: root
            .child("ArchiveAction")
            .is_none_or(|archive| archive.attr("revealArchiveInOrganizer") != Some("NO")),
    })
}

/// Applies `settings` to the element tree, keeping everything else.
pub fn apply(root: &mut Element, settings: &Settings, bundle: &Path, targets: &[TargetInfo]) -> Result<()> {
    let container = container(bundle);
    let target_by_id = |id: &str| targets.iter().find(|target| target.id == id);

    // Build entries: keep existing elements (and their extra attributes).
    let entries = root.ensure_child("BuildAction").ensure_child("BuildActionEntries");
    let previous = std::mem::take(&mut entries.children);
    for entry in &settings.build {
        let mut element = previous
            .iter()
            .find(|old| {
                old.child("BuildableReference")
                    .and_then(|reference| reference.attr("BlueprintIdentifier"))
                    == Some(entry.target_id.as_str())
            })
            .cloned()
            .or_else(|| {
                target_by_id(&entry.target_id).map(|target| {
                    Element::new("BuildActionEntry", &[])
                        .with(vec![buildable_reference(target, &container)])
                })
            })
            .ok_or_else(|| anyhow!("Unknown target {}", entry.name))?;
        element.set_attr("buildForTesting", flag(entry.testing));
        element.set_attr("buildForRunning", flag(entry.running));
        element.set_attr("buildForProfiling", flag(entry.profiling));
        element.set_attr("buildForArchiving", flag(entry.archiving));
        element.set_attr("buildForAnalyzing", flag(entry.analyzing));
        entries.children.push(element);
    }

    for (action, value) in [
        ("TestAction", &settings.test_configuration),
        ("LaunchAction", &settings.run_configuration),
        ("ProfileAction", &settings.profile_configuration),
        ("AnalyzeAction", &settings.analyze_configuration),
        ("ArchiveAction", &settings.archive_configuration),
    ] {
        root.ensure_child(action).set_attr("buildConfiguration", value);
    }
    root.ensure_child("ArchiveAction")
        .set_attr("revealArchiveInOrganizer", flag(settings.reveal_archive));

    let launch = root.ensure_child("LaunchAction");
    if let Some(id) = &settings.run_target {
        let current = ["BuildableProductRunnable", "MacroExpansion"]
            .iter()
            .find_map(|name| launch.child(name))
            .and_then(|runnable| runnable.child("BuildableReference"))
            .and_then(|reference| reference.attr("BlueprintIdentifier"));
        if current != Some(id.as_str()) {
            let target = target_by_id(id).ok_or_else(|| anyhow!("Unknown run target"))?;
            let index = launch
                .children
                .iter()
                .position(|child| matches!(child.name.as_str(), "BuildableProductRunnable" | "MacroExpansion"));
            let replacement = runnable(target, &container);
            match index {
                Some(index) => launch.children[index] = replacement,
                None => launch.children.insert(0, replacement),
            }
        }
    }
    let arguments = launch.ensure_child("CommandLineArguments");
    arguments.children = settings
        .arguments
        .iter()
        .filter(|argument| !argument.value.trim().is_empty())
        .map(|argument| {
            Element::new(
                "CommandLineArgument",
                &[("argument", &argument.value), ("isEnabled", flag(argument.enabled))],
            )
        })
        .collect();
    let variables = settings
        .environment
        .iter()
        .filter(|variable| !variable.name.trim().is_empty())
        .map(|variable| {
            Element::new(
                "EnvironmentVariable",
                &[
                    ("key", variable.name.trim()),
                    ("value", &variable.value),
                    ("isEnabled", flag(variable.enabled)),
                ],
            )
        })
        .collect::<Vec<_>>();
    if variables.is_empty() {
        launch.children.retain(|child| child.name != "EnvironmentVariables");
    } else {
        launch.ensure_child("EnvironmentVariables").children = variables;
    }
    Ok(())
}

pub fn save(path: &Path, settings: &Settings, bundle: &Path, targets: &[TargetInfo]) -> Result<()> {
    let mut root = Element::parse(&fs::read_to_string(path)?)?;
    apply(&mut root, settings, bundle, targets)?;
    let xml = root.to_xml();
    // Never replace a scheme with something Xcode could not read back.
    settings_from(&xml)?;
    fs::write(path, xml)?;
    Ok(())
}

fn settings_from(xml: &str) -> Result<Settings> {
    settings(&Element::parse(xml)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example_target() -> (PathBuf, TargetInfo) {
        let bundle = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/iOS/PocketTasks.xcodeproj");
        let project = crate::xcodeproj::load(&bundle).unwrap();
        (bundle, project.targets[0].clone())
    }

    #[test]
    fn round_trips_example_scheme_unchanged_in_meaning() {
        let (bundle, _) = example_target();
        let path = bundle.join("xcshareddata/xcschemes/PocketTasks.xcscheme");
        let source = fs::read_to_string(&path).unwrap();
        let root = Element::parse(&source).unwrap();
        let written = root.to_xml();
        assert_eq!(Element::parse(&written).unwrap(), root);
        // Same layout as Xcode for the opening lines.
        assert!(written.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Scheme\n   LastUpgradeVersion = \"1600\"\n   version = \"1.7\">\n   <BuildAction\n"));
        let settings = settings(&root).unwrap();
        assert_eq!(settings.run_configuration, "Debug");
        assert_eq!(settings.profile_configuration, "Release");
        assert_eq!(settings.build[0].name, "PocketTasks");
        assert_eq!(settings.run_target.as_deref(), Some("1AB50367DB43DA3671BF59F7"));
    }

    #[test]
    fn edits_keep_unknown_elements_and_attributes() {
        let (bundle, target) = example_target();
        let mut root = template(&bundle, &target);
        root.ensure_child("LaunchAction")
            .children
            .push(Element::new("PreActions", &[("custom", "kept")]));
        let mut edited = settings(&root).unwrap();
        edited.run_configuration = "Release".into();
        edited.arguments = vec![Argument { value: "-FIRDebugEnabled".into(), enabled: true }];
        edited.environment = vec![Variable { name: "API_URL".into(), value: "https://a&b".into(), enabled: false }];
        edited.build[0].testing = false;
        apply(&mut root, &edited, &bundle, &[target]).unwrap();
        let reread = settings_from(&root.to_xml()).unwrap();
        assert_eq!(reread, edited);
        let launch = root.child("LaunchAction").unwrap();
        assert_eq!(launch.child("PreActions").and_then(|e| e.attr("custom")), Some("kept"));
        assert!(root.to_xml().contains("value = \"https://a&amp;b\""));
    }

    #[test]
    fn creates_lists_hides_shares_and_deletes_schemes() {
        let dir = tempfile::tempdir().unwrap();
        let (_, target) = example_target();
        let bundle = dir.path().join("PocketTasks.xcodeproj");
        fs::create_dir(&bundle).unwrap();
        let path = create(&bundle, &target, "Staging", true).unwrap();
        assert!(path.starts_with(bundle.join("xcshareddata")));
        assert!(create(&bundle, &target, "staging", true).is_err());
        let staging = list(&bundle).into_iter().find(|s| s.name == "Staging").unwrap();
        assert!(staging.shared && staging.shown);

        set_shown(&bundle, &staging, false).unwrap();
        let staging = list(&bundle).into_iter().find(|s| s.name == "Staging").unwrap();
        assert!(!staging.shown);

        set_shared(&bundle, &staging, false).unwrap();
        let staging = list(&bundle).into_iter().find(|s| s.name == "Staging").unwrap();
        assert!(!staging.shared && !staging.shown, "{staging:?}");
        let states = read_management(&bundle)["SchemeUserState"].clone();
        assert!(states.get("Staging.xcscheme_^#shared#^_").is_none(), "{states}");

        assert_eq!(copy_name(&bundle, "Staging"), "Staging Copy");
        duplicate(&bundle, &staging, "Staging Copy").unwrap();
        rename(&bundle, &staging, "QA").unwrap();
        let names = list(&bundle).into_iter().map(|s| s.name).collect::<Vec<_>>();
        assert_eq!(names, ["QA", "Staging Copy"]);
        let qa = list(&bundle).into_iter().find(|s| s.name == "QA").unwrap();
        delete(&qa).unwrap();
        assert_eq!(list(&bundle).len(), 1);
    }
}
