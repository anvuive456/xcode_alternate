mod declaration;
mod native;
mod remote;
mod sim_screen;
pub mod simulator;
pub mod target;

pub use declaration::{Declaration, Layout, find};
pub use native::{Appearance, Chrome, NativePreview};
pub use remote::RemotePreview;
pub use sim_screen::SimulatorScreen;
pub use target::Target;

use futures::channel::mpsc::UnboundedSender;
use gpui_kit::{Bounds, Pixels, Size, Window};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::{
    fs, io,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime},
};
use tempfile::TempDir;

static COMMANDS: AtomicUsize = AtomicUsize::new(0);
const COMPILE_TIMEOUT: Duration = Duration::from_secs(120);

/// Where a preview runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    /// A helper process draws the preview over the canvas. Crashes stay there.
    MacIsolated,
    /// The preview's views live inside the IDE process.
    MacInProcess,
    /// A Mac Catalyst helper process draws the preview with UIKit over the
    /// canvas: it looks like iOS and needs no simulator.
    IosCanvas,
    /// An app installed and launched on an iOS Simulator device.
    Simulator { udid: String, name: String },
}

impl Destination {
    pub fn label(&self) -> String {
        match self {
            Destination::MacIsolated => "My Mac".into(),
            Destination::MacInProcess => "My Mac (in IDE process)".into(),
            Destination::IosCanvas => "iOS (Canvas)".into(),
            Destination::Simulator { name, .. } => name.clone(),
        }
    }

    pub fn is_simulator(&self) -> bool {
        matches!(self, Destination::Simulator { .. })
    }

    /// Whether the preview uses UIKit, so it looks like iOS.
    pub fn is_ios(&self) -> bool {
        matches!(self, Destination::IosCanvas | Destination::Simulator { .. })
    }

    fn sdk(&self) -> Sdk {
        match self {
            Destination::MacIsolated | Destination::MacInProcess => Sdk::Mac,
            Destination::IosCanvas => Sdk::Catalyst,
            Destination::Simulator { .. } => Sdk::Simulator,
        }
    }
}

/// What a preview is compiled for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Sdk {
    Mac,
    Simulator,
    /// iOS code built to run as a Mac process (Mac Catalyst).
    Catalyst,
}

impl Sdk {
    fn triple(self, deployment: &str) -> Option<String> {
        let arch = std::env::consts::ARCH;
        match self {
            Sdk::Mac => None,
            Sdk::Simulator => Some(format!("{arch}-apple-ios{deployment}-simulator")),
            Sdk::Catalyst => Some(format!("{arch}-apple-ios{deployment}-macabi")),
        }
    }

    /// `xcrun swiftc` with the target and search paths of this SDK.
    fn swiftc(self, deployment: &str) -> io::Result<Command> {
        let mut command = Command::new("xcrun");
        match self {
            Sdk::Mac => {
                command.arg("swiftc");
            }
            Sdk::Simulator => {
                command.args(["--sdk", "iphonesimulator", "swiftc"]);
            }
            Sdk::Catalyst => {
                // The UIKit of Mac Catalyst lives in the macOS SDK, in a
                // folder the compiler does not search by itself.
                let sdk = mac_sdk()?;
                let support = sdk.join("System/iOSSupport");
                command
                    .arg("swiftc")
                    .arg("-sdk")
                    .arg(&sdk)
                    .arg("-Fsystem")
                    .arg(support.join("System/Library/Frameworks"))
                    .arg("-I")
                    .arg(support.join("usr/lib/swift"))
                    .arg("-L")
                    .arg(support.join("usr/lib/swift"));
            }
        }
        if let Some(triple) = self.triple(deployment) {
            command.args(["-target", &triple]);
        }
        Ok(command)
    }
}

fn mac_sdk() -> io::Result<PathBuf> {
    static SDK: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    SDK.get_or_init(|| {
        let shown = Command::new("xcrun")
            .args(["--sdk", "macosx", "--show-sdk-path"])
            .output()
            .ok()
            .filter(|shown| shown.status.success())?;
        let path = String::from_utf8_lossy(&shown.stdout).trim().to_owned();
        (!path.is_empty()).then(|| PathBuf::from(path))
    })
    .clone()
    .ok_or_else(|| io::Error::other("The macOS SDK was not found. Install Xcode."))
}

/// Whether a failed iOS (Canvas) build points at code that cannot build for
/// Mac Catalyst at all, as opposed to an ordinary mistake in the source.
pub fn needs_simulator(output: &str) -> bool {
    output
        .lines()
        .filter(|line| line.contains("error:"))
        .any(|line| {
            // A misspelled import fails everywhere; one that iOS has does not.
            let ios_only_module = line
                .split_once("no such module '")
                .and_then(|(_, rest)| rest.split('\'').next())
                .is_some_and(ios_sdk_has_module);
            ios_only_module
                || line.contains("unavailable in Mac Catalyst")
                || line.contains("not available in Mac Catalyst")
                || line.contains("unavailable in macCatalyst")
                // A binary framework without a Mac Catalyst slice.
                || line.contains("-macabi")
        })
}

fn ios_sdk_has_module(module: &str) -> bool {
    static SDK: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    let sdk = SDK.get_or_init(|| {
        let shown = Command::new("xcrun")
            .args(["--sdk", "iphonesimulator", "--show-sdk-path"])
            .output()
            .ok()
            .filter(|shown| shown.status.success())?;
        let path = String::from_utf8_lossy(&shown.stdout).trim().to_owned();
        (!path.is_empty()).then(|| PathBuf::from(path))
    });
    sdk.as_ref().is_some_and(|sdk| {
        sdk.join(format!("System/Library/Frameworks/{module}.framework")).exists()
            || sdk.join(format!("usr/lib/swift/{module}.swiftmodule")).exists()
    })
}

pub struct Request {
    pub source: String,
    pub file: PathBuf,
    pub index: usize,
    /// Unsaved editor buffers by path.
    pub overrides: HashMap<PathBuf, String>,
    pub destination: Destination,
}

pub struct Build {
    pub artifact: io::Result<Artifact>,
    pub output: String,
    pub target: Target,
}

pub struct Artifact {
    /// The macOS preview library, or the iOS app executable.
    pub library: PathBuf,
    /// Helper executable inside a bundle with the target's resources (isolated
    /// macOS and iOS canvas), or the `.app` bundle for iOS Simulator.
    pub app: Option<PathBuf>,
    /// Compiled resources for the iOS preview app (asset catalogs and files).
    pub resources: Option<PathBuf>,
    /// Libraries the preview links against, placed next to it.
    pub support: Vec<PathBuf>,
    _directory: TempDir,
}

impl Artifact {
    /// Scratch folder that lives as long as the artifact.
    pub fn directory(&self) -> &Path {
        self._directory.path()
    }
}

/// Finds where `text`, shown by a preview, comes from: a string literal equal
/// to it, else a literal containing its longest word (for interpolated text).
/// Returns a 1-based line and column.
pub fn locate_text(text: &str, files: &[(PathBuf, String)]) -> Option<(PathBuf, u32, u32)> {
    let text = text.trim();
    let position = |source: &str, offset: usize| {
        let before = &source[..offset];
        let line = before.matches('\n').count() as u32 + 1;
        let column = (offset - before.rfind('\n').map_or(0, |at| at + 1)) as u32 + 1;
        (line, column)
    };
    let exact = format!("\"{text}\"");
    for (path, source) in files {
        if let Some(offset) = source.find(&exact) {
            let (line, column) = position(source, offset);
            return Some((path.clone(), line, column));
        }
    }
    let mut words = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() >= 3 && !word.chars().all(char::is_numeric))
        .collect::<Vec<_>>();
    words.sort_by_key(|word| std::cmp::Reverse(word.chars().count()));
    for word in words {
        for (path, source) in files {
            let mut offset = 0;
            for line in source.split_inclusive('\n') {
                // An odd number of quotes before the word puts it inside a literal.
                if let Some((at, _)) = line
                    .match_indices(word)
                    .find(|(at, _)| line[..*at].matches('"').count() % 2 == 1)
                {
                    let (line, column) = position(source, offset + at);
                    return Some((path.clone(), line, column));
                }
                offset += line.len();
            }
        }
    }
    None
}

/// Messages from a running preview host.
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    Ready,
    /// A helper process drew its first frame and made the preview visible.
    Shown,
    /// The ideal content size was measured for a layout direction.
    Fitted,
    /// Selectable mode: the text or label of the clicked element.
    Selected(String),
    /// A line the preview printed.
    Log(String),
    /// The helper process ended; the text describes how.
    Exited(String),
}

/// A loaded preview, shown either in this process or by a helper process.
pub enum Host {
    Local(NativePreview),
    Remote(RemotePreview),
    /// An iOS Simulator screen streamed into the canvas.
    Simulator(SimulatorScreen),
}

impl Host {
    pub fn mount(
        &self,
        slot: usize,
        frame: Bounds<Pixels>,
        logical: Size<Pixels>,
        appearance: Appearance,
        chrome: Chrome,
        window: &Window,
    ) {
        // Whole points: subpixel jitter would otherwise resend placements.
        let frame = Bounds {
            origin: gpui_kit::point(frame.origin.x.round(), frame.origin.y.round()),
            size: Size {
                width: frame.size.width.round().max(gpui_kit::px(1.)),
                height: frame.size.height.round().max(gpui_kit::px(1.)),
            },
        };
        match self {
            Host::Local(host) => host.mount(slot, frame, logical, appearance, chrome, window),
            Host::Remote(host) => host.mount(slot, frame, logical, appearance, chrome, window),
            Host::Simulator(screen) => screen.mount(slot, frame, logical, chrome, window),
        }
    }

