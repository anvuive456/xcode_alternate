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
    /// An app installed and launched on an iOS Simulator device.
    Simulator { udid: String, name: String },
}

impl Destination {
    pub fn label(&self) -> String {
        match self {
            Destination::MacIsolated => "My Mac".into(),
            Destination::MacInProcess => "My Mac (in IDE process)".into(),
            Destination::Simulator { name, .. } => name.clone(),
        }
    }

    pub fn is_simulator(&self) -> bool {
        matches!(self, Destination::Simulator { .. })
    }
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
    /// macOS), or the `.app` bundle for iOS Simulator.
    pub app: Option<PathBuf>,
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

    /// Loads a successful macOS build for `destination`.
    pub fn load(
        artifact: Artifact,
        destination: &Destination,
        events: UnboundedSender<HostEvent>,
    ) -> anyhow::Result<Self> {
        match (destination, &artifact.app) {
            (Destination::MacIsolated, Some(_)) => {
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
    let mut artifact = compile(request, &target, &others, &mut output);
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
        artifact = compile(request, &target, &[], &mut output);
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
    others: &[(PathBuf, String)],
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
    let ios = request.destination.is_simulator();
    let mut inputs = vec![root.join("PreviewInput.swift"), root.join("PreviewHost.swift")];
    fs::write(
        &inputs[0],
        preview_input(&request.source, &request.file, request.index)?,
    )?;
    fs::write(
        &inputs[1],
        if ios {
            include_str!("../swift/preview/ios_host.swift")
        } else {
            include_str!("../swift/preview/host.swift")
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
    if let Some(package) = &target.package {
        if ios {
            return Err(io::Error::other(
                "Swift package targets with dependencies or resources preview on My Mac only.",
            ));
        }
        let prepared = prepare_package(package, root, output)?;
        inputs.extend(prepared.sources);
        extra.extend(prepared.flags);
    }

    if ios {
        let app = root.join("AlternatePreview.app");
        fs::create_dir(&app)?;
        let executable = app.join("AlternatePreview");
        let deployment = deployment_at_least(target.deployment.as_deref(), "17.0");
        let triple = format!("{}-apple-ios{deployment}-simulator", std::env::consts::ARCH);
        run(
            Command::new("xcrun")
                .args(["--sdk", "iphonesimulator", "swiftc", "-parse-as-library"])
                .args(["-target", &triple, "-module-name", &module])
                .args(&target.swift_flags)
                .args(&inputs)
                .arg("-o")
                .arg(&executable),
            root,
            output,
            COMPILE_TIMEOUT,
        )?;
        fs::write(app.join("Info.plist"), ios_info_plist(&deployment))?;
        bundle_resources(&target.resources, &app, Some(&deployment), root, output);
        run(
            Command::new("codesign")
                .args(["--force", "--sign", "-", "--timestamp=none"])
                .arg(&app),
            root,
            output,
            COMPILE_TIMEOUT,
        )?;
        return Ok(Artifact {
            library: executable,
            app: Some(app),
            _directory: dir,
        });
    }

    let library = root.join("preview.dylib");
    run(
        Command::new("xcrun")
            .args([
                "swiftc",
                "-parse-as-library",
                "-emit-library",
                "-module-name",
                &module,
            ])
            .args(&target.swift_flags)
            .args(&extra)
            .args(&inputs)
            .arg("-o")
            .arg(&library),
        root,
        output,
        COMPILE_TIMEOUT,
    )?;
    let app = if request.destination == Destination::MacIsolated {
        Some(host_bundle(target, root, output)?)
    } else {
        None
    };
    Ok(Artifact {
        library,
        app,
        _directory: dir,
    })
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

const IOS_BUNDLE_ID: &str = "dev.alternatexcode.preview";

fn ios_info_plist(deployment: &str) -> String {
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
<key>UIApplicationSceneManifest</key><dict><key>UIApplicationSupportsMultipleScenes</key><false/></dict>
<key>UISupportedInterfaceOrientations</key><array><string>UIInterfaceOrientationPortrait</string><string>UIInterfaceOrientationLandscapeLeft</string><string>UIInterfaceOrientationLandscapeRight</string></array>
<key>UISupportedInterfaceOrientations~ipad</key><array><string>UIInterfaceOrientationPortrait</string><string>UIInterfaceOrientationPortraitUpsideDown</string><string>UIInterfaceOrientationLandscapeLeft</string><string>UIInterfaceOrientationLandscapeRight</string></array>
</dict></plist>
"#
    )
}

/// Copies resources into `destination`, compiling asset catalogs with actool.
/// `ios_deployment` selects the iOS Simulator platform. Failures are reported
/// in the output and do not stop the preview.
fn bundle_resources(
    resources: &[PathBuf],
    destination: &Path,
    ios_deployment: Option<&str>,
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
    match ios_deployment {
        Some(deployment) => command.args([
            "--platform",
            "iphonesimulator",
            "--minimum-deployment-target",
            deployment,
            "--target-device",
            "iphone",
            "--target-device",
            "ipad",
        ]),
        None => command.args(["--platform", "macosx", "--minimum-deployment-target", "13.0"]),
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
    bundle_resources(&target.resources, &resources, None, root, output);
    Ok(executable)
}

static HOST_LOCK: Mutex<()> = Mutex::new(());

const OVERLAY_SOURCE: &str = include_str!("../swift/helpers/overlay.swift");

/// The preview helper executable, compiled once per version of its source.
pub fn host_executable(output: &mut String) -> io::Result<PathBuf> {
    helper_executable(
        "AlternatePreviewHost",
        include_str!("../swift/helpers/remote_host.swift"),
        "Building the preview host (first run only)…",
        output,
    )
}

/// The helper that shows an iOS Simulator screen in the canvas.
pub fn bridge_executable(output: &mut String) -> io::Result<PathBuf> {
    helper_executable(
        "AlternateSimBridge",
        include_str!("../swift/helpers/sim_bridge.swift"),
        "Building the simulator screen bridge (first run only)…",
        output,
    )
}

/// Compiles `main` together with the shared overlay code, cached in
/// `~/Library/Caches/Alternate Xcode` by a hash of both sources.
fn helper_executable(
    name: &str,
    main: &str,
    message: &str,
    output: &mut String,
) -> io::Result<PathBuf> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    (main, OVERLAY_SOURCE).hash(&mut hasher);
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?;
    let cache = PathBuf::from(home).join("Library/Caches/Alternate Xcode");
    let executable = cache.join(format!("{name}-{:016x}", hasher.finish()));
    let _guard = HOST_LOCK.lock();
    if executable.is_file() {
        return Ok(executable);
    }
    fs::create_dir_all(&cache)?;
    let work = tempfile::tempdir()?;
    // Top-level code is only allowed in main.swift.
    fs::write(work.path().join("main.swift"), main)?;
    fs::write(work.path().join("overlay.swift"), OVERLAY_SOURCE)?;
    let built = work.path().join(name);
    output.push_str(message);
    output.push('\n');
    run(
        Command::new("xcrun")
            .args(["swiftc", "-O", "-module-name", name, "main.swift", "overlay.swift"])
            .arg("-o")
            .arg(&built),
        work.path(),
        output,
        COMPILE_TIMEOUT,
    )?;
    fs::rename(&built, &executable).or_else(|_| fs::copy(&built, &executable).map(|_| ()))?;
    Ok(executable)
}

struct PreparedPackage {
    sources: Vec<PathBuf>,
    flags: Vec<OsString>,
}

type PackageCache = Mutex<HashMap<(PathBuf, String), (Option<SystemTime>, PathBuf)>>;
static PACKAGES: std::sync::LazyLock<PackageCache> = std::sync::LazyLock::new(Default::default);

/// Builds the dependencies of a package target with `swift build`, then
/// returns the flags to import and link them into the preview. The build is
/// skipped while no file outside the target has changed.
fn prepare_package(
    package: &target::PackageBuild,
    work: &Path,
    output: &mut String,
) -> io::Result<PreparedPackage> {
    let key = (package.root.clone(), package.target.clone());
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
                    .args(["--target", &package.target]),
                work,
                output,
                Duration::from_secs(600),
            )?;
            let shown = Command::new("xcrun")
                .args(["swift", "build", "--show-bin-path", "--package-path"])
                .arg(&package.root)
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
    fn builds_ios_simulator_app_for_example() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/iOS/PocketTasks/ContentView.swift");
        let source = fs::read_to_string(&file).unwrap();
        let built = build_for(
            &source,
            &file,
            Destination::Simulator { udid: "unused".into(), name: "iPhone".into() },
        );
        let artifact = built.artifact.expect(&built.output);
        let app = artifact.app.clone().unwrap();
        assert!(app.join("AlternatePreview").is_file());
        assert!(app.join("Info.plist").is_file());
        assert!(app.join("_CodeSignature").is_dir(), "{}", built.output);
        assert!(built.output.contains("-apple-ios17.0-simulator"), "{}", built.output);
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
