//! Start screen shown when the app launches without a path. It opens a project
//! from disk or from the list of recently opened projects.

use crate::navigator::{CloseProject, OpenFolder, Project, ProjectEvent};
use crate::{
    EDGE, MUTED,
    xcode_setup::{self, Problem},
};
use gpui_kit::{
    assets::IconName,
    base::Disableable,
    component::{
        Icon, Sizable, TitleBar,
        button::{Button, ButtonVariants},
    },
    prelude::*,
    *,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

const MAX_RECENTS: usize = 12;

pub struct Home {
    project: Option<Entity<Project>>,
    /// Why Xcode cannot be used yet, from the last check.
    xcode: Option<Problem>,
    xcode_dismissed: bool,
    checking_xcode: bool,
    _activation: Subscription,
    recents: Vec<PathBuf>,
    error: Option<String>,
    focus: FocusHandle,
    _subscription: Option<Subscription>,
}

impl Home {
    fn quit(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = &self.project {
            project.update(cx, |project, cx| project.request_quit(window, cx));
        } else {
            window.remove_window();
        }
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let home = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            home.update(cx, |home, cx| home.quit(window, cx)).is_err()
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        // Coming back from the App Store or Xcode: look again.
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                return;
            }
            if this.xcode.is_some() {
                this.check_xcode(cx);
            }
            if let Some(project) = &this.project {
                project.update(cx, |project, cx| project.refresh_build_settings(cx));
            }
        });
        let mut home = Self {
            project: None,
            xcode: None,
            xcode_dismissed: false,
            checking_xcode: false,
            _activation: activation,
            recents: recents::load(),
            error: None,
            focus,
            _subscription: None,
        };
        home.check_xcode(cx);
        home
    }

    fn check_xcode(&mut self, cx: &mut Context<Self>) {
        if self.checking_xcode {
            return;
        }
        self.checking_xcode = true;
        let check = cx.background_spawn(async { xcode_setup::check() });
        cx.spawn(async move |this, cx| {
            let problem = check.await;
            let _ = this.update(cx, |this, cx| {
                this.checking_xcode = false;
                if problem != this.xcode {
                    this.xcode_dismissed = false;
                }
                this.xcode = problem;
                cx.notify();
            });
        })
        .detach();
    }

    /// The notice shown above the start screen and projects until Xcode works.
    fn xcode_banner(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let problem = self.xcode.as_ref().filter(|_| !self.xcode_dismissed)?;
        let (title, detail) = match problem {
            Problem::Missing => (
                "Xcode is required",
                "Alternate Xcode uses Xcode's Swift compiler, SDKs, iOS Simulator and asset tools for previews and code completion. Install Xcode from the App Store, then come back.",
            ),
            Problem::RestartNeeded => (
                "Restart to use Xcode",
                "Xcode is installed, but Alternate Xcode is not using it yet. Restart the app to use it.",
            ),
            Problem::NeedsSetup { .. } => (
                "Finish setting up Xcode",
                "Open Xcode once to accept its license and install the components it asks for, then come back.",
            ),
        };
        let action = match problem {
            Problem::Missing => Button::new("get-xcode")
                .primary()
                .small()
                .label("Get Xcode")
                .on_click(|_, _, cx| cx.open_url(xcode_setup::APP_STORE_URL)),
            Problem::RestartNeeded => Button::new("restart-for-xcode")
                .primary()
                .small()
                .label("Restart")
                .on_click(|_, _, cx| cx.restart()),
            Problem::NeedsSetup { app } => {
                let app = app.clone();
                Button::new("open-xcode")
                    .primary()
                    .small()
                    .label("Open Xcode")
                    .on_click(move |_, _, _| {
                        let _ = std::process::Command::new("/usr/bin/open").arg(&app).spawn();
                    })
            }
        };
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .bg(rgb(0x3a3221))
                .border_b_1()
                .border_color(rgb(0x5c4a24))
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size(px(16.))
                        .text_color(rgb(0xf5c451)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(0xd6cdb8))
                                .child(detail),
                        ),
                )
                .child(action)
                .child(
                    Button::new("check-xcode")
                        .ghost()
                        .small()
                        .label(if self.checking_xcode { "Checking…" } else { "Check Again" })
                        .disabled(self.checking_xcode)
                        .on_click(cx.listener(|this, _, _, cx| this.check_xcode(cx))),
                )
                .child(
                    Button::new("dismiss-xcode")
                        .ghost()
                        .xsmall()
                        .icon(IconName::X)
                        .tooltip("Hide")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.xcode_dismissed = true;
                            cx.notify();
                        })),
                ),
        )
    }

    /// Opens a project immediately, as for a path given on the command line.
    pub fn with_path(
        path: PathBuf,
        saved: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut home = Self::new(window, cx);
        home.show_project(path, saved, window, cx);
        home
    }

    fn show_project(
        &mut self,
        path: PathBuf,
        saved: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = cx.new(|cx| Project::new(path, saved, window, cx));
        recents::record(project.read(cx).recent_path());
        self._subscription = Some(cx.subscribe_in(
            &project,
            window,
            |this, _, event: &ProjectEvent, window, cx| match event {
                ProjectEvent::OpenRequested(path) => this.open(path.clone(), window, cx),
                ProjectEvent::Closed => {
                    this.project = None;
                    this._subscription = None;
                    this.recents = recents::load();
                    window.set_window_title("Alternate Xcode");
                    this.focus.focus(window, cx);
                    cx.notify();
                }
            },
        ));
        self.project = Some(project);
        self.error = None;
        self.recents = recents::load();
        cx.notify();
    }

    fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let path = path.canonicalize().unwrap_or(path);
        match resolve(&path) {
            Ok(Target::Folder(root)) => self.show_project(root, None, window, cx),
            Ok(Target::File(file, source)) => self.show_project(file, Some(source), window, cx),
            Err(error) => {
                self.error = Some(format!("Could not open {}: {error}", path.display()));
                cx.notify();
            }
        }
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = selection.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| this.open(path, window, cx));
            }
        })
        .detach();
    }

    fn forget(&mut self, path: &Path, cx: &mut Context<Self>) {
        recents::remove(path);
        self.recents = recents::load();
        cx.notify();
    }

    fn welcome(&self, cx: &Context<Self>) -> impl IntoElement {
        let actions = div()
            .w(px(360.))
            .flex()
            .flex_col()
            .items_center()
            .text_center()
            .gap_2()
            .child(
                Icon::new(IconName::Hammer)
                    .size(px(72.))
                    .text_color(rgb(0x7fa8ff)),
            )
            .child(
                div()
                    .mt_3()
                    .text_size(px(32.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Alternate Xcode"),
            )
            .child(
                div()
                    .text_color(rgb(MUTED))
                    .mb_6()
                    .child("SwiftUI editor with live preview"),
            )
            .child(
                Button::new("open-project")
                    .w_full()
                    .primary()
                    .icon(IconName::FolderOpen)
                    .label("Open Project or Folder…")
                    .tooltip("Choose a folder, .xcodeproj, Package.swift or Swift file (⌘O)")
                    .on_click(cx.listener(|this, _, window, cx| this.choose(window, cx))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Folder, .xcodeproj, Package.swift or a single Swift file"),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(
                    div()
                        .mt_2()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .bg(rgb(0x512e34))
                        .text_xs()
                        .child(error),
                )
            });

        let mut list = div()
            .id("recent-projects")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_px()
            .p_2();
        if self.recents.is_empty() {
            list = list.child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(MUTED))
                    .child("No recent projects"),
            );
        }
        for (index, path) in self.recents.iter().enumerate() {
            let open_path = path.clone();
            let forget_path = path.clone();
            list = list.child(
                div()
                    .id(("recent", index))
                    .group("recent")
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|row| row.bg(rgb(0x343b4e)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open(open_path.clone(), window, cx)
                    }))
                    .child(
                        Icon::new(kind(path).icon())
                            .size(px(22.))
                            .text_color(rgb(0x9cb8ff)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(display_name(path)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("{} · {}", kind(path).label(), tilde(path))),
                            ),
                    )
                    .child(
                        div()
                            .opacity(0.)
                            .group_hover("recent", |slot| slot.opacity(1.))
                            .child(
                                Button::new(("forget-recent", index))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .tooltip("Remove from Recent Projects")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.forget(&forget_path, cx);
                                    })),
                            ),
                    ),
            );
        }

        let recent = div()
            .w(px(380.))
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(0x24252c))
            .border_l_1()
            .border_color(rgb(EDGE))
            .child(
                div()
                    .px_5()
                    .pt_4()
                    .pb_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(rgb(MUTED))
                    .child(Icon::new(IconName::Clock).size(px(13.)))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Recent Projects"),
                    ),
            )
            .child(list);

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px_8()
                    .child(actions),
            )
            .child(recent)
    }
}