    /// Hides instances from `count` on.
    pub fn retain(&self, count: usize) {
        match self {
            Host::Local(host) => host.retain(count),
            Host::Remote(host) => host.retain(count),
            Host::Simulator(screen) => screen.retain(count),
        }
    }

    pub fn unmount(&self) {
        self.retain(0);
    }

    /// Recreates every instance with fresh `@State`.
    pub fn reset(&self) {
        match self {
            Host::Local(host) => host.reset(),
            Host::Remote(host) => host.reset(),
            // Reinstalling the app resets simulator state.
            Host::Simulator(_) => {}
        }
    }

    /// The content's ideal size, or `None` while a helper process measures it.
    pub fn fitting_size(&self, right_to_left: bool, limit: Size<Pixels>) -> Option<Size<Pixels>> {
        match self {
            Host::Local(host) => Some(host.fitting_size(right_to_left, limit)),
            Host::Remote(host) => host.fitting_size(right_to_left, limit),
            Host::Simulator(_) => None,
        }
    }

    pub fn set_select_mode(&self, enabled: bool) {
        match self {
            Host::Local(host) => host.set_select_mode(enabled),
            Host::Remote(host) => host.set_select_mode(enabled),
            Host::Simulator(_) => {}
        }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, Host::Remote(_))
    }

    /// Screen size in points of a streamed simulator, once known.
    pub fn screen_size(&self) -> Option<(f32, f32)> {
        match self {
            Host::Simulator(screen) => screen.size(),
            _ => None,
        }
    }

    /// The simulator device this host streams, if any.
    pub fn simulator_udid(&self) -> Option<&str> {
        match self {
            Host::Simulator(screen) => Some(screen.udid()),
            _ => None,
        }
    }

    /// Loads a successful macOS or iOS canvas build for `destination`.
    pub fn load(
        artifact: Artifact,
        destination: &Destination,
        events: UnboundedSender<HostEvent>,
    ) -> anyhow::Result<Self> {
        match (destination, &artifact.app) {
            (Destination::MacIsolated | Destination::IosCanvas, Some(_)) => {
                Ok(Host::Remote(RemotePreview::launch(artifact, events)?))
            }
            _ => Ok(Host::Local(NativePreview::load(&artifact.library, events)?)),
        }
    }
}

fn run(
    command: &mut Command,
    dir: &Path,
    output: &mut String,
    timeout: Duration,
) -> io::Result<()> {
    use std::fmt::Write as _;
    use std::io::{Read, Seek, SeekFrom};

    let _ = writeln!(output, "$ {command:?}");
    let log = dir.join(format!("output-{}", COMMANDS.fetch_add(1, Ordering::Relaxed)));
    let file = fs::File::create(&log)?;
    let mut child = command
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(file)
        .spawn()?;
    let start = Instant::now();
    let result = loop {
        if let Some(status) = child.try_wait()? {
            break if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(status.to_string()))
            };
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            break Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Timed out after {} seconds", timeout.as_secs()),
            ));
        }
        thread::sleep(Duration::from_millis(40));
    };
    let mut file = fs::File::open(log)?;
    let length = file.metadata()?.len();
    const MAX_OUTPUT: u64 = 256 * 1024;
    if length > MAX_OUTPUT {
        file.seek(SeekFrom::Start(length - MAX_OUTPUT))?;
        output.push_str("… earlier output truncated …\n");
    }
    let mut bytes = Vec::new();
    file.take(MAX_OUTPUT).read_to_end(&mut bytes)?;
    let message = String::from_utf8_lossy(&bytes);
    if !message.is_empty() {
        output.push_str(&message);
        if !message.ends_with('\n') {
            output.push('\n');
        }
    }
    result.map_err(|error| {
        if message.trim().is_empty() {
            error
        } else {
            io::Error::new(error.kind(), message.into_owned())
        }
    })
}

/// Builds preview `request.index`. Other Swift files of the file's target are
/// compiled alongside it, using unsaved editor buffers where available.
pub fn build(request: &Request) -> Build {
    let mut output = String::new();
    let file = &request.file;
    let target = target::resolve(file);
    let others = target
        .sources
        .iter()
        .filter(|path| *path != file)
        .filter_map(|path| {
            let text = match request.overrides.get(path) {
                Some(text) => text.clone(),
                None => fs::read_to_string(path).ok()?,
            };
            Some((path.clone(), text))
        })
        .collect::<Vec<_>>();
    output.push_str(&format!("Target: {}\n", target.describe()));
    if !others.is_empty() {
        output.push_str(&format!(
            "Including {} other Swift file{} from {}\n",
            others.len(),
            if others.len() == 1 { "" } else { "s" },
            target.directory.display()
        ));
    }
    // Swift packages and dependency targets of an Xcode target come first.
    let linked = match link_dependencies(
        &target,
        request.destination.sdk(),
        &request.overrides,
        true,
        &mut output,
    ) {
        Ok(linked) => linked.unwrap_or_default(),
        Err(error) => {
            if !output.contains(&error.to_string()) {
                output.push_str(&format!("{error}\n"));
            }
            return Build {
                artifact: Err(error),
                output,
                target,
            };
        }
    };
    // Precompile the other files once; each edit then compiles one file.
    let module = (target.package.is_none() && !others.is_empty())
        .then(|| target_module(request, &target, &others, &linked, &mut output))
        .flatten();
    if let Some(module) = &module {
        let mut attempt = String::new();
        let artifact = compile(request, &target, &linked, &[], Some(module), &mut attempt);
        if artifact.is_ok() {
            output.push_str(&attempt);
            return Build {
                artifact,
                output,
                target,
            };
        }
        // Retry in one compilation; keep whichever diagnostics are clearer.
        let mut full = String::new();
        let artifact = compile(request, &target, &linked, &others, None, &mut full);
        if artifact.is_ok() {
            output.push_str(&attempt);
            output.push_str("\nBuilt without the precompiled target module instead.\n");
            output.push_str(&full);
            if let Ok(mut skip) = NO_MODULE.lock() {
                skip.insert(target.directory.clone());
            }
        } else {
            output.push_str(&full);
        }
        if let Err(error) = &artifact
            && !output.contains(&error.to_string())
        {
            output.push_str(&format!("{error}\n"));
        }
        return Build {
            artifact,
            output,
            target,
        };
    }
    let mut artifact = compile(request, &target, &linked, &others, None, &mut output);
    // A target may contain files that only build for another platform. When
    // every error is outside the previewed file, fall back to the file alone.
    if artifact.is_err()
        && !others.is_empty()
        && target.package.is_none()
        && !output.contains(&format!("{}:", file.display()))
        && !output.contains("Timed out")
    {
        output.push_str(
            "\nOther files in the target failed to build here. Retrying with this file only.\n",
        );
        artifact = compile(request, &target, &linked, &[], None, &mut output);
    }
    if let Err(error) = &artifact
        && !output.contains(&error.to_string())
    {
        output.push_str(&format!("{error}\n"));
    }
    Build {
        artifact,
        output,
        target,
    }
}

/// Generated Swift for the selected preview: the edited file with macros
/// removed plus a view wrapping the preview body, with line mappings back to
/// the original file.
fn preview_input(source: &str, file: &Path, index: usize) -> io::Result<String> {
    let declarations = find(source);
    let selected = declarations
        .get(index)
        .ok_or_else(|| io::Error::other("No SwiftUI #Preview declaration found"))?;
    let mut code = strip_entry_points(source);
    let escaped_path = escape(file);
    code.insert_str(
        0,
        &format!("#sourceLocation(file: \"{escaped_path}\", line: 1)\n"),
    );
    let body_start = selected.body.start + 1;
    let mut body = source[body_start..selected.body.end - 1].to_owned();
    code.push_str(
        "\n#sourceLocation()\n@MainActor private struct AlternatePreviewContentView: SwiftUI.View {\n",
    );
    for property in &selected.properties {
        let start = property.range.start;
        let mut declaration = source[property.range.clone()].to_owned();
        declaration.replace_range(
            property.annotation.start - start..property.annotation.end - start,
            "",
        );
        code.push_str(&format!(
            "#sourceLocation(file: \"{escaped_path}\", line: {})\n{declaration}\n#sourceLocation()\n",
            property.line
        ));
    }
    for property in selected.properties.iter().rev() {
        body.replace_range(
            property.range.start - body_start..property.range.end - body_start,
            &blank(&source[property.range.clone()]),
        );
    }
    code.push_str(&format!(
        "@SwiftUI.ViewBuilder var body: some SwiftUI.View {{\n#sourceLocation(file: \"{escaped_path}\", line: {})\n{body}\n#sourceLocation()\n}}\n}}\n@MainActor func alternatePreviewContent() -> some SwiftUI.View {{ AlternatePreviewContentView() }}\n",
        selected.body_line,
    ));
    Ok(code)
}

