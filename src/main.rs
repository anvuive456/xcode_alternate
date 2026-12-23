mod asset_catalog;
mod asset_editor;
mod assets;
mod canvas;
mod file_icons;
mod navigator;
mod xcodeproj;
mod project_editor;
mod signing_teams;
mod panes;
mod save;
mod preview_session;
mod schemes;
mod preview;
use navigator::Project;
mod swift_commands;
mod swift_lsp;
mod update;
mod swift_wrap;
mod welcome;
mod xcode_setup;
use swift_commands::Lookup;

use futures::StreamExt;
use gpui_kit::component::{
    Sizable, Theme, ThemeMode, TitleBar,
    input::{
        Editor, EditorState, GoToDefinition, InputEvent, ShowCompletions, ShowHover,
        ToggleCodeActions,
    },
};
use gpui_kit::{prelude::*, *};
use serde_json::json;
use std::{fs, path::PathBuf, rc::Rc, time::Duration};

actions!(
    workspace,
    [
        Save,
        Run,
        Quit,
        FormatSwift,
        RestartSwift,
        RenameSwift,
        SwiftReferences,
        SwiftSymbols,
        SwiftWorkspaceSymbols,
        SwiftSignature
    ]
);

const SAMPLE: &str = include_str!("../examples/macOS/DeskNotes/ContentView.swift");
/// Line height relative to the 14 pt code font, close to Xcode's spacing.
const EDITOR_LINE_HEIGHT: f32 = 1.3;
const EDITOR_BG: u32 = 0x1b1c22;
const EDGE: u32 = 0x393b43;
const DIVIDER: u32 = 0x484c58;
const MUTED: u32 = 0xa1a7b5;

struct Workspace {
    project: WeakEntity<Project>,
    editor: Entity<EditorState>,
    path: PathBuf,
    saved: Option<String>,
    save_error: Option<String>,
    native_preview: Option<Rc<preview::Host>>,
    /// A newer helper process that replaces `native_preview` once it has drawn.
    pending_host: Option<Rc<preview::Host>>,
    pending_events: Task<()>,
    /// Where previews of this document run.
    destination: preview::Destination,
    /// Target of the last build, used to relate edits in other files.
    target: Option<preview::Target>,
    host_events: Task<()>,
    /// Status of the preview on iOS Simulator, when that is the destination.
    simulator_status: Option<String>,
    /// Why the preview left the iOS canvas for a simulator, shown with each build.
    fallback_note: Option<String>,
    content_size: &'static str,
    selecting: bool,
    crashed: Option<String>,
    previews: Vec<preview::Declaration>,
    preview_index: usize,
    build_failed: bool,
    build_output: SharedString,
    busy: bool,
    dark: bool,
    preview_started: bool,
    preview_paused: bool,
    preview_generation: u64,
    attempted_preview: Option<(SharedString, usize)>,
    preview_refresh: Task<()>,
    lsp: Option<Rc<swift_lsp::Session>>,
    lsp_status: String,
    lsp_task: Task<()>,
    diagnostics_task: Task<()>,
    read_only: bool,
    canvas: canvas::Canvas,
    canvas_cells: canvas::CellBounds,
    /// The iPhone frame was chosen automatically for an iOS target.
    ios_frame_applied: bool,
    /// The user picked the run destination; keep it instead of the default.
    destination_chosen: bool,
    default_destination: Task<()>,
}

pub enum DocumentEvent {
    BuildFailed,
    /// The buffer changed or was saved; previews of other files may depend on it.
    Edited,
    /// Selectable mode picked a view; show its source.
    Reveal {
        path: PathBuf,
        line: u32,
        column: u32,
    },
}

impl EventEmitter<DocumentEvent> for Workspace {}