impl Render for Home {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let banner = self.xcode_banner(cx);
        if let Some(project) = &self.project {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .on_action(cx.listener(|home, _: &crate::Quit, window, cx| home.quit(window, cx)))
                // The project draws the window title bar, so the notice goes below.
                .child(div().flex_1().min_h_0().child(project.clone()))
                .children(banner)
                .into_any_element();
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .bg(rgb(0x1b1c22))
            .text_color(rgb(0xe1e4ed))
            .text_size(px(13.))
            .on_action(cx.listener(|home, _: &crate::Quit, window, cx| home.quit(window, cx)))
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| this.choose(window, cx)))
            .on_action(cx.listener(|_, _: &CloseProject, _, _| {}))
            .child(
                TitleBar::new()
                    .bg(rgb(0x25262c))
                    .border_color(rgb(EDGE))
                    .child(div().flex_1().text_color(rgb(MUTED)).child("Welcome"))
                    .children(crate::update::button(cx)),
            )
            .children(banner)
            .child(self.welcome(cx))
            .into_any_element()
    }
}

enum Target {
    Folder(PathBuf),
    File(PathBuf, String),
}

/// Keep an explicit Xcode bundle so folders containing several projects open
/// the selected one. Other workspace bundles use their containing folder.
fn resolve(path: &Path) -> std::io::Result<Target> {
    if path.is_dir() {
        if path.extension().is_some_and(|ext| ext == "xcodeproj") {
            return Ok(Target::Folder(path.to_path_buf()));
        }
        let bundle = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| matches!(ext, "xcodeproj" | "xcworkspace" | "swiftpm"));
        return Ok(Target::Folder(match path.parent() {
            Some(parent) if bundle => parent.to_path_buf(),
            _ => path.to_path_buf(),
        }));
    }
    if path.file_name().is_some_and(|name| name == "Package.swift")
        && let Some(parent) = path.parent()
    {
        return Ok(Target::Folder(parent.to_path_buf()));
    }
    Ok(Target::File(path.to_path_buf(), fs::read_to_string(path)?))
}