fn compile(
    request: &Request,
    target: &Target,
    linked: &Linked,
    others: &[(PathBuf, String)],
    module_dependency: Option<&TargetModule>,
    output: &mut String,
) -> io::Result<Artifact> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let module = format!(
        "AlternatePreview_{}",
        root.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .replace(|c: char| !c.is_ascii_alphanumeric(), "_")
    );
    let sdk = request.destination.sdk();
    let deployment = deployment_at_least(target.deployment.as_deref(), "17.0");
    let mut inputs = vec![root.join("PreviewInput.swift"), root.join("PreviewHost.swift")];
    let mut input = preview_input(&request.source, &request.file, request.index)?;
    if let Some(dependency) = module_dependency {
        // Other target files come from the precompiled module, internal
        // declarations included. Types in this file shadow stale copies.
        input.insert_str(0, &format!("@testable import {}\n", dependency.name));
    }
    fs::write(&inputs[0], input)?;
    fs::write(
        &inputs[1],
        match sdk {
            Sdk::Mac => include_str!("../swift/preview/host.swift"),
            Sdk::Simulator => include_str!("../swift/preview/ios_entry.swift"),
            Sdk::Catalyst => include_str!("../swift/preview/ios_canvas.swift"),
        },
    )?;
    for (number, (path, text)) in others.iter().enumerate() {
        let input = root.join(format!("Target{number}.swift"));
        fs::write(
            &input,
            format!(
                "#sourceLocation(file: \"{}\", line: 1)\n{}",
                escape(path),
                strip_entry_points(text)
            ),
        )?;
        inputs.push(input);
    }
    let mut extra: Vec<OsString> = Vec::new();
    let mut support = Vec::new();
    if let Some(dependency) = module_dependency {
        let library = format!("lib{}.dylib", dependency.name);
        fs::copy(dependency.dir.join(&library), root.join(&library))?;
        support.push(root.join(&library));
        for flag in [
            "-I".into(),
            dependency.dir.clone().into_os_string(),
            "-L".into(),
            dependency.dir.clone().into_os_string(),
            format!("-l{}", dependency.name).into(),
            "-Xlinker".into(),
            "-rpath".into(),
            "-Xlinker".into(),
            "@loader_path".into(),
        ] {
            extra.push(flag);
        }
    }
    extra.extend(linked.imports.iter().cloned());
    extra.extend(linked.links.iter().cloned());
    if let Some(package) = &target.package {
        let prepared = prepare_package(package, sdk, &deployment, root, output)?;
        inputs.extend(prepared.sources);
        extra.extend(prepared.flags);
    }

    let library = root.join("preview.dylib");
    run(
        sdk.swiftc(&deployment)?
            .args(["-parse-as-library", "-emit-library", "-module-name", &module])
            .args(&target.swift_flags)
            .args(&extra)
            .args(&inputs)
            .arg("-o")
            .arg(&library),
        root,
        output,
        COMPILE_TIMEOUT,
    )?;
    // The simulator gets a library for the persistent preview app (see
    // simulator::present); the helper processes get a bundle to run from.
    let mut resources = None;
    if sdk == Sdk::Simulator && !target.resources.is_empty() {
        let folder = root.join("Resources");
        fs::create_dir_all(&folder)?;
        bundle_resources(&target.resources, &folder, sdk, &deployment, root, output);
        resources = Some(folder);
    }
    let app = match request.destination {
        Destination::MacIsolated => Some(host_bundle(target, root, output)?),
        Destination::IosCanvas => Some(canvas_bundle(target, root, output)?),
        Destination::MacInProcess | Destination::Simulator { .. } => None,
    };
    Ok(Artifact {
        library,
        app,
        resources,
        support,
        _directory: dir,
    })
}

/// Other files of a target, compiled once into a module the preview imports.
pub struct TargetModule {
    pub name: String,
    pub dir: PathBuf,
}

/// Targets whose previews did not build against their module this session.
static NO_MODULE: Mutex<std::collections::BTreeSet<PathBuf>> =
    Mutex::new(std::collections::BTreeSet::new());
/// Module variants that failed to build, by name, so they are not retried.
static FAILED_MODULES: Mutex<std::collections::BTreeSet<String>> =
    Mutex::new(std::collections::BTreeSet::new());
static MODULE_LOCK: Mutex<()> = Mutex::new(());

/// The precompiled module of the target's other files, building it when its
/// sources changed. When those files use types of the previewed file, the
/// module includes the previewed file as saved on disk. `None` when no module
/// builds; the caller then compiles everything together.
fn target_module(
    request: &Request,
    target: &Target,
    others: &[(PathBuf, String)],
    linked: &Linked,
    output: &mut String,
) -> Option<TargetModule> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    if NO_MODULE.lock().ok()?.contains(&target.directory) {
        return None;
    }
    let sdk = request.destination.sdk();
    let deployment = deployment_at_least(target.deployment.as_deref(), "17.0");
    let triple = sdk.triple(&deployment);
    let saved = fs::read_to_string(&request.file).ok();
    let mut variants = vec![others.to_vec()];
    if let Some(saved) = saved {
        let mut with_file = others.to_vec();
        with_file.push((request.file.clone(), saved));
        variants.push(with_file);
    }
    let home = std::env::var_os("HOME")?;
    let cache = PathBuf::from(home).join("Library/Caches/Alternate Xcode/modules");
    let _guard = MODULE_LOCK.lock();
    for files in variants {
        let mut hasher = DefaultHasher::new();
        (&triple, &target.swift_flags, include_str!("../swift/preview/host.swift")).hash(&mut hasher);
        linked.stamp.hash(&mut hasher);
        for (path, text) in &files {
            (path, strip_entry_points(text)).hash(&mut hasher);
        }
        let name = format!("AlternateTarget{:016x}", hasher.finish());
        let dir = cache.join(&name);
        if dir.join(format!("lib{name}.dylib")).is_file() {
            output.push_str(&format!(
                "Using the precompiled module of {} other file{}.\n",
                others.len(),
                if others.len() == 1 { "" } else { "s" }
            ));
            return Some(TargetModule { name, dir });
        }
        if FAILED_MODULES.lock().ok()?.contains(&name) {
            continue;
        }
        let work = tempfile::tempdir().ok()?;
        let mut inputs = Vec::new();
        for (number, (path, text)) in files.iter().enumerate() {
            let input = work.path().join(format!("Target{number}.swift"));
            fs::write(
                &input,
                format!("#sourceLocation(file: \"{}\", line: 1)\n{}", escape(path), strip_entry_points(text)),
            )
            .ok()?;
            inputs.push(input);
        }
        let mut command = sdk.swiftc(&deployment).ok()?;
        command
            .args(["-parse-as-library", "-emit-library", "-emit-module", "-enable-testing"])
            .args(["-module-name", &name, "-emit-module-path"])
            .arg(work.path().join(format!("{name}.swiftmodule")))
            .args(&target.swift_flags)
            .args(&linked.imports)
            .args(&linked.links)
            .args(&inputs)
            .arg("-o")
            .arg(work.path().join(format!("lib{name}.dylib")))
            .args(["-Xlinker", "-install_name", "-Xlinker"])
            .arg(format!("@rpath/lib{name}.dylib"));
        let mut log = String::new();
        let started = Instant::now();
        if run(&mut command, work.path(), &mut log, Duration::from_secs(300)).is_err() {
            if let Ok(mut failed) = FAILED_MODULES.lock() {
                failed.insert(name);
            }
            continue;
        }
        output.push_str(&format!(
            "Precompiled {} other file{} into a module in {:.1}s; later edits compile this file only.\n",
            others.len(),
            if others.len() == 1 { "" } else { "s" },
            started.elapsed().as_secs_f64()
        ));
        fs::create_dir_all(&cache).ok()?;
        let staged = work.path().join("module");
        fs::create_dir(&staged).ok()?;
        for entry in fs::read_dir(work.path()).ok()?.flatten() {
            let file = entry.file_name();
            let file = file.to_string_lossy();
            if file.starts_with(&name) || file.starts_with(&format!("lib{name}")) {
                fs::rename(entry.path(), staged.join(entry.file_name())).ok()?;
            }
        }
        let _ = fs::remove_dir_all(&dir);
        fs::rename(&staged, &dir).ok()?;
        return Some(TargetModule { name, dir });
    }
    None
}

fn deployment_at_least(value: Option<&str>, minimum: &str) -> String {
    let parse = |text: &str| -> Vec<u32> {
        text.split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    match value {
        Some(value) if parse(value) > parse(minimum) => value.to_owned(),
        _ => minimum.to_owned(),
    }
}

pub(crate) const IOS_BUNDLE_ID: &str = "dev.alternatexcode.preview";

pub(crate) fn ios_info_plist(deployment: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{IOS_BUNDLE_ID}</string>
<key>CFBundleExecutable</key><string>AlternatePreview</string>
<key>CFBundleName</key><string>Preview</string>
<key>CFBundleDisplayName</key><string>Preview</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>1.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleSupportedPlatforms</key><array><string>iPhoneSimulator</string></array>
<key>LSRequiresIPhoneOS</key><true/>
<key>MinimumOSVersion</key><string>{deployment}</string>
<key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>
<key>UILaunchScreen</key><dict/>
<key>UISupportedInterfaceOrientations</key><array><string>UIInterfaceOrientationPortrait</string><string>UIInterfaceOrientationLandscapeLeft</string><string>UIInterfaceOrientationLandscapeRight</string></array>
<key>UISupportedInterfaceOrientations~ipad</key><array><string>UIInterfaceOrientationPortrait</string><string>UIInterfaceOrientationPortraitUpsideDown</string><string>UIInterfaceOrientationLandscapeLeft</string><string>UIInterfaceOrientationLandscapeRight</string></array>
</dict></plist>
"#
    )
}