impl Workspace {
    fn new(
        project: WeakEntity<Project>,
        path: PathBuf,
        saved: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let read_only = path.extension().is_some_and(|ext| ext == "swiftinterface");
        let source = saved.as_deref().unwrap_or(SAMPLE).to_owned();
        let previews = if Self::swift_path(&path) && !read_only {
            preview::find(&source)
        } else {
            Vec::new()
        };
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(if Self::swift_path(&path) {
                    "swift"
                } else {
                    "plaintext"
                })
                .line_number(true)
                .searchable(true)
                .default_value(source)
        });
        editor.update(cx, |state, cx| state.focus(window, cx));
        cx.subscribe(&editor, |this, editor, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let source = editor.read(cx).value();
                if this.is_swift_source() {
                    this.previews = preview::find(&source);
                    if this.previews.is_empty() || this.preview_index >= this.previews.len() {
                        this.preview_index = 0;
                        this.clear_host();
                        this.attempted_preview = None;
                        this.build_failed = false;
                    }
                }
                if let Some(lsp) = this.lsp.as_ref() {
                    lsp.sync(&source);
                }
                this.refresh_diagnostics(cx);
                this.schedule_preview_refresh(cx);
                cx.emit(DocumentEvent::Edited);
            }
            cx.notify();
        })
        .detach();
        let mut app = Self {
            project,
            editor,
            path,
            saved,
            save_error: None,
            native_preview: None,
            pending_host: None,
            pending_events: Task::ready(()),
            destination: preview::Destination::MacIsolated,
            target: None,
            host_events: Task::ready(()),
            simulator_status: None,
            fallback_note: None,
            content_size: "large",
            selecting: false,
            crashed: None,
            previews,
            preview_index: 0,
            build_failed: false,
            build_output: SharedString::default(),
            busy: false,
            dark: true,
            preview_started: false,
            preview_paused: false,
            preview_generation: 0,
            attempted_preview: None,
            preview_refresh: Task::ready(()),
            lsp: None,
            lsp_status: String::new(),
            lsp_task: Task::ready(()),
            diagnostics_task: Task::ready(()),
            read_only,
            canvas: canvas::Canvas::default(),
            canvas_cells: Default::default(),
            ios_frame_applied: false,
            destination_chosen: false,
            default_destination: Task::ready(()),
        };
        app.start_lsp(cx);
        app.choose_default_destination(cx);
        app
    }

    fn swift_path(path: &std::path::Path) -> bool {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| matches!(ext, "swift" | "swiftinterface"))
    }

    fn is_swift_source(&self) -> bool {
        Self::swift_path(&self.path) && !self.read_only
    }

    fn can_preview(&self) -> bool {
        !self.previews.is_empty()
    }

    fn file_name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    fn current_layout(&self) -> preview::Layout {
        self.previews
            .get(self.preview_index)
            .map_or(preview::Layout::Default, |declaration| declaration.layout)
    }

    fn select_preview(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.previews.len() || index == self.preview_index {
            return;
        }
        self.preview_index = index;
        self.clear_host();
        if self.busy {
            // The running build is discarded when it finishes; build again then.
            self.preview_generation += 1;
        } else {
            self.run(cx);
        }
        cx.notify();
    }

    fn set_device(&mut self, device: canvas::Device, cx: &mut Context<Self>) {
        self.canvas.device = device;
        cx.notify();
    }

    fn reset_preview_state(&mut self, cx: &mut Context<Self>) {
        if let Some(native) = &self.native_preview {
            native.reset();
            self.build_output = format!(
                "{}Preview state reset.\n",
                self.build_output
            )
            .into();
        }
        cx.notify();
    }

    /// Another file of the same target changed; rebuild once typing pauses.
    fn dependencies_changed(&mut self, cx: &mut Context<Self>) {
        if self.preview_started && !self.preview_paused {
            self.attempted_preview = None;
            self.schedule_preview_refresh(cx);
            cx.notify();
        }
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.saved.as_deref() != Some(self.editor.read(cx).value().as_ref())
    }

    fn start_lsp(&mut self, cx: &mut Context<Self>) {
        if !self.is_swift_source() {
            return;
        }
        self.lsp.take();
        self.diagnostics_task = Task::ready(());
        self.editor.update(cx, |editor, cx| {
            *editor.lsp_mut() = Default::default();
            // Wrap with … works without SourceKit-LSP and lists first.
            editor
                .lsp_mut()
                .code_action_providers
                .push(Rc::new(swift_wrap::WrapProvider));
            if let Some(diagnostics) = editor.diagnostics_mut() {
                diagnostics.clear();
            }
            editor.refresh(cx);
        });
        self.lsp_status = "Starting SourceKit-LSP…".into();
        let path = self.path.clone();
        let source = self.editor.read(cx).value().to_string();
        let executor = cx.background_executor().clone();
        self.lsp_task = cx.spawn(async move |this, cx| {
            let (session, mut events) =
                match swift_lsp::Session::start(path, source, executor).await {
                    Ok(started) => started,
                    Err(error) => {
                        let _ = this.update(cx, |this, cx| {
                            this.lsp_status = format!("{error:#}");
                            cx.notify();
                        });
                        return;
                    }
                };
            if this
                .update(cx, |this, cx| {
                    session.sync(&this.editor.read(cx).value());
                    let project = this.project.clone();
                    this.editor.update(cx, |editor, cx| {
                        let lsp = editor.lsp_mut();
                        if session.supports("completionProvider") {
                            lsp.completion_provider = Some(session.clone());
                        }
                        if session.supports("hoverProvider") {
                            lsp.hover_provider = Some(session.clone());
                        }
                        if session.supports("definitionProvider") {
                            lsp.definition_provider = Some(session.clone());
                            let session = Rc::downgrade(&session);
                            lsp.show_document = Some(Rc::new(move |params, window, cx| {
                                let Some(session) = session.upgrade() else {
                                    return true;
                                };
                                if session.is_current_file(&params.uri) {
                                    return false;
                                }
                                Project::open_definition(&project, params, window, cx);
                                true
                            }));
                        }
                        if session.supports("colorProvider") {
                            lsp.document_color_provider = Some(session.clone());
                        }
                        if session.supports("inlayHintProvider") {
                            lsp.inlay_hint_provider = Some(session.clone());
                        }
                        if session.capabilities["semanticTokensProvider"]["range"] == true {
                            lsp.semantic_tokens_provider = Some(session.clone());
                        }
                        if session.supports("codeActionProvider") {
                            lsp.code_action_providers.push(session.clone());
                        }
                        editor.refresh(cx);
                    });
                    this.lsp_status = match &session.settings.description {
                        Some(target) => format!("SourceKit-LSP · {target}"),
                        None => "SourceKit-LSP".into(),
                    };
                    this.lsp = Some(session.clone());
                    this.prepare_lsp_dependencies(cx);
                    this.refresh_diagnostics(cx);
                    cx.notify();
                })
                .is_err()
            {
                return;
            }

            while let Some(message) = events.next().await {
                if this
                    .update(cx, |this, cx| {
                        if let Some(items) = session.published(&message) {
                            session.show_diagnostics(items, &this.editor, cx);
                        }
                        match message["method"].as_str() {
                            Some("workspace/diagnostic/refresh") => this.refresh_diagnostics(cx),
                            Some(
                                "workspace/semanticTokens/refresh" | "workspace/inlayHint/refresh",
                            ) => this.editor.update(cx, |editor, cx| editor.refresh(cx)),
                            _ => {}
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.lsp_status = "SourceKit-LSP disconnected · ⌘⇧L to restart".into();
                cx.notify();
            });
        });
        cx.notify();
    }

    fn refresh_diagnostics(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.lsp.clone() else {
            return;
        };
        let source = self.editor.read(cx).value();
        self.diagnostics_task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let Ok(task) = this.update(cx, |_, cx| {
                session.request::<serde_json::Value>(
                    &source,
                    "textDocument/diagnostic",
                    json!({}),
                    cx,
                )
            }) else {
                return;
            };
            if let Ok(report) = task.await
                && let Some(items) = report.get("items")
                && let Ok(items) = serde_json::from_value(items.clone())
            {
                let _ = this.update(cx, |this, cx| {
                    if this.editor.read(cx).value() == source {
                        session.show_diagnostics(items, &this.editor, cx);
                    }
                });
            }
        });
    }

    fn format_swift(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(session) = self
            .lsp
            .as_ref()
            .filter(|session| session.supports("documentFormattingProvider"))
        else {
            self.lsp_status = "Swift formatting unavailable".into();
            cx.notify();
            return;
        };
        let source = self.editor.read(cx).value();
        let task = session.request::<Option<Vec<lsp_types::TextEdit>>>(
            &source,
            "textDocument/formatting",
            json!({"options":{"tabSize":4,"insertSpaces":true}}),
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.editor.read(cx).value() != source {
                    return;
                }
                let result = result.and_then(|edits| {
                    this.editor.update(cx, |editor, cx| {
                        swift_lsp::apply_edits(editor, edits.unwrap_or_default(), window, cx)
                    })
                });
                this.lsp_status = match result {
                    Ok(()) => "Swift formatted".into(),
                    Err(error) => error.to_string(),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Builds the target's Swift packages and dependency targets in the
    /// background, then restarts SourceKit-LSP so it can import them.
    fn prepare_lsp_dependencies(&mut self, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let prepared = cx.background_spawn(async move {
            swift_lsp::build_settings::prepare_dependencies(&path)
        });
        cx.spawn(async move |this, cx| {
            let prepared = prepared.await;
            let _ = this.update(cx, |this, cx| match prepared {
                // A no-op when the session already started with them.
                Ok(true) => this.refresh_build_settings(cx),
                Ok(false) => {}
                Err(_) => {
                    this.lsp_status
                        .push_str(" · dependencies did not build, run the preview for details");
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Restarts SourceKit-LSP when the target's files or flags changed on
    /// disk, for example after a Swift file was added to the project.
    pub(crate) fn refresh_build_settings(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.lsp.clone() else {
            return;
        };
        let path = self.path.clone();
        let current = cx.background_spawn(async move { swift_lsp::settings(&path) });
        cx.spawn(async move |this, cx| {
            if current.await == session.settings {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if this.lsp.as_ref().is_some_and(|lsp| Rc::ptr_eq(lsp, &session)) {
                    this.start_lsp(cx);
                }
            });
        })
        .detach();
    }

    fn schedule_preview_refresh(&mut self, cx: &mut Context<Self>) {
        self.preview_refresh = Task::ready(());
        if !self.preview_started || self.preview_paused || !self.can_preview() {
            return;
        }
        let project = self.project.clone();
        let id = cx.entity_id();
        self.preview_refresh = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(600))
                .await;
            let _ = this.update(cx, |this, cx| {
                let source = this.editor.read(cx).value();
                if project
                    .upgrade()
                    .is_some_and(|project| project.read(cx).preview_visible(id))
                    && this
                        .attempted_preview
                        .as_ref()
                        .is_none_or(|(attempted, index)| {
                            *attempted != source || *index != this.preview_index
                        })
                {
                    this.run(cx);
                }
            });
        });
    }

    fn toggle_preview_updates(&mut self, cx: &mut Context<Self>) {
        if !self.preview_started || !self.can_preview() {
            return;
        }
        self.preview_paused = !self.preview_paused;
        if self.preview_paused {
            self.preview_generation += 1;
        }
        self.schedule_preview_refresh(cx);
        cx.notify();
    }
}

fn bar() -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .px_4()
        .h(px(46.))
        .flex_none()
        .bg(rgb(0x25262c))
        .border_b_1()
        .border_color(rgb(EDGE))
}
impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(EDITOR_BG))
            .text_color(rgb(0xe1e4ed))
            .text_size(px(13.))
            .on_action(
                cx.listener(|this, _: &RenameSwift, window, cx| this.rename_swift(window, cx)),
            )
            .on_action(cx.listener(|this, _: &SwiftReferences, window, cx| {
                this.swift_lookup(Lookup::References, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SwiftWorkspaceSymbols, window, cx| {
                this.workspace_symbols(window, cx)
            }))
            .on_action(cx.listener(|this, _: &SwiftSymbols, window, cx| {
                this.swift_lookup(Lookup::Symbols, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SwiftSignature, window, cx| {
                this.swift_lookup(Lookup::Signature, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Save, window, cx| {
                this.save(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RestartSwift, _, cx| this.start_lsp(cx)))
            .on_action(
                cx.listener(|this, _: &FormatSwift, window, cx| this.format_swift(window, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .pt_1()
                    .font_family("Menlo")
                    .text_size(px(14.))
                    .child(
                        Editor::new(&self.editor)
                            .readonly(self.read_only)
                            .appearance(false)
                            .bordered(false)
                            // Small insets and Xcode-like line spacing instead
                            // of the form-sized defaults (1.5 line height).
                            .xsmall()
                            .line_height(relative(EDITOR_LINE_HEIGHT))
                            .h_full(),
                    ),
            )
    }
}

fn main() -> std::io::Result<()> {
    xcode_setup::use_installed_xcode();
    // Without a path, start on the welcome screen to pick a project.
    // Finder may pass a `-psn_…` process serial number to apps it launches.
    let argument = std::env::args_os()
        .skip(1)
        .find(|arg| !arg.to_string_lossy().starts_with("-psn_"));
    let initial = match argument {
        Some(arg) => {
            let path = std::path::absolute(PathBuf::from(arg))?;
            let path = path.canonicalize().unwrap_or(path);
            let saved = if path.is_dir() {
                None
            } else {
                Some(fs::read_to_string(&path)?)
            };
            Some((path, saved))
        }
        None => None,
    };
    gpui_kit::application()
        .with_assets(assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            Theme::update(cx, |theme| {
                theme.colors.tab_active = rgb(EDITOR_BG).into();
            });
            cx.bind_keys([
                KeyBinding::new("cmd-s", Save, None),
                KeyBinding::new("cmd-r", Run, None),
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-shift-l", RestartSwift, None),
                KeyBinding::new("alt-shift-f", FormatSwift, None),
                KeyBinding::new("f2", RenameSwift, Some("Input")),
                KeyBinding::new("f12", GoToDefinition, Some("Input")),
                KeyBinding::new("ctrl-space", ShowCompletions, Some("Input")),
                KeyBinding::new("cmd-k", ShowHover, Some("Input")),
                // Xcode-like Embed in: Wrap with VStack, HStack, Button, …
                KeyBinding::new("alt-space", ToggleCodeActions, Some("Input")),
                KeyBinding::new("shift-f12", SwiftReferences, Some("Input")),
                KeyBinding::new("cmd-t", SwiftWorkspaceSymbols, Some("Input")),
                KeyBinding::new("cmd-shift-o", SwiftSymbols, Some("Input")),
                KeyBinding::new("cmd-shift-space", SwiftSignature, Some("Input")),
            ]);
            navigator::bind_keys(cx);
            preview_session::refresh_devices(cx, |_| {});
            update::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit()
                }
            })
            .detach();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1300.), px(800.)),
                    cx,
                ))),
                window_min_size: Some(size(px(900.), px(520.))),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                window.set_window_title("Alternate Xcode");
                cx.activate(true);
                cx.new(|cx| match initial {
                    Some((path, saved)) => welcome::Home::with_path(path, saved, window, cx),
                    None => welcome::Home::new(window, cx),
                })
            })
            .detach_and_log_err(cx);
        });
    Ok(())
}