#[derive(Clone, Copy)]
enum Kind {
    Xcode,
    Package,
    Folder,
}

impl Kind {
    fn icon(self) -> IconName {
        match self {
            Kind::Xcode => IconName::Hammer,
            Kind::Package => IconName::Package,
            Kind::Folder => IconName::Folder,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Kind::Xcode => "Xcode project",
            Kind::Package => "Swift package",
            Kind::Folder => "Folder",
        }
    }
}

fn kind(path: &Path) -> Kind {
    if path.join("Package.swift").is_file() {
        return Kind::Package;
    }
    let xcode = fs::read_dir(path).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|ext| ext == "xcodeproj" || ext == "xcworkspace")
        })
    });
    if xcode { Kind::Xcode } else { Kind::Folder }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn tilde(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME")
        && let Ok(relative) = path.strip_prefix(&home)
    {
        return format!("~/{}", relative.display());
    }
    path.display().to_string()
}

/// Recent project roots, newest first, one absolute path per line.
pub mod recents {
    use super::MAX_RECENTS;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    fn file() -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home).join("Library/Application Support/Alternate Xcode/recent-projects"),
        )
    }

    fn read_all() -> Vec<PathBuf> {
        file()
            .and_then(|file| fs::read_to_string(file).ok())
            .map(|text| parse(&text))
            .unwrap_or_default()
    }

    fn write_all(paths: &[PathBuf]) {
        let Some(file) = file() else {
            return;
        };
        if let Some(parent) = file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(file, serialize(paths));
    }

    pub fn parse(text: &str) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = Vec::new();
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            let path = PathBuf::from(line);
            if path.is_absolute() && !paths.contains(&path) {
                paths.push(path);
            }
        }
        paths.truncate(MAX_RECENTS);
        paths
    }

    pub fn serialize(paths: &[PathBuf]) -> String {
        paths
            .iter()
            .filter_map(|path| path.to_str())
            .filter(|path| !path.contains('\n'))
            .map(|path| format!("{path}\n"))
            .collect()
    }

    pub fn push(paths: &mut Vec<PathBuf>, path: &Path) {
        paths.retain(|existing| existing != path);
        paths.insert(0, path.to_path_buf());
        paths.truncate(MAX_RECENTS);
    }

    /// Existing folders only. Missing entries stay in the file in case a
    /// volume is temporarily unmounted.
    pub fn load() -> Vec<PathBuf> {
        read_all()
            .into_iter()
            .filter(|path| path.is_dir())
            .collect()
    }

    pub fn record(path: &Path) {
        let mut paths = read_all();
        push(&mut paths, path);
        write_all(&paths);
    }

    pub fn remove(path: &Path) {
        let mut paths = read_all();
        paths.retain(|existing| existing != path);
        write_all(&paths);
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, Target, kind, recents, resolve};
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    #[test]
    fn recents_dedupe_and_order_newest_first() {
        let mut paths = recents::parse("/a\n\n/b\n/a\nrelative\n");
        assert_eq!(paths, [PathBuf::from("/a"), PathBuf::from("/b")]);
        recents::push(&mut paths, Path::new("/b"));
        assert_eq!(paths, [PathBuf::from("/b"), PathBuf::from("/a")]);
        assert_eq!(recents::parse(&recents::serialize(&paths)), paths);
    }

    #[test]
    fn preserves_explicit_xcode_bundle_and_resolves_package_folder() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("App.xcodeproj");
        fs::create_dir(&bundle).unwrap();
        let package = dir.path().join("Package.swift");
        fs::write(&package, "// swift-tools-version:5.9").unwrap();
        let file = dir.path().join("View.swift");
        fs::write(&file, "import SwiftUI").unwrap();

        assert!(matches!(resolve(&bundle), Ok(Target::Folder(root)) if root == bundle));
        assert!(matches!(resolve(&package), Ok(Target::Folder(root)) if root == dir.path()));
        assert!(matches!(resolve(&file), Ok(Target::File(path, _)) if path == file));
        assert!(matches!(kind(dir.path()), Kind::Package));
    }
}