/// Copies resources into `destination`, compiling asset catalogs with actool
/// for `sdk`. `deployment` is the iOS version and only matters on Simulator.
/// Failures are reported in the output and do not stop the preview.
fn bundle_resources(
    resources: &[PathBuf],
    destination: &Path,
    sdk: Sdk,
    deployment: &str,
    work: &Path,
    output: &mut String,
) {
    let mut catalogs = Vec::new();
    for resource in resources {
        if resource.extension().is_some_and(|ext| ext == "xcassets") {
            catalogs.push(resource.clone());
            continue;
        }
        let Some(name) = resource.file_name() else {
            continue;
        };
        if let Err(error) = copy_recursively(resource, &destination.join(name)) {
            output.push_str(&format!(
                "warning: could not copy resource {}: {error}\n",
                resource.display()
            ));
        }
    }
    if catalogs.is_empty() {
        return;
    }
    let mut command = Command::new("xcrun");
    command
        .args(["actool", "--compile"])
        .arg(destination)
        .args(["--output-partial-info-plist"])
        .arg(work.join("assets-info.plist"));
    match sdk {
        Sdk::Simulator => command.args([
            "--platform",
            "iphonesimulator",
            "--minimum-deployment-target",
            deployment,
            "--target-device",
            "iphone",
            "--target-device",
            "ipad",
        ]),
        Sdk::Mac => command.args(["--platform", "macosx", "--minimum-deployment-target", "13.0"]),
        // A Mac Catalyst app is a Mac bundle whose assets are read by UIKit.
        Sdk::Catalyst => command.args([
            "--platform",
            "macosx",
            "--ui-framework-family",
            "uikit",
            "--target-device",
            "ipad",
            "--minimum-deployment-target",
            "14.0",
        ]),
    };
    command.args(&catalogs);
    if run(&mut command, work, output, COMPILE_TIMEOUT).is_err() {
        output.push_str("warning: asset catalogs were not compiled; images and colors from them will be missing.\n");
    }
}

fn copy_recursively(from: &Path, to: &Path) -> io::Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_recursively(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(from, to).map(|_| ())
    }
}

/// Creates `PreviewHost.app` holding the helper executable and the target's
/// resources, so `Bundle.main` finds them in the preview process.
fn host_bundle(target: &Target, root: &Path, output: &mut String) -> io::Result<PathBuf> {
    let host = host_executable(output)?;
    let contents = root.join("PreviewHost.app/Contents");
    let resources = contents.join("Resources");
    fs::create_dir_all(contents.join("MacOS"))?;
    fs::create_dir_all(&resources)?;
    let executable = contents.join("MacOS/AlternatePreviewHost");
    fs::copy(&host, &executable)?;
    fs::write(
        contents.join("Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.alternatexcode.preview-host</string>
<key>CFBundleExecutable</key><string>AlternatePreviewHost</string>
<key>CFBundleName</key><string>Alternate Xcode Preview</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
"#,
    )?;
    bundle_resources(&target.resources, &resources, Sdk::Mac, "", root, output);
    Ok(executable)
}

/// Creates `PreviewHost.app` for the iOS canvas: the Mac Catalyst helper, the
/// AppKit library it loads from beside itself and the target's resources.
/// The iPad device family is what makes UIKit draw iOS controls.
fn canvas_bundle(target: &Target, root: &Path, output: &mut String) -> io::Result<PathBuf> {
    let host = canvas_host_executable(output)?;
    let bridge = canvas_bridge_library(output)?;
    let contents = root.join("PreviewHost.app/Contents");
    let resources = contents.join("Resources");
    fs::create_dir_all(contents.join("MacOS"))?;
    fs::create_dir_all(&resources)?;
    let executable = contents.join("MacOS/AlternateCanvasHost");
    fs::copy(&host, &executable)?;
    fs::copy(&bridge, contents.join("MacOS/libAlternateCanvasBridge.dylib"))?;
    fs::write(
        contents.join("Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.alternatexcode.canvas-host</string>
<key>CFBundleExecutable</key><string>AlternateCanvasHost</string>
<key>CFBundleName</key><string>Alternate Xcode Preview</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
<key>UIDeviceFamily</key><array><integer>2</integer></array>
<key>UIApplicationSceneManifest</key><dict><key>UIApplicationSupportsMultipleScenes</key><true/></dict>
</dict></plist>
"#,
    )?;
    bundle_resources(&target.resources, &resources, Sdk::Catalyst, "", root, output);
    Ok(executable)
}

static HOST_LOCK: Mutex<()> = Mutex::new(());

const OVERLAY_SOURCE: &str = include_str!("../swift/helpers/overlay.swift");
const PROTOCOL_SOURCE: &str = include_str!("../swift/helpers/protocol.swift");

/// The preview helper executable, compiled once per version of its source.
pub fn host_executable(output: &mut String) -> io::Result<PathBuf> {
    helper_binary(
        "AlternatePreviewHost",
        &[
            ("main.swift", include_str!("../swift/helpers/remote_host.swift")),
            ("overlay.swift", OVERLAY_SOURCE),
            ("protocol.swift", PROTOCOL_SOURCE),
        ],
        Sdk::Mac.swiftc("")?,
        "Building the preview host (first run only)…",
        output,
    )
}

/// The helper that shows an iOS Simulator screen in the canvas.
pub fn bridge_executable(output: &mut String) -> io::Result<PathBuf> {
    helper_binary(
        "AlternateSimBridge",
        &[
            ("main.swift", include_str!("../swift/helpers/sim_bridge.swift")),
            ("overlay.swift", OVERLAY_SOURCE),
            ("protocol.swift", PROTOCOL_SOURCE),
        ],
        Sdk::Mac.swiftc("")?,
        "Building the simulator screen bridge (first run only)…",
        output,
    )
}

/// The Mac Catalyst helper that draws an iOS preview over the canvas.
fn canvas_host_executable(output: &mut String) -> io::Result<PathBuf> {
    helper_binary(
        "AlternateCanvasHost",
        &[
            ("main.swift", include_str!("../swift/helpers/canvas_host.swift")),
            ("protocol.swift", PROTOCOL_SOURCE),
        ],
        Sdk::Catalyst.swiftc("17.0")?,
        "Building the iOS canvas host (first run only)…",
        output,
    )
}

/// The AppKit library the canvas host loads: a Mac Catalyst process cannot
/// use AppKit itself, so its windows are placed from a macOS library.
fn canvas_bridge_library(output: &mut String) -> io::Result<PathBuf> {
    let mut compiler = Sdk::Mac.swiftc("")?;
    compiler.arg("-emit-library");
    helper_binary(
        "AlternateCanvasBridge",
        &[
            ("canvas_bridge.swift", include_str!("../swift/helpers/canvas_bridge.swift")),
            ("overlay.swift", OVERLAY_SOURCE),
        ],
        compiler,
        "Building the iOS canvas window bridge (first run only)…",
        output,
    )
}

/// Compiles `sources` with `compiler` into one binary named `name`, cached in
/// `~/Library/Caches/Alternate Xcode` by a hash of the sources and the
/// compiler arguments. Top-level code is only allowed in `main.swift`.
fn helper_binary(
    name: &str,
    sources: &[(&str, &str)],
    mut compiler: Command,
    message: &str,
    output: &mut String,
) -> io::Result<PathBuf> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    sources.hash(&mut hasher);
    compiler.get_args().collect::<Vec<_>>().hash(&mut hasher);
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?;
    let cache = PathBuf::from(home).join("Library/Caches/Alternate Xcode");
    let binary = cache.join(format!("{name}-{:016x}", hasher.finish()));
    let _guard = HOST_LOCK.lock();
    if binary.is_file() {
        return Ok(binary);
    }
    fs::create_dir_all(&cache)?;
    let work = tempfile::tempdir()?;
    for (file, text) in sources {
        fs::write(work.path().join(file), text)?;
    }
    let built = work.path().join(name);
    output.push_str(message);
    output.push('\n');
    run(
        compiler
            .args(["-O", "-module-name", name])
            .args(sources.iter().map(|(file, _)| file))
            .arg("-o")
            .arg(&built),
        work.path(),
        output,
        COMPILE_TIMEOUT,
    )?;
    fs::rename(&built, &binary).or_else(|_| fs::copy(&built, &binary).map(|_| ()))?;
    Ok(binary)
}

struct PreparedPackage {
    sources: Vec<PathBuf>,
    flags: Vec<OsString>,
}

type PackageCache = Mutex<HashMap<(PathBuf, String, Sdk), (Option<SystemTime>, PathBuf)>>;
static PACKAGES: std::sync::LazyLock<PackageCache> = std::sync::LazyLock::new(Default::default);

/// `swift build` arguments that select the platform of `sdk`.
fn swiftpm_platform(sdk: Sdk, deployment: &str) -> io::Result<Vec<OsString>> {
    let mut platform: Vec<OsString> = Vec::new();
    let Some(triple) = sdk.triple(deployment) else {
        return Ok(platform);
    };
    platform.extend(["--triple".into(), triple.clone().into()]);
    match sdk {
        Sdk::Mac => {}
        Sdk::Simulator => {
            let shown = Command::new("xcrun")
                .args(["--sdk", "iphonesimulator", "--show-sdk-path"])
                .output()?;
            platform.push("--sdk".into());
            platform.push(String::from_utf8_lossy(&shown.stdout).trim().into());
        }
        Sdk::Catalyst => {
            // SwiftPM gives a package without a Mac Catalyst version one the
            // compiler rejects, so the triple is repeated for the compilers.
            // Like swiftc, they also need the folder that holds UIKit.
            let support = mac_sdk()?.join("System/iOSSupport");
            for option in ["-Xswiftc", "-Xcc"] {
                platform.extend([option.into(), "-target".into(), option.into()]);
                platform.push(triple.clone().into());
            }
            for (flag, path) in [
                ("-Fsystem", "System/Library/Frameworks"),
                ("-I", "usr/lib/swift"),
            ] {
                platform.extend(["-Xswiftc".into(), flag.into(), "-Xswiftc".into()]);
                platform.push(support.join(path).into_os_string());
            }
            for (flag, path) in [
                ("-isystem", "usr/include"),
                ("-iframework", "System/Library/Frameworks"),
            ] {
                platform.extend(["-Xcc".into(), flag.into(), "-Xcc".into()]);
                platform.push(support.join(path).into_os_string());
            }
        }
    }
    Ok(platform)
}

/// What makes the dependencies of an Xcode target importable and linked:
/// its Swift packages and the targets of the project it depends on.
#[derive(Default)]
pub struct Linked {
    /// Search paths and module maps. SourceKit-LSP needs these too.
    pub imports: Vec<OsString>,
    links: Vec<OsString>,
    /// Changes when a dependency was rebuilt.
    stamp: u64,
}

static DEPENDENCY_LOCK: Mutex<()> = Mutex::new(());

fn cache_folder(name: &str) -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?;
    Ok(PathBuf::from(home).join("Library/Caches/Alternate Xcode").join(name))
}

/// The deployment target dependencies are built for. It follows the target,
/// so both previews and SourceKit-LSP can import them.
pub fn dependency_deployment(target: &Target) -> String {
    deployment_at_least(target.deployment.as_deref(), "14.0")
}

/// The import flags of `file`'s target dependencies for SourceKit-LSP, built
/// for the simulator or the Mac. With `build` false, only what an earlier
/// build left ready is returned, without running any tool.
pub fn dependency_imports(file: &Path, build: bool) -> io::Result<Option<Vec<OsString>>> {
    let target = target::resolve(file);
    let sdk = match target.platform {
        target::Platform::Ios => Sdk::Simulator,
        target::Platform::Mac => Sdk::Mac,
    };
    let mut output = String::new();
    link_dependencies(&target, sdk, &HashMap::new(), build, &mut output)
        .map(|linked| linked.map(|linked| linked.imports))
        .map_err(|error| io::Error::other(format!("{output}{error}")))
}

/// True when `file`'s target has Swift packages or dependency targets.
pub fn has_dependencies(file: &Path) -> bool {
    let target = target::resolve(file);
    target.packages.is_some() || !target.modules.is_empty()
}

/// Builds what `target` depends on, or reuses the last build. `None` when
/// `build` is false and something would have to be built first.
fn link_dependencies(
    target: &Target,
    sdk: Sdk,
    overrides: &HashMap<PathBuf, String>,
    build: bool,
    output: &mut String,
) -> io::Result<Option<Linked>> {
    let mut linked = Linked::default();
    if target.packages.is_none() && target.modules.is_empty() {
        return Ok(Some(linked));
    }
    let deployment = dependency_deployment(target);
    let _guard = DEPENDENCY_LOCK.lock();
    if !link_packages(target, sdk, &deployment, build, output, &mut linked)? {
        return Ok(None);
    }
    let mut done = Vec::new();
    for module in &target.modules {
        if !link_module(module, sdk, &deployment, overrides, build, output, &mut linked, &mut done)? {
            return Ok(None);
        }
    }
    Ok(Some(linked))
}

/// Every package and product of a target and of the targets it depends on.
fn collect_packages(target: &Target, into: &mut target::XcodePackages) {
    if let Some(packages) = &target.packages {
        for (from, to) in [
            (&packages.packages, &mut into.packages),
            (&packages.products, &mut into.products),
        ] {
            for line in from {
                if !to.contains(line) {
                    to.push(line.clone());
                }
            }
        }
        for folder in &packages.local {
            if !into.local.contains(folder) {
                into.local.push(folder.clone());
            }
        }
        if into.resolved.is_none() {
            into.resolved.clone_from(&packages.resolved);
        }
    }
    for module in &target.modules {
        collect_packages(module, into);
    }
}

/// Builds the Swift packages of an Xcode target with SwiftPM, through a
/// generated package that depends on the same products, and links their
/// objects into one library the preview and its modules share. Returns
/// false when `build` is false and the packages are not built yet.
fn link_packages(
    target: &Target,
    sdk: Sdk,
    deployment: &str,
    build: bool,
    output: &mut String,
    linked: &mut Linked,
) -> io::Result<bool> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut packages = target::XcodePackages::default();
    collect_packages(target, &mut packages);
    if packages.products.is_empty() {
        return Ok(true);
    }
    let platform = match target.platform {
        target::Platform::Ios => format!(".iOS({deployment:?})"),
        target::Platform::Mac => {
            format!(".macOS({:?})", target.deployment.as_deref().unwrap_or("13.0"))
        }
    };
    let manifest = format!(
        "// swift-tools-version:5.9\n// Generated by Alternate Xcode from the project's package dependencies.\nimport PackageDescription\nlet package = Package(\n    name: \"AlternateDependencies\",\n    platforms: [{platform}],\n    dependencies: [\n        {}\n    ],\n    targets: [.target(name: \"AlternateDependencies\", dependencies: [\n        {}\n    ])]\n)\n",
        packages.packages.join(",\n        "),
        packages.products.join(",\n        "),
    );
    let mut hasher = DefaultHasher::new();
    manifest.hash(&mut hasher);
    let root = cache_folder("packages")?.join(format!("{:016x}", hasher.finish()));
    // Local packages are edited in place; rebuild when one changes.
    for folder in &packages.local {
        newest_change(folder, &[]).hash(&mut hasher);
    }
    (sdk, deployment).hash(&mut hasher);
    let stamp = hasher.finish();
    let library_name = format!("AlternateDependencies{:?}", sdk);
    let marker = root.join(format!(".alternate-{sdk:?}"));
    let ready = fs::read_to_string(&marker).ok().and_then(|text| {
        let (saved, bin) = text.split_once('\n')?;
        (saved == format!("{stamp:016x}")).then(|| PathBuf::from(bin))
    });
    let bin = match ready.filter(|bin| bin.is_dir()) {
        Some(bin) => bin,
        None if !build => return Ok(false),
        None => {
            let sources = root.join("Sources/AlternateDependencies");
            fs::create_dir_all(&sources)?;
            fs::write(sources.join("Empty.swift"), "")?;
            if fs::read_to_string(root.join("Package.swift")).ok().as_deref() != Some(&manifest) {
                fs::write(root.join("Package.swift"), &manifest)?;
            }
            // Use the versions Xcode chose.
            if let Some(resolved) = &packages.resolved
                && !root.join("Package.resolved").exists()
            {
                let _ = fs::copy(resolved, root.join("Package.resolved"));
            }
            let arguments = swiftpm_platform(sdk, deployment)?;
            output.push_str("Building the project's Swift packages with swift build…\n");
            let started = Instant::now();
            run(
                Command::new("xcrun")
                    .args(["swift", "build", "--package-path"])
                    .arg(&root)
                    .args(["--target", "AlternateDependencies"])
                    .args(&arguments),
                &root,
                output,
                Duration::from_secs(1800),
            )?;
            let shown = Command::new("xcrun")
                .args(["swift", "build", "--show-bin-path", "--package-path"])
                .arg(&root)
                .args(&arguments)
                .output()?;
            let bin = PathBuf::from(String::from_utf8_lossy(&shown.stdout).trim());
            let mut objects = Vec::new();
            for entry in fs::read_dir(&bin)?.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(module) = name.strip_suffix(".build") else {
                    continue;
                };
                let path = entry.path();
                if module == "AlternateDependencies"
                    || module.ends_with("Tests")
                    || path.join("main.swift.o").exists()
                {
                    continue;
                }
                objects.extend(
                    fs::read_dir(&path)?
                        .flatten()
                        .map(|entry| entry.path())
                        .filter(|path| path.extension().is_some_and(|ext| ext == "o")),
                );
            }
            objects.sort();
            let library = bin.join(format!("lib{library_name}.dylib"));
            let _ = fs::remove_file(&library);
            if !objects.is_empty() {
                run(
                    sdk.swiftc(deployment)?
                        .arg("-emit-library")
                        .args(&objects)
                        .arg("-o")
                        .arg(&library)
                        .args(["-Xlinker", "-install_name", "-Xlinker"])
                        .arg(&library),
                    &root,
                    output,
                    COMPILE_TIMEOUT,
                )?;
            }
            output.push_str(&format!(
                "Built the Swift packages in {:.1}s.\n",
                started.elapsed().as_secs_f64()
            ));
            fs::write(&marker, format!("{stamp:016x}\n{}", bin.display()))?;
            bin
        }
    };
    for include in [bin.join("Modules"), bin.clone()] {
        if include.is_dir() {
            linked.imports.push("-I".into());
            linked.imports.push(include.into_os_string());
        }
    }
    let mut entries = fs::read_dir(&bin)?.flatten().map(|entry| entry.path()).collect::<Vec<_>>();
    entries.sort();
    for path in entries {
        let map = path.join("module.modulemap");
        if path.extension().is_some_and(|ext| ext == "build") && map.is_file() {
            linked.imports.push("-Xcc".into());
            linked.imports.push(format!("-fmodule-map-file={}", map.display()).into());
        }
    }
    if bin.join(format!("lib{library_name}.dylib")).is_file() {
        linked.links.push("-L".into());
        linked.links.push(bin.into_os_string());
        linked.links.push(format!("-l{library_name}").into());
    }
    linked.stamp ^= stamp;
    Ok(true)
}

/// Compiles a target this one depends on, such as a framework, into a
/// module and library under its own name, after the targets it depends on.
/// Returns false when `build` is false and it is not built yet.
#[allow(clippy::too_many_arguments)]
fn link_module(
    module: &Target,
    sdk: Sdk,
    deployment: &str,
    overrides: &HashMap<PathBuf, String>,
    build: bool,
    output: &mut String,
    linked: &mut Linked,
    done: &mut Vec<String>,
) -> io::Result<bool> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    for dependency in &module.modules {
        if !link_module(dependency, sdk, deployment, overrides, build, output, linked, done)? {
            return Ok(false);
        }
    }
    let name = &module.module_name;
    if done.contains(name) {
        return Ok(true);
    }
    done.push(name.clone());
    let files = module
        .sources
        .iter()
        .filter_map(|path| {
            let text = match overrides.get(path) {
                Some(text) => text.clone(),
                None => fs::read_to_string(path).ok()?,
            };
            Some((path, strip_entry_points(&text)))
        })
        .collect::<Vec<_>>();
    let mut hasher = DefaultHasher::new();
    (sdk, deployment, name, &module.swift_flags, linked.stamp).hash(&mut hasher);
    for (path, text) in &files {
        (path, text).hash(&mut hasher);
    }
    let stamp = hasher.finish();
    let dir = cache_folder("modules")?.join(format!("{name}-{stamp:016x}"));
    let library = dir.join(format!("lib{name}.dylib"));
    if !library.is_file() {
        if !build {
            return Ok(false);
        }
        let work = tempfile::tempdir()?;
        let mut inputs = Vec::new();
        for (number, (path, text)) in files.iter().enumerate() {
            let input = work.path().join(format!("Source{number}.swift"));
            fs::write(
                &input,
                format!("#sourceLocation(file: \"{}\", line: 1)\n{text}", escape(path)),
            )?;
            inputs.push(input);
        }
        output.push_str(&format!("Building {name}, a target this one depends on…\n"));
        let staged = work.path().join("module");
        fs::create_dir(&staged)?;
        run(
            sdk.swiftc(deployment)?
                .args(["-parse-as-library", "-emit-library", "-emit-module"])
                .args(["-module-name", name, "-emit-module-path"])
                .arg(staged.join(format!("{name}.swiftmodule")))
                .args(&module.swift_flags)
                .args(&linked.imports)
                .args(&linked.links)
                .args(&inputs)
                .arg("-o")
                .arg(staged.join(format!("lib{name}.dylib")))
                .args(["-Xlinker", "-install_name", "-Xlinker"])
                .arg(&library),
            work.path(),
            output,
            Duration::from_secs(300),
        )?;
        fs::create_dir_all(cache_folder("modules")?)?;
        let _ = fs::remove_dir_all(&dir);
        fs::rename(&staged, &dir)?;
    }
    linked.imports.push("-I".into());
    linked.imports.push(dir.clone().into_os_string());
    linked.links.push("-L".into());
    linked.links.push(dir.into_os_string());
    linked.links.push(format!("-l{name}").into());
    linked.stamp ^= stamp;
    Ok(true)
}

/// Builds the dependencies of a package target with `swift build`, then
/// returns the flags to import and link them into the preview. The build is
/// skipped while no file outside the target has changed.
fn prepare_package(
    package: &target::PackageBuild,
    sdk: Sdk,
    deployment: &str,
    work: &Path,
    output: &mut String,
) -> io::Result<PreparedPackage> {
    let platform = swiftpm_platform(sdk, deployment)?;
    let key = (package.root.clone(), package.target.clone(), sdk);
    let own = ["Sources", "Source", "src"]
        .iter()
        .map(|folder| package.root.join(folder).join(&package.target))
        .collect::<Vec<_>>();
    let stamp = newest_change(&package.root, &own);
    let cached = PACKAGES
        .lock()
        .ok()
        .and_then(|cache| cache.get(&key).cloned())
        .filter(|(time, bin)| *time == stamp && bin.is_dir())
        .map(|(_, bin)| bin);
    let bin = match cached {
        Some(bin) => bin,
        None => {
            output.push_str(&format!(
                "Building dependencies of {} with swift build…\n",
                package.target
            ));
            run(
                Command::new("xcrun")
                    .args(["swift", "build", "--package-path"])
                    .arg(&package.root)
                    .args(["--target", &package.target])
                    .args(&platform),
                work,
                output,
                Duration::from_secs(600),
            )?;
            let shown = Command::new("xcrun")
                .args(["swift", "build", "--show-bin-path", "--package-path"])
                .arg(&package.root)
                .args(&platform)
                .output()?;
            let bin = PathBuf::from(String::from_utf8_lossy(&shown.stdout).trim());
            if let Ok(mut cache) = PACKAGES.lock() {
                cache.insert(key, (stamp, bin.clone()));
            }
            bin
        }
    };
    let mut flags: Vec<OsString> = Vec::new();
    for include in [bin.join("Modules"), bin.clone()] {
        if include.is_dir() {
            flags.push("-I".into());
            flags.push(include.into_os_string());
        }
    }
    let mut sources = Vec::new();
    let mut entries = fs::read_dir(&bin)?.flatten().collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(module) = name.strip_suffix(".build") else {
            continue;
        };
        let path = entry.path();
        if module == package.target {
            // The generated `Bundle.module` accessor belongs to the previewed target.
            let accessor = path.join("DerivedSources/resource_bundle_accessor.swift");
            if accessor.is_file() {
                sources.push(accessor);
            }
            continue;
        }
        if package.excluded.iter().any(|excluded| excluded == module)
            || module.ends_with("Tests")
            || path.join("main.swift.o").exists()
        {
            continue;
        }
        if path.join("module.modulemap").is_file() {
            flags.push("-Xcc".into());
            flags.push(format!("-fmodule-map-file={}", path.join("module.modulemap").display()).into());
        }
        let mut objects = fs::read_dir(&path)?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "o"))
            .collect::<Vec<_>>();
        objects.sort();
        flags.extend(objects.into_iter().map(PathBuf::into_os_string));
    }
    Ok(PreparedPackage { sources, flags })
}

/// Latest modification time under the package, ignoring the previewed
/// target's own folders and build output.
fn newest_change(root: &Path, ignore: &[PathBuf]) -> Option<SystemTime> {
    let mut newest = None;
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') || ignore.contains(&path) {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if meta.is_dir() {
                    pending.push(path);
                } else if let Ok(time) = meta.modified() {
                    newest = newest.max(Some(time));
                }
            }
        }
    }
    newest
}

fn blank(text: &str) -> String {
    text.chars()
        .map(|c| if c == '\n' || c == '\r' { c } else { ' ' })
        .collect()
}

/// Removes `#Preview` macros and `@main` attributes, keeping line numbers.
fn strip_entry_points(source: &str) -> String {
    let mut code = source.to_owned();
    for declaration in find(source).iter().rev() {
        code.replace_range(
            declaration.range.clone(),
            &blank(&source[declaration.range.clone()]),
        );
    }
    let mut result = String::with_capacity(code.len());
    for line in code.split_inclusive('\n') {
        let indent = line.len() - line.trim_start().len();
        let rest = &line[indent..];
        if rest.starts_with("@main")
            && !rest[5..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
        {
            result.push_str(&line[..indent]);
            result.push_str("     ");
            result.push_str(&rest[5..]);
        } else {
            result.push_str(line);
        }
    }
    result
}

fn escape(file: &Path) -> String {
    let mut escaped = String::new();
    for character in file.to_string_lossy().chars() {
        match character {
            '"' | '\\' => {
                escaped.push('\\');
                escaped.push(character);
            }
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            _ => escaped.push(character),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_mac(source: &str, file: &Path) -> Build {
        build(&Request {
            source: source.into(),
            file: file.to_path_buf(),
            index: 0,
            overrides: HashMap::new(),
            destination: Destination::MacInProcess,
        })
    }

    #[test]
    fn compiles_explicit_preview_without_content_view() {
        let source = r#"import SwiftUI
struct Counter: View {
    @State private var count = 0
    var body: some View { Button("Count: \(count)") { count += 1 } }
}
#Preview("Counter") { Counter() }
"#;
        let build = build_mac(source, Path::new("Counter.swift"));
        assert!(build.artifact.is_ok(), "{}", build.output);
    }

    #[test]
    fn compiles_previewable_state() {
        let source = r#"import SwiftUI
#Preview {
    @Previewable @State var count = 0
    Button("Count: \(count)") { count += 1 }
}
"#;
        let build = build_mac(source, Path::new("Counter.swift"));
        assert!(build.artifact.is_ok(), "{}", build.output);
    }

    #[test]
    fn previews_types_from_other_target_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir(root.join("App.xcodeproj")).unwrap();
        let group = root.join("App");
        fs::create_dir(&group).unwrap();
        fs::write(
            group.join("App.swift"),
            "import SwiftUI\n@main\nstruct DemoApp: App {\n    var body: some Scene { WindowGroup { Badge() } }\n}\n",
        )
        .unwrap();
        fs::write(group.join("Badge.swift"), "import SwiftUI\n").unwrap();
        let file = group.join("Card.swift");
        let source = "import SwiftUI\n#Preview { Badge() }\n";
        // The unsaved buffer for Badge.swift wins over the empty file on disk.
        let overrides = HashMap::from([(
            group.join("Badge.swift"),
            "import SwiftUI\nstruct Badge: View { var body: some View { Text(\"New\") } }\n#Preview { Badge() }\n".to_owned(),
        )]);
        let build = build(&Request {
            source: source.into(),
            file: file.clone(),
            index: 0,
            overrides,
            destination: Destination::MacInProcess,
        });
        assert!(build.artifact.is_ok(), "{}", build.output);
        assert!(build.output.contains("Including 2 other Swift files"), "{}", build.output);
    }

    #[test]
    fn example_projects_build_their_previews() {
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
        for file in [
            examples.join("macOS/DeskNotes/ContentView.swift"),
            examples.join("iOS/PocketTasks/ContentView.swift"),
        ] {
            let source = fs::read_to_string(&file).unwrap();
            assert!(!find(&source).is_empty(), "{}", file.display());
            let build = build_mac(&source, &file);
            assert!(build.artifact.is_ok(), "{}\n{}", file.display(), build.output);
            assert!(build.output.contains("Including 1 other Swift file"), "{}", build.output);
        }
    }

    fn build_for(source: &str, file: &Path, destination: Destination) -> Build {
        build(&Request {
            source: source.into(),
            file: file.to_path_buf(),
            index: 0,
            overrides: HashMap::new(),
            destination,
        })
    }

    fn next_event(
        events: &mut futures::channel::mpsc::UnboundedReceiver<HostEvent>,
        wanted: impl Fn(&HostEvent) -> bool,
    ) -> Option<HostEvent> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            match events.try_recv() {
                Ok(event) if wanted(&event) => return Some(event),
                Ok(_) => {}
                Err(futures::channel::mpsc::TryRecvError::Closed) => return None,
                Err(_) => thread::sleep(Duration::from_millis(20)),
            }
        }
        None
    }

    #[test]
    fn isolated_host_measures_and_survives_preview_crash() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Card.swift");
        let source = "import SwiftUI\n#Preview { Text(\"Hello\").frame(width: 120, height: 40) }\n";
        let built = build_for(source, &file, Destination::MacIsolated);
        let artifact = built.artifact.expect(&built.output);
        assert!(artifact.app.as_ref().is_some_and(|app| app.is_file()));
        let (sender, mut events) = futures::channel::mpsc::unbounded();
        let host = RemotePreview::launch(artifact, sender).unwrap();
        assert_eq!(next_event(&mut events, |e| *e == HostEvent::Ready), Some(HostEvent::Ready));
        let limit = Size { width: gpui_kit::px(4000.), height: gpui_kit::px(4000.) };
        assert_eq!(host.fitting_size(false, limit), None);
        next_event(&mut events, |e| *e == HostEvent::Fitted).expect("fitted");
        let size = host.fitting_size(false, limit).unwrap();
        assert_eq!((f32::from(size.width), f32::from(size.height)), (120., 40.));

        // A trap in preview code ends the helper process and is reported.
        let crashing = "import SwiftUI\n#Preview { let items: [Int] = []; Text(\"\\(items[1])\") }\n";
        let built = build_for(crashing, &file, Destination::MacIsolated);
        let (sender, mut events) = futures::channel::mpsc::unbounded();
        let host = RemotePreview::launch(built.artifact.expect(&built.output), sender).unwrap();
        next_event(&mut events, |e| *e == HostEvent::Ready).expect("ready");
        let _ = host.fitting_size(false, limit);
        let exited = next_event(&mut events, |e| matches!(e, HostEvent::Exited(_)));
        assert!(
            matches!(&exited, Some(HostEvent::Exited(text)) if text.contains("crashed")),
            "{exited:?}"
        );
    }

    #[test]
    fn builds_ios_simulator_library_for_example() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/iOS/PocketTasks/ContentView.swift");
        let source = fs::read_to_string(&file).unwrap();
        let built = build_for(
            &source,
            &file,
            Destination::Simulator { udid: "unused".into(), name: "iPhone".into() },
        );
        let artifact = built.artifact.expect(&built.output);
        assert_eq!(artifact.library.file_name().unwrap(), "preview.dylib");
        assert!(artifact.library.is_file());
        // PocketTasksApp.swift is precompiled into a module for iOS Simulator.
        assert_eq!(artifact.support.len(), 1, "{}", built.output);
        assert!(built.output.contains("-apple-ios17.0-simulator"), "{}", built.output);
        let info = std::process::Command::new("xcrun")
            .args(["vtool", "-show-build"])
            .arg(&artifact.library)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&info.stdout).contains("IOSSIMULATOR"), "{info:?}");
    }

    #[test]
    fn builds_ios_canvas_library_and_host_for_example() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/iOS/PocketTasks/ContentView.swift");
        let source = fs::read_to_string(&file).unwrap();
        let built = build_for(&source, &file, Destination::IosCanvas);
        let artifact = built.artifact.expect(&built.output);
        // PocketTasksApp.swift is precompiled into a module for Mac Catalyst.
        assert_eq!(artifact.support.len(), 1, "{}", built.output);
        assert!(built.output.contains("-apple-ios17.0-macabi"), "{}", built.output);
        let host = artifact.app.clone().expect("host bundle");
        let contents = host.parent().unwrap().parent().unwrap();
        assert!(host.is_file());
        assert!(contents.join("MacOS/libAlternateCanvasBridge.dylib").is_file());
        assert!(contents.join("Info.plist").is_file());
        let platform = |binary: &Path| {
            let info = std::process::Command::new("xcrun")
                .args(["vtool", "-show-build"])
                .arg(binary)
                .output()
                .unwrap();
            String::from_utf8_lossy(&info.stdout).into_owned()
        };
        assert!(platform(&artifact.library).contains("MACCATALYST"));
        assert!(platform(&host).contains("MACCATALYST"));
        // AppKit is only usable from a macOS library.
        let bridge = platform(&contents.join("MacOS/libAlternateCanvasBridge.dylib"));
        assert!(bridge.contains("MACOS") && !bridge.contains("MACCATALYST"), "{bridge}");
    }

    #[test]
    fn ios_canvas_host_starts_and_measures_uikit_content() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Card.swift");
        // UIKit colors only exist when the preview really builds for iOS.
        let source = "import SwiftUI\n#Preview { Text(\"Hello\").frame(width: 120, height: 40).background(Color(uiColor: .systemBackground)) }\n";
        let built = build_for(source, &file, Destination::IosCanvas);
        let artifact = built.artifact.expect(&built.output);
        let (sender, mut events) = futures::channel::mpsc::unbounded();
        let host = RemotePreview::launch(artifact, sender).unwrap();
        assert_eq!(next_event(&mut events, |e| *e == HostEvent::Ready), Some(HostEvent::Ready));
        let limit = Size { width: gpui_kit::px(4000.), height: gpui_kit::px(4000.) };
        assert_eq!(host.fitting_size(false, limit), None);
        next_event(&mut events, |e| *e == HostEvent::Fitted).expect("fitted");
        let size = host.fitting_size(false, limit).unwrap();
        assert_eq!((f32::from(size.width), f32::from(size.height)), (120., 40.));
    }

    #[test]
    fn only_catalyst_problems_move_a_preview_to_the_simulator() {
        assert!(needs_simulator(
            "/a/View.swift:3:9: error: 'ARSession' is unavailable in Mac Catalyst\n"
        ));
        assert!(needs_simulator(
            "/a/View.swift:1:8: error: could not find module 'Maps' for target 'arm64-apple-ios-macabi'; found: arm64-apple-ios-simulator\n"
        ));
        // ActivityKit ships with iOS but not with Mac Catalyst.
        assert!(needs_simulator("/a/View.swift:1:8: error: no such module 'ActivityKit'\n"));
        assert!(!needs_simulator("/a/View.swift:1:8: error: no such module 'Misspelled'\n"));
        assert!(!needs_simulator("/a/View.swift:2:12: error: cannot find 'UnknownView' in scope\n"));
        assert!(!needs_simulator("/a/View.swift:2:12: warning: unavailable in Mac Catalyst\n"));
    }

    #[test]
    fn previews_package_target_with_local_dependency() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(
            root.join("Package.swift"),
            r#"// swift-tools-version:5.9
import PackageDescription
let package = Package(
    name: "Kit",
    platforms: [.macOS(.v14)],
    targets: [
        .target(name: "Models"),
        .target(name: "Cards", dependencies: ["Models"]),
    ]
)
"#,
        )
        .unwrap();
        fs::create_dir_all(root.join("Sources/Models")).unwrap();
        fs::create_dir_all(root.join("Sources/Cards")).unwrap();
        fs::write(
            root.join("Sources/Models/Item.swift"),
            "public struct Item { public let title: String; public init(title: String) { self.title = title } }\n",
        )
        .unwrap();
        let file = root.join("Sources/Cards/Card.swift");
        let source = "import SwiftUI\nimport Models\nstruct Card: View { let item: Item; var body: some View { Text(item.title) } }\n#Preview { Card(item: Item(title: \"Hi\")) }\n";
        fs::write(&file, source).unwrap();
        let built = build_mac(source, &file);
        assert!(built.output.contains("Swift package target Cards"), "{}", built.output);
        assert!(built.artifact.is_ok(), "{}", built.output);
    }

    #[test]
    fn previews_ios_package_target_with_dependency_in_the_canvas() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(
            root.join("Package.swift"),
            r#"// swift-tools-version:5.9
import PackageDescription
let package = Package(
    name: "Kit",
    platforms: [.iOS(.v17)],
    targets: [
        .target(name: "Models"),
        .target(name: "Cards", dependencies: ["Models"]),
    ]
)
"#,
        )
        .unwrap();
        fs::create_dir_all(root.join("Sources/Models")).unwrap();
        fs::create_dir_all(root.join("Sources/Cards")).unwrap();
        fs::write(
            root.join("Sources/Models/Item.swift"),
            "import UIKit
public struct Item { public let title: String; public init(title: String) { self.title = title }; public var tint: UIColor { .systemOrange } }
",
        )
        .unwrap();
        let file = root.join("Sources/Cards/Card.swift");
        let source = "import SwiftUI
import Models
struct Card: View { let item: Item; var body: some View { Text(item.title).foregroundStyle(Color(uiColor: item.tint)) } }
#Preview { Card(item: Item(title: \"Hi\")) }
";
        fs::write(&file, source).unwrap();
        let built = build_for(source, &file, Destination::IosCanvas);
        assert!(built.output.contains("Swift package target Cards (iOS)"), "{}", built.output);
        let artifact = built.artifact.unwrap_or_else(|error| panic!("{error}\n{}", built.output));
        assert!(artifact.app.is_some());

        let simulator = Destination::Simulator {
            udid: String::new(),
            name: "iPhone".into(),
        };
        let built = build_for(source, &file, simulator);
        assert!(built.artifact.is_ok(), "{}", built.output);
    }

    #[test]
    fn previews_xcode_target_with_local_package_and_framework_target() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for folder in ["App", "Core", "LocalKit/Sources/LocalKit/Resources", "Demo.xcodeproj"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        fs::write(
            root.join("LocalKit/Package.swift"),
            r#"// swift-tools-version:5.9
import PackageDescription
let package = Package(
    name: "LocalKit",
    platforms: [.iOS(.v16)],
    products: [.library(name: "LocalKit", targets: ["LocalKit"])],
    targets: [.target(name: "LocalKit", resources: [.process("Resources")])]
)
"#,
        )
        .unwrap();
        fs::write(root.join("LocalKit/Sources/LocalKit/Resources/greeting.txt"), "hello").unwrap();
        fs::write(
            root.join("LocalKit/Sources/LocalKit/LocalKit.swift"),
            "import UIKit\npublic func greeting() -> String { Bundle.module.path(forResource: \"greeting\", ofType: \"txt\") ?? \"\" }\npublic let kitTint = UIColor.systemOrange\n",
        )
        .unwrap();
        fs::write(
            root.join("Core/Formatter.swift"),
            "public struct TaskFormatter { public init() {}; public func title(_ count: Int) -> String { \"\\(count) from Core\" } }\n",
        )
        .unwrap();
        let file = root.join("App/ContentView.swift");
        let source = "import SwiftUI\nimport Core\nimport LocalKit\nstruct ContentView: View { var body: some View { Text(TaskFormatter().title(1) + greeting()).foregroundStyle(Color(uiColor: kitTint)) } }\n#Preview { ContentView() }\n";
        fs::write(&file, source).unwrap();
        fs::write(
            root.join("Demo.xcodeproj/project.pbxproj"),
            r#"{ objects = {
  P = { isa = PBXProject; mainGroup = G; targets = ( A, F ); packageReferences = ( R ); };
  G = { isa = PBXGroup; children = ( GA, GF ); sourceTree = "<group>"; };
  GA = { isa = PBXGroup; children = ( FA ); path = App; sourceTree = "<group>"; };
  GF = { isa = PBXGroup; children = ( FF ); path = Core; sourceTree = "<group>"; };
  FA = { isa = PBXFileReference; path = ContentView.swift; sourceTree = "<group>"; };
  FF = { isa = PBXFileReference; path = Formatter.swift; sourceTree = "<group>"; };
  A = { isa = PBXNativeTarget; name = Demo; productType = "com.apple.product-type.application"; buildPhases = ( BA ); dependencies = ( D ); packageProductDependencies = ( PD ); buildConfigurationList = L; };
  F = { isa = PBXNativeTarget; name = Core; productType = "com.apple.product-type.framework"; buildPhases = ( BF ); buildConfigurationList = L; };
  BA = { isa = PBXSourcesBuildPhase; files = ( XA ); };
  XA = { isa = PBXBuildFile; fileRef = FA; };
  BF = { isa = PBXSourcesBuildPhase; files = ( XF ); };
  XF = { isa = PBXBuildFile; fileRef = FF; };
  D = { isa = PBXTargetDependency; target = F; };
  R = { isa = XCLocalSwiftPackageReference; relativePath = LocalKit; };
  PD = { isa = XCSwiftPackageProductDependency; productName = LocalKit; };
  L = { isa = XCConfigurationList; buildConfigurations = ( C ); };
  C = { isa = XCBuildConfiguration; name = Debug; buildSettings = { SDKROOT = iphoneos; IPHONEOS_DEPLOYMENT_TARGET = 16.0; }; };
}; rootObject = P; }"#,
        )
        .unwrap();

        let resolved = target::resolve(&file);
        assert_eq!(resolved.name, "Demo");
        assert_eq!(resolved.modules.len(), 1);
        assert_eq!(resolved.modules[0].module_name, "Core");
        let packages = resolved.packages.as_ref().unwrap();
        assert_eq!(packages.products, [r#".product(name: "LocalKit", package: "LocalKit")"#]);
        assert_eq!(packages.local, [root.join("LocalKit")]);

        // SourceKit-LSP gets nothing until the dependencies are built.
        assert!(dependency_imports(&file, false).unwrap().is_none());

        let simulator = Destination::Simulator {
            udid: String::new(),
            name: "iPhone".into(),
        };
        for destination in [Destination::IosCanvas, simulator] {
            let built = build_for(source, &file, destination);
            if let Err(error) = &built.artifact {
                panic!("{error}\n{}", built.output);
            }
        }

        let imports = dependency_imports(&file, false).unwrap().unwrap();
        assert!(
            imports.iter().any(|flag| flag.to_string_lossy().contains("/modules/Core-")),
            "{imports:?}"
        );
    }

    #[test]
    fn locates_selected_text_in_source() {
        let files = vec![
            (PathBuf::from("/a.swift"), "let x = 1\n    Text(\"Desk Notes\")\n".to_owned()),
            (PathBuf::from("/b.swift"), "Text(words == 1 ? \"1 word\" : \"\\(words) words\")\n".to_owned()),
        ];
        assert_eq!(
            locate_text("Desk Notes", &files),
            Some((PathBuf::from("/a.swift"), 2, 10))
        );
        assert_eq!(
            locate_text("12 words", &files).map(|found| found.0),
            Some(PathBuf::from("/b.swift"))
        );
        assert_eq!(locate_text("Missing", &files), None);
    }

    #[test]
    fn edits_compile_against_the_precompiled_target_module() {
        let dir = tempfile::tempdir().unwrap();
        let group = dir.path().canonicalize().unwrap().join("App");
        fs::create_dir(&group).unwrap();
        // App.swift uses ContentView, so the module includes the saved file.
        fs::write(group.join("App.swift"), "import SwiftUI\n@main struct DemoApp: App { var body: some Scene { WindowGroup { ContentView() } } }\n").unwrap();
        fs::write(group.join("Badge.swift"), "import SwiftUI\nstruct Badge: View { let text: String; var body: some View { Text(text) } }\n").unwrap();
        let file = group.join("ContentView.swift");
        let saved = "import SwiftUI\nstruct ContentView: View { var body: some View { Badge(text: \"Saved\") } }\n#Preview { ContentView() }\n";
        fs::write(&file, saved).unwrap();
        let first = build_mac(saved, &file);
        assert!(first.artifact.is_ok(), "{}", first.output);
        assert!(first.output.contains("module"), "{}", first.output);
        // Editing the previewed file reuses the module; the edit shadows it.
        let edited = "import SwiftUI\nstruct ContentView: View { var body: some View { VStack { Badge(text: \"Edited\"); Badge(text: \"Twice\") } } }\n#Preview { ContentView() }\n";
        let second = build_mac(edited, &file);
        assert!(second.artifact.is_ok(), "{}", second.output);
        assert!(second.output.contains("Using the precompiled module"), "{}", second.output);
        let artifact = second.artifact.unwrap();
        assert_eq!(artifact.support.len(), 1);
        assert!(artifact.support[0].is_file());
        // The library loads, finding its module beside it.
        let library = unsafe { libloading::Library::new(&artifact.library) };
        assert!(library.is_ok(), "{:?}", library.err());
    }

    #[test]
    fn strips_main_attribute_but_keeps_lines() {
        let source = "@main\nstruct A {}\n  @mainActor\n";
        let stripped = strip_entry_points(source);
        assert_eq!(stripped.lines().count(), source.lines().count());
        assert!(!stripped.contains("@main\n"));
        assert!(stripped.contains("@mainActor"));
    }

    #[test]
    fn reports_source_errors() {
        let source = "import SwiftUI\n#Preview { UnknownView() }";
        let build = build_mac(source, Path::new("Example.swift"));
        assert!(build.artifact.is_err());
        assert!(
            build.output.contains("Example.swift:2:"),
            "{}",
            build.output
        );
    }
}
