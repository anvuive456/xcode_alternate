use crate::{
    file_icons,
    DIVIDER, DocumentEvent, EDGE, EDITOR_BG, MUTED, Workspace, bar, canvas, panes, swift_lsp,
};
use crate::{
    asset_catalog,
    asset_editor::{AssetEditor, AssetsChanged},
    project_editor::{ProjectChanged, ProjectEditor},
    xcodeproj::{self, Node, XcodeProject},
};
use gpui_kit::{
    assets::IconName,
    base::Disableable,
    component::{
        Icon, Selectable, Sizable, TitleBar, WindowExt,
        button::{Button, ButtonVariants},
        input::Search,
        list::ListItem,
        resizable::{ResizableState, h_resizable, resizable_panel, v_resizable},
        tab::{Tab, TabBar},
        tree::{TreeEvent, TreeItem, TreeState, tree},
    },
    prelude::*,
    *,
};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
};

#[path = "scheme_ui.rs"]
mod scheme_ui;

actions!(
    navigator,
    [
        CloseTab,
        OpenFolder,
        ToggleNavigator,
        TogglePreview,
        ToggleConsole,
        OpenSelectedFile,
        CloseProject,
        EditScheme,
        NewScheme,
        ManageSchemes
    ]
);

pub enum ProjectEvent {
    /// The user closed the project and wants the start screen.
    Closed,
    OpenRequested(PathBuf),
}

impl EventEmitter<ProjectEvent> for Project {}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-w", CloseTab, None),
        KeyBinding::new("cmd-o", OpenFolder, None),
        KeyBinding::new("cmd-0", ToggleNavigator, None),
        KeyBinding::new("alt-cmd-0", TogglePreview, None),
        KeyBinding::new("cmd-j", ToggleConsole, None),
        KeyBinding::new("enter", OpenSelectedFile, Some("Tree")),
        KeyBinding::new("cmd-shift-w", CloseProject, None),
        // Xcode's Edit Scheme shortcut, ⌘<.
        KeyBinding::new("cmd-<", EditScheme, None),
        KeyBinding::new("cmd-shift-,", EditScheme, None),
        KeyBinding::new("cmd-shift-<", EditScheme, None),
    ]);
}

const TAB_STRIP: u32 = 0x282a32;

/// What the editor area shows.
#[derive(Clone, Copy, PartialEq)]
enum Pane {
    /// The active text document, if any.
    Document,
    Project,
    /// An open asset catalog, by index into `asset_tabs`.
    Assets(usize),
}

struct AssetTab {
    path: PathBuf,
    editor: Entity<AssetEditor>,
    _subscription: Subscription,
}

struct OpenDocument {
    path: PathBuf,
    document: Entity<Workspace>,
    missing: bool,
    _subscriptions: [Subscription; 2],
}

pub struct Project {
    root: PathBuf,
    xcode: Option<XcodeProject>,
    /// Schemes of the Xcode project and the selected one.
    schemes: Vec<crate::schemes::Scheme>,
    scheme: Option<String>,
    project_editor: Option<Entity<ProjectEditor>>,
    pane: Pane,
    asset_tabs: Vec<AssetTab>,
    tree: Entity<TreeState>,
    expanded: HashSet<PathBuf>,
    tabs: Vec<OpenDocument>,
    active: Option<usize>,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    show_navigator: bool,
    show_preview: bool,
    mounted_preview: Vec<Weak<crate::preview::Host>>,
    /// Keeps the canvas on this document while other tabs are edited.
    pinned: Option<Entity<Workspace>>,
    menu_open: bool,
    dialog_watch: Option<Task<()>>,
    menu_reveal: Option<Task<()>>,
    show_console: bool,
    columns: Entity<ResizableState>,
    rows: Entity<ResizableState>,
    error: Option<String>,
    tab_scroll: ScrollHandle,
    reveal_tab: bool,
}

impl Project {
    pub fn new(
        path: PathBuf,
        saved: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let bundle = xcodeproj::bundle_of(&path);
        let catalog = asset_catalog::is_catalog(&path) && path.is_dir();
        let folder = (path.is_dir() && !catalog) || bundle.is_some();
        let root = if let Some(bundle) = &bundle {
            bundle.parent().unwrap_or(&path).to_path_buf()
        } else if folder {
            path.clone()
        } else {
            project_root(&path)
        };
        let bundle = bundle.or_else(|| xcodeproj::find_in(&root));
        let loaded = bundle.as_deref().map(xcodeproj::load).transpose();
        let (xcode, error) = match loaded {
            Ok(project) => (project, None),
            Err(e) => (None, Some(e.to_string())),
        };
        let tree = cx.new(|cx| TreeState::new(cx));
        cx.subscribe(&tree, |this, _, event: &TreeEvent, cx| {
            match event {
                TreeEvent::Expanded(id) => {
                    this.expanded.insert(PathBuf::from(id.as_str()));
                }
                TreeEvent::Collapsed(id) => {
                    this.expanded.remove(Path::new(id.as_str()));
                }
            }
            this.rebuild_tree(false, cx);
        })
        .detach();
        let mut project = Self {
            root,
            xcode,
            schemes: Vec::new(),
            scheme: None,
            project_editor: None,
            pane: Pane::Document,
            asset_tabs: Vec::new(),
            tree,
            expanded: HashSet::new(),
            tabs: Vec::new(),
            active: None,
            back: Vec::new(),
            forward: Vec::new(),
            show_navigator: true,
            show_preview: true,
            mounted_preview: Vec::new(),
            pinned: None,
            menu_open: false,
            dialog_watch: None,
            menu_reveal: None,
            show_console: false,
            columns: cx.new(|_| ResizableState::default()),
            rows: cx.new(|_| ResizableState::default()),
            error,
            tab_scroll: ScrollHandle::new(),
            reveal_tab: false,
        };
        project.reload_schemes(cx);
        if let Some(xcode) = &project.xcode {
            project.expanded.insert(xcode.bundle.clone());
            expand_project_groups(&xcode.groups, &xcode.bundle, &mut project.expanded);
        }
        if folder {
            if project.xcode.is_some() {
                project.open_project_editor(window, cx);
            }
            project.rebuild_tree(false, cx);
        } else if catalog {
            project.rebuild_tree(false, cx);
            project.open_asset_catalog(path, window, cx);
        } else {
            project.add_document(path, saved, window, cx);
        }
        project
    }

    fn open_project_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.xcode.clone() else {
            return;
        };
        if self.project_editor.is_none() {
            let editor = cx.new(|cx| ProjectEditor::new(project, window, cx));
            cx.subscribe(&editor, |this, editor, _: &ProjectChanged, cx| {
                this.xcode = Some(editor.read(cx).project.clone());
                for tab in &this.tabs {
                    tab.document.update(cx, |doc, cx| {
                        if doc.is_swift_source() {
                            doc.start_lsp(cx);
                            doc.dependencies_changed(cx);
                        }
                    });
                }
                this.rebuild_tree(false, cx);
            })
            .detach();
            self.project_editor = Some(editor);
        }
        self.pane = Pane::Project;
        self.reveal_tab = true;
        self.project_editor
            .as_ref()
            .unwrap()
            .read(cx)
            .focus_handle()
            .focus(window, cx);
        self.rebuild_tree(true, cx);
    }

    fn close_project_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.project_editor = None;
        if self.pane == Pane::Project {
            self.pane = Pane::Document;
            if let Some(index) = self.active {
                self.focus_tab(index, window, cx);
            } else {
                self.tree.update(cx, |tree, cx| tree.focus(window, cx));
            }
        }
        cx.notify();
    }

    fn refresh_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bundle = self
            .xcode
            .as_ref()
            .map(|p| p.bundle.clone())
            .or_else(|| xcodeproj::find_in(&self.root));
        if let Some(bundle) = bundle {
            match xcodeproj::load(&bundle) {
                Ok(project) => {
                    self.xcode = Some(project);
                    self.error = None;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
            self.reload_schemes(cx);
            if let Some(editor) = &self.project_editor {
                editor.update(cx, |editor, cx| editor.reload(window, cx));
            }
        }
        self.rebuild_tree(false, cx);
        self.refresh_build_settings(cx);
    }

    /// Files may have been added or removed outside the app.
    pub fn refresh_build_settings(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.document
                .update(cx, |doc, cx| doc.refresh_build_settings(cx));
        }
    }

    pub fn recent_path(&self) -> &Path {
        self.xcode
            .as_ref()
            .map(|p| p.bundle.as_path())
            .unwrap_or(&self.root)
    }

    fn close_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_close(None, window, cx, |project, _, cx| project.finish_close(cx));
    }

    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_close(None, window, cx, |_, window, _| window.remove_window());
    }

    fn confirm_close(
        &mut self,
        only: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
        finish: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let dirty = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(index, tab)| {
                only.is_none_or(|i| i == *index) && tab.document.read(cx).is_dirty(cx)
            })
            .map(|(_, tab)| tab.document.clone())
            .collect::<Vec<_>>();
        if dirty.is_empty() {
            finish(self, window, cx);
            return;
        }
        let names = dirty
            .iter()
            .map(|doc| doc.read(cx).file_name())
            .collect::<Vec<_>>()
            .join(", ");
        let save = if dirty.len() == 1 { "Save" } else { "Save All" };
        self.set_menu_open(true, cx);
        let choice = window.prompt(
            PromptLevel::Warning,
            "Save changes before closing?",
            Some(&names),
            &[
                PromptButton::ok(save),
                PromptButton::cancel("Cancel"),
                PromptButton::new("Discard Changes"),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let choice = choice.await;
            let _ = this.update_in(cx, |project, window, cx| {
                project.set_menu_open(false, cx);
                match choice {
                    Ok(0) => {
                        for doc in dirty {
                            if !doc.update(cx, |doc, cx| doc.save(window, cx)) {
                                if let Some(i) =
                                    project.tabs.iter().position(|tab| tab.document == doc)
                                {
                                    project.select_tab(i, window, cx);
                                }
                                return;
                            }
                        }
                    }
                    Ok(2) => {}
                    _ => return,
                }
                finish(project, window, cx);
            });
        })
        .detach();
    }

    fn finish_close(&mut self, cx: &mut Context<Self>) {
        // Detach the AppKit view now; the start screen paints no preview host.
        for host in self
            .mounted_preview
            .drain(..)
            .filter_map(|host| host.upgrade())
        {
            host.unmount();
        }
        cx.emit(ProjectEvent::Closed);
    }

    fn rebuild_tree(&mut self, reveal: bool, cx: &mut Context<Self>) {
        for tab in &mut self.tabs {
            tab.missing =
                tab.document.read(cx).saved.is_some() && matches!(tab.path.try_exists(), Ok(false));
        }
        let active = self.active_path();
        let active = active.as_ref();
        if reveal
            && let Some(path) = active
            && let Ok(relative) = path.strip_prefix(&self.root)
        {
            for parent in relative.ancestors().skip(1) {
                self.expanded.insert(self.root.join(parent));
            }
        }
        if reveal && let (Some(project), Some(path)) = (&self.xcode, active) {
            reveal_project_path(project, path, &mut self.expanded);
        }
        let items = match &self.xcode {
            Some(project) => Ok(vec![project_tree(project, &self.expanded)]),
            None => directory_items(&self.root, &self.expanded),
        };
        let selected = active
            .and_then(|path| path.to_str())
            .map(SharedString::from);
        match items {
            Ok(mut items) => {
                if let Some(path) = active
                    && path.parent() == Some(&self.root)
                    && !path.exists()
                    && let Some(item) = file_item(path, false)
                {
                    items.insert(0, item);
                }
                self.tree.update(cx, |tree, cx| {
                    let prior = tree.selected_item().map(|item| item.id.clone());
                    tree.set_items(items, cx);
                    let id = if reveal {
                        selected.as_ref()
                    } else {
                        prior.as_ref()
                    };
                    let index = id.and_then(|id| tree.index_of(id));
                    tree.set_selected_index(index, cx);
                    if reveal && let Some(index) = index {
                        tree.scroll_to_item(index, ScrollStrategy::Top);
                    }
                });
            }
            Err(error) => {
                self.error = Some(format!("Could not read folder: {error}"));
                self.tree.update(cx, |tree, cx| tree.set_items(vec![], cx));
            }
        }
        cx.notify();
    }

    /// The file or bundle the editor area shows, for the navigator selection.
    fn active_path(&self) -> Option<PathBuf> {
        match self.pane {
            Pane::Project => self.xcode.as_ref().map(|p| p.bundle.clone()),
            Pane::Assets(index) => self.asset_tabs.get(index).map(|tab| tab.path.clone()),
            Pane::Document => self.active.map(|index| self.tabs[index].path.clone()),
        }
    }

    fn open_asset_catalog(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let index = match self.asset_tabs.iter().position(|tab| tab.path == path) {
            Some(index) => {
                // Pick up changes made outside the editor, as Xcode does on focus.
                self.asset_tabs[index]
                    .editor
                    .update(cx, |editor, cx| editor.reload(window, cx));
                index
            }
            None => {
                let editor = cx.new(|cx| AssetEditor::new(path.clone(), window, cx));
                let subscription = cx.subscribe(&editor, |this, _, _: &AssetsChanged, cx| {
                    // Previews compile the catalog with actool; rebuild them.
                    for tab in &this.tabs {
                        tab.document.update(cx, |doc, cx| {
                            if doc.is_swift_source() {
                                doc.dependencies_changed(cx);
                            }
                        });
                    }
                    cx.notify();
                });
                self.asset_tabs.push(AssetTab {
                    path,
                    editor,
                    _subscription: subscription,
                });
                self.asset_tabs.len() - 1
            }
        };
        self.pane = Pane::Assets(index);
        self.error = None;
        self.reveal_tab = true;
        self.asset_tabs[index]
            .editor
            .read(cx)
            .focus_handle()
            .focus(window, cx);
        self.rebuild_tree(true, cx);
    }

    fn close_asset_catalog(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.asset_tabs.len() {
            return;
        }
        self.asset_tabs.remove(index);
        match self.pane {
            Pane::Assets(shown) if shown == index => {
                self.pane = Pane::Document;
                if !self.asset_tabs.is_empty() {
                    let next = index.min(self.asset_tabs.len() - 1);
                    self.pane = Pane::Assets(next);
                    self.asset_tabs[next].editor.read(cx).focus_handle().focus(window, cx);
                } else if let Some(active) = self.active {
                    self.focus_tab(active, window, cx);
                } else if self.project_editor.is_some() {
                    self.open_project_editor(window, cx);
                } else {
                    self.tree.update(cx, |tree, cx| tree.focus(window, cx));
                }
            }
            Pane::Assets(shown) if shown > index => self.pane = Pane::Assets(shown - 1),
            _ => {}
        }
        self.rebuild_tree(true, cx);
    }

    fn add_document(
        &mut self,
        path: PathBuf,
        saved: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = cx.weak_entity();
        let document = cx.new(|cx| Workspace::new(project, path.clone(), saved, window, cx));
        let observe = cx.observe(&document, |_, _, cx| cx.notify());
        let edits = cx.subscribe_in(
            &document,
            window,
            |this, edited, event: &DocumentEvent, window, cx| match event {
                DocumentEvent::BuildFailed => {
                    if this.preview_document().as_ref() == Some(edited) {
                        this.show_console = true;
                        cx.notify();
                    }
                }
                DocumentEvent::Edited => this.document_edited(edited, cx),
                DocumentEvent::Reveal { path, line, column } => {
                    this.open_location(path.clone(), *line, *column, window, cx)
                }
            },
        );
        self.tabs.push(OpenDocument {
            path,
            document,
            missing: false,
            _subscriptions: [observe, edits],
        });
        self.select_tab(self.tabs.len() - 1, window, cx);
    }

    /// The document whose preview the canvas shows: the pinned one, else the active tab.
    pub fn preview_document(&self) -> Option<Entity<Workspace>> {
        if self.pane != Pane::Document {
            return None;
        }
        self.pinned
            .clone()
            .or_else(|| self.active.map(|index| self.tabs[index].document.clone()))
    }

    pub fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        if self.pinned.take().is_none() {
            self.pinned = self
                .active
                .map(|index| self.tabs[index].document.clone())
                .filter(|doc| doc.read(cx).can_preview());
        }
        if let Some(doc) = self.preview_document() {
            doc.update(cx, |doc, cx| doc.schedule_preview_refresh(cx));
        }
        cx.notify();
    }

    pub fn set_menu_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if open {
            self.menu_reveal = None;
            self.menu_open = true;
            cx.notify();
            return;
        }
        // A menu closes on mouse down. Showing the preview right away would put
        // it under the pointer, and the mouse up would land in the preview
        // instead of the menu item. Wait for the click to finish.
        self.menu_reveal = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.menu_open = false;
                this.menu_reveal = None;
                cx.notify();
            });
        }));
    }

    /// Unsaved Swift buffers of open tabs other than `except`, for preview builds.
    pub fn unsaved_buffers(&self, except: EntityId, cx: &App) -> HashMap<PathBuf, String> {
        self.tabs
            .iter()
            .filter(|tab| tab.document.entity_id() != except)
            .filter(|tab| tab.document.read(cx).is_swift_source())
            .filter(|tab| tab.document.read(cx).is_dirty(cx))
            .map(|tab| {
                (
                    tab.path.clone(),
                    tab.document.read(cx).editor.read(cx).value().to_string(),
                )
            })
            .collect()
    }

    fn document_edited(&mut self, edited: &Entity<Workspace>, cx: &mut Context<Self>) {
        let Some(preview) = self.preview_document().filter(|doc| doc != edited) else {
            return;
        };
        let path = &edited.read(cx).path;
        if Workspace::swift_path(path) && preview.read(cx).depends_on(path) {
            preview.update(cx, |doc, cx| doc.dependencies_changed(cx));
        }
    }

    /// Opens `path` and moves the cursor to a 1-based line and column.
    pub fn open_location(
        &mut self,
        path: PathBuf,
        line: u32,
        column: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(document) = self.open_file(path, window, cx) {
            let editor = document.read(cx).editor.clone();
            editor.update(cx, |editor, cx| {
                let position = gpui_kit::component::input::Position::new(
                    line.saturating_sub(1),
                    column.saturating_sub(1),
                );
                editor.set_cursor_position(position, window, cx);
                editor.focus(window, cx);
            });
        }
    }

    fn select_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(previous) = self.active.filter(|previous| *previous != index) {
            self.back.push(self.tabs[previous].path.clone());
            self.forward.clear();
        }
        self.focus_tab(index, window, cx);
    }

    fn focus_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        self.pane = Pane::Document;
        self.active = Some(index);
        self.reveal_tab = true;
        self.error = None;
        let editor = tab.document.read(cx).editor.clone();
        editor.update(cx, |editor, cx| editor.focus(window, cx));
        tab.document
            .update(cx, |doc, cx| doc.schedule_preview_refresh(cx));
        self.rebuild_tree(true, cx);
    }

    fn history_available(&self, forward: bool) -> bool {
        if self.pane != Pane::Document && !forward && self.active.is_some() {
            return true;
        }
        let active = self.active.map(|index| &self.tabs[index].path);
        let history = if forward { &self.forward } else { &self.back };
        history.iter().any(|path| Some(path) != active)
    }

    fn navigate_tabs(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.pane != Pane::Document
            && !forward
            && let Some(index) = self.active
        {
            self.focus_tab(index, window, cx);
            return;
        }
        let (history, opposite) = if forward {
            (&mut self.forward, &mut self.back)
        } else {
            (&mut self.back, &mut self.forward)
        };
        while let Some(path) = history.pop() {
            let Some(index) = self.tabs.iter().position(|tab| tab.path == path) else {
                continue;
            };
            if self.active == Some(index) {
                continue;
            }
            if let Some(current) = self.active {
                opposite.push(self.tabs[current].path.clone());
            }
            self.focus_tab(index, window, cx);
            break;
        }
    }

    fn open_file(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Workspace>> {
        let path = path.canonicalize().unwrap_or(path);
        // A catalog, or a file inside one, opens in the asset editor.
        if let Some(catalog) = asset_catalog::catalog_of(&path).filter(|c| c.is_dir()) {
            self.open_asset_catalog(catalog, window, cx);
            return None;
        }
        if let Some(bundle) = xcodeproj::bundle_of(&path) {
            if self.xcode.as_ref().is_some_and(|p| p.bundle == bundle) {
                self.open_project_editor(window, cx);
            }
            return None;
        }
        if let Some(index) = self.tabs.iter().position(|tab| tab.path == path) {
            self.select_tab(index, window, cx);
        } else {
            let source = match fs::read_to_string(&path) {
                Ok(source) => source,
                Err(error) => {
                    self.error = Some(format!("Could not open {}: {error}", display_name(&path)));
                    cx.notify();
                    return None;
                }
            };
            self.add_document(path, Some(source), window, cx);
        }
        self.active.map(|index| self.tabs[index].document.clone())
    }

    pub fn open_definition(
        project: &WeakEntity<Self>,
        params: &lsp_types::ShowDocumentParams,
        window: &mut Window,
        cx: &mut App,
    ) {
        if params.external == Some(true) {
            cx.open_url(params.uri.as_str());
            return;
        }
        let Some(path) = url::Url::parse(params.uri.as_str())
            .ok()
            .and_then(|uri| uri.to_file_path().ok())
        else {
            return;
        };
        let _ = project.update(cx, |project, cx| {
            if let Some(document) = project.open_file(path, window, cx)
                && let Some(range) = params.selection
            {
                let editor = document.read(cx).editor.clone();
                editor.update(cx, |editor, cx| {
                    let position = swift_lsp::editor_range(editor.text(), range).start;
                    editor.set_cursor_position(position, window, cx);
                });
            }
        });
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("Open Folder".into()),
        });
        // The system open panel is another window; floating previews would cover it.
        self.menu_open = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let selection = selection.await;
            let _ = this.update(cx, |this, cx| this.set_menu_open(false, cx));
            if let Ok(Ok(Some(paths))) = selection
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.confirm_close(None, window, cx, move |_, _, cx| {
                        cx.emit(ProjectEvent::OpenRequested(path));
                    });
                });
            }
        })
        .detach();
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let document = tab.document.clone();
        self.confirm_close(Some(index), window, cx, move |project, window, cx| {
            if let Some(index) = project.tabs.iter().position(|tab| tab.document == document) {
                project.remove_tab(index, window, cx);
            }
        });
    }

    fn remove_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let other_pane = self.pane != Pane::Document;
        let closed = self.tabs.remove(index);
        if self.pinned.as_ref() == Some(&closed.document) {
            self.pinned = None;
        }
        self.back.retain(|path| *path != closed.path);
        self.forward.retain(|path| *path != closed.path);
        self.active = self.active.and_then(|active| {
            if self.tabs.is_empty() {
                None
            } else if active > index {
                Some(active - 1)
            } else {
                Some(active.min(self.tabs.len() - 1))
            }
        });
        if other_pane {
            self.rebuild_tree(true, cx);
        } else if let Some(active) = self.active {
            self.focus_tab(active, window, cx);
        } else if let Some(last) = self.asset_tabs.last() {
            let path = last.path.clone();
            self.open_asset_catalog(path, window, cx);
        } else if self.project_editor.is_some() {
            self.open_project_editor(window, cx);
        } else {
            self.rebuild_tree(true, cx);
            self.tree.update(cx, |tree, cx| tree.focus(window, cx));
        }
    }

    fn title_bar(&self, cx: &Context<Self>) -> TitleBar {
        TitleBar::new()
            .bg(rgb(0x25262c))
            .border_color(rgb(EDGE))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pr_3()
                    .child(tree_icon(IconName::FolderCode, MUTED))
                    .when(
                        self.xcode
                            .as_ref()
                            .is_none_or(|p| self.scheme.as_ref() != Some(&p.name)),
                        |bar| {
                            bar.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(
                                        self.xcode
                                            .as_ref()
                                            .map(|p| p.name.clone())
                                            .unwrap_or_else(|| display_name(&self.root)),
                                    ),
                            )
                        },
                    )
                    .when(self.xcode.is_some(), |bar| {
                        bar.child(
                            div().ml_2().flex_none().child(self.scheme_menu(cx)),
                        )
                    }),
            )
            .children(crate::update::button(cx))
    }

    fn navigator_button(&self, cx: &Context<Self>) -> Button {
        let label = if self.show_navigator {
            "Hide Navigator"
        } else {
            "Show Navigator"
        };
        Button::new("toggle-navigator")
            .ghost()
            .xsmall()
            .icon(IconName::PanelLeft)
            .selected(self.show_navigator)
            .toggled(self.show_navigator)
            .accessibility_label(label)
            .tooltip(format!("{label} (⌘0)"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_navigator(cx)))
    }

    fn preview_button(&self, eligible: bool, cx: &Context<Self>) -> Button {
        let label = if self.show_preview {
            "Hide SwiftUI Preview"
        } else {
            "Show SwiftUI Preview"
        };
        Button::new("toggle-preview")
            .ghost()
            .xsmall()
            .icon(IconName::PanelRight)
            .selected(self.show_preview && eligible)
            .toggled(self.show_preview && eligible)
            .disabled(!eligible)
            .accessibility_label(label)
            .tooltip(if eligible {
                format!("{label} (⌥⌘0)")
            } else {
                "Add #Preview to the Swift file".into()
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_preview(cx)))
    }

    fn toggle_navigator(&mut self, cx: &mut Context<Self>) {
        self.show_navigator = !self.show_navigator;
        cx.notify();
    }

    pub fn preview_visible(&self, document: EntityId) -> bool {
        self.show_preview
            && self
                .preview_document()
                .is_some_and(|doc| doc.entity_id() == document)
    }

    fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self
            .preview_document()
            .filter(|doc| doc.read(cx).can_preview())
        else {
            return;
        };
        self.show_preview = !self.show_preview;
        if self.show_preview {
            doc.update(cx, |doc, cx| doc.schedule_preview_refresh(cx));
        }
        cx.notify();
    }

    fn navigator(&self, cx: &Context<Self>) -> impl IntoElement {
        let project = cx.weak_entity();
        let active = self.active_path();
        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .bg(rgb(0x24252c))
            .child(
                bar()
                    .h(px(40.))
                    .px_3()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                self.xcode
                                    .as_ref()
                                    .map(|p| p.name.clone())
                                    .unwrap_or_else(|| display_name(&self.root)),
                            ),
                    )
                    .child(
                        Button::new("open-folder")
                            .ghost()
                            .xsmall()
                            .icon(IconName::FolderOpen)
                            .tooltip("Open Folder")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_folder(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("close-project")
                            .ghost()
                            .xsmall()
                            .icon(IconName::LogOut)
                            .tooltip("Close Project (⌘⇧W)")
                            .accessibility_label("Close Project")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.close_project(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("refresh-tree")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("Refresh Files")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.error = None;
                                this.refresh_project(window, cx);
                            })),
                    ),
            )
            .child(div().flex_1().min_h_0().pt_1().child(tree(
                &self.tree,
                move |_, entry, _, _, _| {
                    let path = PathBuf::from(entry.item().id.as_str());
                    let folder = entry.is_folder();
                    let is_project = path.extension().is_some_and(|ext| ext == "xcodeproj");
                    let indent = (entry.depth() as f32 * 13.).min(104.);
                    let mut row = ListItem::new(entry.item().id.clone())
                        .px_1()
                        .py_0()
                        .text_sm()
                        .child(
                            div()
                                .h(px(22.))
                                .w_full()
                                .flex()
                                .items_center()
                                .gap_1()
                                .pl(px(3. + indent))
                                .pr_2()
                                .when(active.as_ref() == Some(&path), |row| {
                                    row.bg(rgb(0x343b4e)).rounded_sm()
                                })
                                .child(div().w(px(13.)).flex_none().when(folder, |slot| {
                                    if is_project {
                                        let project = project.clone();
                                        let path = path.clone();
                                        slot.child(
                                            Button::new("project-disclosure")
                                                .ghost()
                                                .xsmall()
                                                .icon(if entry.is_expanded() {
                                                    IconName::ChevronDown
                                                } else {
                                                    IconName::ChevronRight
                                                })
                                                .tooltip("Expand or collapse project")
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    let _ = project.update(cx, |this, cx| {
                                                        if !this.expanded.remove(&path) {
                                                            this.expanded.insert(path.clone());
                                                        }
                                                        this.rebuild_tree(false, cx);
                                                    });
                                                }),
                                        )
                                    } else {
                                        slot.child(tree_icon(
                                            if entry.is_expanded() {
                                                IconName::ChevronDown
                                            } else {
                                                IconName::ChevronRight
                                            },
                                            MUTED,
                                        ))
                                    }
                                }))
                                .child(if is_project {
                                    tree_icon(IconName::Hammer, file_icons::PROJECT).into_any_element()
                                } else {
                                    file_icons::icon_element(&path, folder, entry.is_expanded())
                                })
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .child(entry.item().label.clone()),
                                ),
                        );
                    if !folder || is_project {
                        let project = project.clone();
                        row = row.on_click(move |_, window, cx| {
                            if is_project {
                                cx.stop_propagation();
                            }
                            let _ = project
                                .update(cx, |this, cx| this.open_file(path.clone(), window, cx));
                        });
                    }
                    row
                },
            )))
    }

    fn tab_bar(&mut self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let assets_start = self.tabs.len();
        let project_index = assets_start + self.asset_tabs.len();
        if std::mem::take(&mut self.reveal_tab)
            && let Some(index) = match self.pane {
                Pane::Project => Some(project_index),
                Pane::Assets(index) => Some(assets_start + index),
                Pane::Document => self.active,
            }
        {
            let scroll = self.tab_scroll.clone();
            window.on_next_frame(move |_, _| scroll.scroll_to_item(index));
        }
        let mut tabs = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let dirty = tab.document.read(cx).is_dirty(cx);
                let name = display_name(&tab.path);
                let duplicated = self
                    .tabs
                    .iter()
                    .filter(|other| other.path.file_name() == tab.path.file_name())
                    .count()
                    > 1;
                let label = if duplicated {
                    format!(
                        "{name} · {}",
                        tab.path.parent().map(display_name).unwrap_or_default()
                    )
                } else {
                    name.clone()
                };
                let active = self.pane == Pane::Document && self.active == Some(index);
                Tab::new()
                    .group("editor-tab")
                    .when(tab.missing, |tab| tab.line_through())
                    .label(label)
                    .aria_label(tab.path.to_string_lossy().into_owned())
                    .prefix(
                        div()
                            .pl_2()
                            .child(file_icons::icon_element(&tab.path, false, false)),
                    )
                    .suffix(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when(dirty, |d| {
                                d.child(div().size(px(6.)).rounded_full().bg(rgb(0xffa07d)))
                            })
                            .child(
                                div()
                                    .when(!active, |slot| {
                                        slot.opacity(0.)
                                            .group_hover("editor-tab", |hover| hover.opacity(1.))
                                    })
                                    .child(
                                        Button::new(("close-tab", index))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::X)
                                            .tooltip(format!("Close {name}"))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.close_tab(index, window, cx);
                                            })),
                                    ),
                            )
                            .child(div().w(px(1.)).h(px(32.)).bg(rgb(DIVIDER))),
                    )
            })
            .collect::<Vec<_>>();
        for (index, tab) in self.asset_tabs.iter().enumerate() {
            let name = display_name(&tab.path);
            let active = self.pane == Pane::Assets(index);
            tabs.push(
                Tab::new()
                    .group("editor-tab")
                    .label(name.clone())
                    .aria_label(tab.path.to_string_lossy().into_owned())
                    .prefix(
                        div()
                            .pl_2()
                            .child(file_icons::icon_element(&tab.path, false, false)),
                    )
                    .suffix(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .when(!active, |slot| {
                                        slot.opacity(0.)
                                            .group_hover("editor-tab", |hover| hover.opacity(1.))
                                    })
                                    .child(
                                        Button::new(("close-assets-tab", index))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::X)
                                            .tooltip(format!("Close {name}"))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.close_asset_catalog(index, window, cx);
                                            })),
                                    ),
                            )
                            .child(div().w(px(1.)).h(px(32.)).bg(rgb(DIVIDER))),
                    ),
            );
        }
        if let Some(editor) = &self.project_editor {
            tabs.push(
                Tab::new()
                    .label(editor.read(cx).project.name.clone())
                    .prefix(
                        div()
                            .pl_2()
                            .child(tree_icon(IconName::Hammer, file_icons::PROJECT)),
                    )
                    .suffix(
                        Button::new("close-project-tab")
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .tooltip("Close Project Settings")
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_project_editor(window, cx);
                            })),
                    ),
            );
        }
        let history = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .h_full()
            .px_1()
            .border_r_1()
            .border_color(rgb(DIVIDER))
            .child(
                Button::new("tab-back")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ArrowLeft)
                    .tooltip("Previous File")
                    .accessibility_label("Previous File")
                    .disabled(!self.history_available(false))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.navigate_tabs(false, window, cx)),
                    ),
            )
            .child(
                Button::new("tab-forward")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ArrowRight)
                    .tooltip("Next File")
                    .accessibility_label("Next File")
                    .disabled(!self.history_available(true))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.navigate_tabs(true, window, cx)),
                    ),
            );
        TabBar::new("documents")
            .w_full()
            .h(px(32.))
            .flex_none()
            .bg(rgb(TAB_STRIP))
            .prefix(history)
            .track_scroll(&self.tab_scroll)
            .max_width(px(230.))
            .menu(true)
            .selected_index(match self.pane {
                Pane::Project => project_index,
                Pane::Assets(index) => assets_start + index,
                Pane::Document => self.active.unwrap_or(usize::MAX),
            })
            .children(tabs)
            .on_click(cx.listener(|this, index: &usize, window, cx| {
                let assets_start = this.tabs.len();
                if *index < assets_start {
                    this.select_tab(*index, window, cx);
                } else if let Some(tab) = this.asset_tabs.get(*index - assets_start) {
                    let path = tab.path.clone();
                    this.open_asset_catalog(path, window, cx);
                } else {
                    this.open_project_editor(window, cx);
                }
            }))
    }

    fn editor_toolbar(&self, cx: &Context<Self>) -> impl IntoElement {
        let document = self.active.map(|index| self.tabs[index].document.clone());
        let path = self.active.map(|index| &self.tabs[index].path);
        let title = path.map(|path| {
            path.strip_prefix(&self.root)
                .unwrap_or(path)
                .to_string_lossy()
                .into_owned()
        });
        let mut toolbar = bar().h(px(37.)).px_3().gap_1().bg(rgb(EDITOR_BG)).child(
            div()
                .min_w_0()
                .flex_1()
                .font_family("Menlo")
                .text_size(px(12.))
                .truncate()
                .child(title.unwrap_or_else(|| "No file selected".into())),
        );

        if let Some(document) = document {
            let editor = document.read(cx).editor.clone();
            let format = document.downgrade();
            let save = document.downgrade();
            toolbar = toolbar
                .child(
                    Button::new("find-in-file")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Search)
                        .tooltip("Find in File (⌘F)")
                        .accessibility_label("Find in File")
                        .on_click(move |_, window, cx| {
                            editor.update(cx, |editor, cx| editor.focus(window, cx));
                            window.dispatch_action(Box::new(Search), cx);
                        }),
                )
                .when(document.read(cx).is_swift_source(), |bar| {
                    bar.child(
                        Button::new("format-file")
                            .ghost()
                            .xsmall()
                            .icon(IconName::TextAlignStart)
                            .tooltip("Format Swift (⌥⇧F)")
                            .accessibility_label("Format Swift")
                            .on_click(move |_, window, cx| {
                                let _ = format.update(cx, |doc, cx| doc.format_swift(window, cx));
                            }),
                    )
                })
                .when(!document.read(cx).read_only, |bar| {
                    bar.child(
                        Button::new("save-file")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Save)
                            .tooltip("Save File (⌘S)")
                            .accessibility_label("Save File")
                            .on_click(move |_, window, cx| {
                                let _ = save.update(cx, |doc, cx| doc.save(window, cx));
                            }),
                    )
                });
        }

        toolbar
    }

    fn console_button(&self, cx: &Context<Self>) -> Button {
        let label = if self.show_console {
            "Hide Build Console"
        } else {
            "Show Build Console"
        };
        Button::new("toggle-console")
            .ghost()
            .xsmall()
            .icon(IconName::PanelBottom)
            .selected(self.show_console)
            .toggled(self.show_console)
            .tooltip(format!("{label} (⌘J)"))
            .accessibility_label(label)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_console(cx)))
    }

    fn toggle_console(&mut self, cx: &mut Context<Self>) {
        self.show_console = !self.show_console;
        cx.notify();
    }
}

impl Render for Project {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self
            .active
            .filter(|_| self.pane == Pane::Document)
            .map(|index| self.tabs[index].document.clone());
        let previewed = self.preview_document();
        let eligible = previewed
            .as_ref()
            .is_some_and(|doc| doc.read(cx).can_preview());
        let show_preview = self.show_preview && eligible;
        let native = previewed
            .as_ref()
            .filter(|_| show_preview)
            .and_then(|doc| doc.read(cx).native_preview.clone());
        let hosts = previewed
            .as_ref()
            .filter(|_| show_preview)
            .map(|doc| {
                let doc = doc.read(cx);
                [doc.native_preview.clone(), doc.pending_host.clone()]
            })
            .into_iter()
            .flatten()
            .flatten()
            .collect::<Vec<_>>();
        for old in self
            .mounted_preview
            .drain(..)
            .filter_map(|host| host.upgrade())
        {
            if !hosts.iter().any(|host| Rc::ptr_eq(host, &old)) {
                old.unmount();
            }
        }
        self.mounted_preview = hosts.iter().map(Rc::downgrade).collect();
        // AppKit views draw above GPUI, so hide them while an overlay is open.
        let dialog = window.has_active_dialog(cx);
        let covered = self.menu_open || dialog;
        if dialog && native.is_some() && self.dialog_watch.is_none() {
            // Dialogs close without notifying this view; show the preview again then.
            self.dialog_watch = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(120))
                        .await;
                    let open = this.update_in(cx, |this, window, cx| {
                        let open = window.has_active_dialog(cx);
                        if !open {
                            this.dialog_watch = None;
                            cx.notify();
                        }
                        open
                    });
                    if !matches!(open, Ok(true)) {
                        break;
                    }
                }
            }));
        }
        let editor = div()
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(self.tab_bar(window, cx))
            .when(self.pane == Pane::Document, |v| v.child(self.editor_toolbar(cx)))
            .when_some(self.error.clone(), |view, error| {
                view.child(div().px_3().py_2().bg(rgb(0x512e34)).child(error))
            })
            .child(div().min_h_0().flex_1().overflow_hidden().map(|view| {
                match self.pane {
                    Pane::Project => return view.children(self.project_editor.clone()),
                    Pane::Assets(index) => {
                        return view.children(
                            self.asset_tabs.get(index).map(|tab| tab.editor.clone()),
                        );
                    }
                    Pane::Document => {}
                }
                match &active {
                    Some(document) => view.child(document.clone()),
                    None => view
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(rgb(MUTED))
                        .child("Select a file in the navigator"),
                }
            }));
        let center = v_resizable("editor-and-console")
            .with_handle_appearance(panes::divider_appearance())
            .with_state(&self.rows)
            .child(
                resizable_panel()
                    .size_range(px(188.)..Pixels::MAX)
                    .child(editor),
            )
            .child(
                resizable_panel()
                    .size(px(190.))
                    .size_range(px(86.)..Pixels::MAX)
                    .fixed()
                    .visible(self.show_console && self.pane == Pane::Document)
                    .child(panes::console(
                        previewed
                            .as_ref()
                            .filter(|_| show_preview)
                            .or(active.as_ref()),
                        cx,
                    )),
            );
        let columns = h_resizable("workspace-panes")
            .with_handle_appearance(panes::divider_appearance())
            .with_state(&self.columns)
            .child(
                resizable_panel()
                    .size(px(218.))
                    .size_range(px(140.)..px(440.))
                    .fixed()
                    .visible(self.show_navigator)
                    .child(self.navigator(cx)),
            )
            .child(
                resizable_panel()
                    .size_range(px(320.)..Pixels::MAX)
                    .child(center),
            )
            .child(
                resizable_panel()
                    .size(px(345.))
                    .size_range(px(220.)..Pixels::MAX)
                    .fixed()
                    .visible(show_preview)
                    .child(canvas::preview_pane(
                        canvas::PaneState {
                            document: previewed.as_ref(),
                            pinned: self.pinned.is_some(),
                            covered,
                        },
                        cx,
                    )),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1b1c22))
            .text_color(rgb(0xe1e4ed))
            .text_size(px(13.))
            .on_action(
                cx.listener(|this, _: &OpenFolder, window, cx| this.choose_folder(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &CloseProject, window, cx| this.close_project(window, cx)),
            )
            .on_action(cx.listener(|this, _: &crate::Run, _, cx| {
                if let Some(document) = this
                    .preview_document()
                    .filter(|doc| doc.read(cx).can_preview())
                {
                    this.show_preview = true;
                    cx.notify();
                    // run() reads other unsaved buffers from this project.
                    cx.defer(move |cx| document.update(cx, |doc, cx| doc.run(cx)));
                }
            }))
            .on_action(cx.listener(|this, _: &EditScheme, window, cx| this.edit_scheme(window, cx)))
            .on_action(cx.listener(|this, _: &NewScheme, window, cx| this.new_scheme(window, cx)))
            .on_action(
                cx.listener(|this, _: &ManageSchemes, window, cx| this.manage_schemes(window, cx)),
            )
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                match this.pane {
                    Pane::Project => this.close_project_editor(window, cx),
                    Pane::Assets(index) => this.close_asset_catalog(index, window, cx),
                    Pane::Document => {
                        if let Some(index) = this.active {
                            this.close_tab(index, window, cx);
                        }
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleNavigator, _, cx| {
                this.toggle_navigator(cx);
            }))
            .on_action(cx.listener(|this, _: &TogglePreview, _, cx| this.toggle_preview(cx)))
            .on_action(cx.listener(|this, _: &OpenSelectedFile, window, cx| {
                let item = this.tree.read(cx).selected_entry().cloned();
                if let Some(item) = item.filter(|entry| {
                    !entry.is_folder()
                        || Path::new(entry.item().id.as_str())
                            .extension()
                            .is_some_and(|ext| ext == "xcodeproj")
                }) {
                    this.open_file(PathBuf::from(item.item().id.as_str()), window, cx);
                } else {
                    window.dispatch_action(
                        Box::new(gpui_kit::base::actions::Confirm { secondary: false }),
                        cx,
                    );
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleConsole, _, cx| this.toggle_console(cx)))
            .child(self.title_bar(cx))
            .child(div().flex_1().min_h_0().child(columns))
            .child(panes::status_bar(
                active.as_ref(),
                match self.pane {
                    Pane::Project => self
                        .xcode
                        .as_ref()
                        .map(|p| format!("Project Settings · {}", p.name)),
                    Pane::Assets(index) => self.asset_tabs.get(index).map(|tab| {
                        format!(
                            "Asset Catalog · {} · changes save automatically",
                            display_name(&tab.path)
                        )
                    }),
                    Pane::Document => None,
                },
                self.navigator_button(cx),
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(self.console_button(cx))
                    .child(self.preview_button(eligible, cx)),
                cx,
            ))
    }
}

fn project_root(path: &Path) -> PathBuf {
    path.ancestors()
        .skip(1)
        .find(|dir| {
            dir.join(".git").exists()
                || dir.join("Package.swift").is_file()
                || dir.join("buildServer.json").is_file()
                || xcodeproj::find_in(dir).is_some()
        })
        .map(Path::to_path_buf)
        .unwrap_or_else(|| swift_lsp::workspace_root(path))
}

fn directory_items(
    directory: &Path,
    expanded: &HashSet<PathBuf>,
) -> std::io::Result<Vec<TreeItem>> {
    let mut children = Vec::new();
    for entry in fs::read_dir(directory)? {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.')
            || matches!(
                name.to_str(),
                Some("target" | "node_modules" | "DerivedData")
            )
        {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_file() && !kind.is_dir() {
            continue;
        }
        let path = entry.path();
        // Asset catalogs open in the asset editor instead of expanding.
        let folder = kind.is_dir() && !asset_catalog::is_catalog(&path);
        let Some(mut item) = file_item(&path, folder) else {
            continue;
        };
        if folder && expanded.contains(&path) {
            item = match directory_items(&path, expanded) {
                Ok(children) => item.expanded(true).children(children),
                Err(_) => item.expanded(true).child(
                    TreeItem::new(format!("{}/!", path.display()), "Folder unavailable")
                        .disabled(true),
                ),
            };
        }
        children.push(item);
    }
    children.sort_by_cached_key(|item| (!item.is_folder(), item.label.to_lowercase()));
    Ok(children)
}

fn file_item(path: &Path, folder: bool) -> Option<TreeItem> {
    Some(TreeItem::new(path.to_str()?.to_owned(), display_name(path)).folder(folder))
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn tree_icon(icon: IconName, color: u32) -> Icon {
    Icon::new(icon).size(px(13.)).text_color(rgb(color))
}

fn group_key(bundle: &Path, id: &str) -> PathBuf {
    bundle.join(format!("group-{id}"))
}

fn expand_project_groups(nodes: &[Node], bundle: &Path, expanded: &mut HashSet<PathBuf>) {
    for node in nodes {
        match node {
            Node::Group { id, .. } => {
                expanded.insert(group_key(bundle, id));
            }
            Node::Folder { path, .. } => {
                expanded.insert(path.clone());
            }
            _ => {}
        }
    }
}

fn project_tree(project: &XcodeProject, expanded: &HashSet<PathBuf>) -> TreeItem {
    fn nodes(items: &[Node], bundle: &Path, expanded: &HashSet<PathBuf>) -> Vec<TreeItem> {
        items
            .iter()
            .map(|node| match node {
                Node::File { name, path } => {
                    TreeItem::new(path.to_string_lossy().into_owned(), name.clone())
                }
                Node::Group {
                    id, name, children, ..
                } => {
                    let key = group_key(bundle, id);
                    TreeItem::new(key.to_string_lossy().into_owned(), name.clone())
                        .folder(true)
                        .expanded(expanded.contains(&key))
                        .children(nodes(children, bundle, expanded))
                }
                Node::Folder { name, path, .. } => {
                    let mut item = TreeItem::new(path.to_string_lossy().into_owned(), name.clone())
                        .folder(true);
                    if expanded.contains(path) {
                        item = item.expanded(true).children(
                            directory_items(path, expanded).unwrap_or_else(|_| {
                                vec![
                                    TreeItem::new(
                                        format!("{}/!", path.display()),
                                        "Folder unavailable",
                                    )
                                    .disabled(true),
                                ]
                            }),
                        );
                    }
                    item
                }
            })
            .collect()
    }
    TreeItem::new(
        project.bundle.to_string_lossy().into_owned(),
        project.name.clone(),
    )
    .folder(true)
    .expanded(expanded.contains(&project.bundle))
    .children(nodes(&project.groups, &project.bundle, expanded))
}

fn reveal_project_path(project: &XcodeProject, path: &Path, expanded: &mut HashSet<PathBuf>) {
    fn reveal(nodes: &[Node], bundle: &Path, path: &Path, expanded: &mut HashSet<PathBuf>) -> bool {
        let mut found = false;
        for node in nodes {
            match node {
                Node::File { path: file, .. } if file == path => found = true,
                Node::Group { id, children, .. } if reveal(children, bundle, path, expanded) => {
                    expanded.insert(group_key(bundle, id));
                    found = true;
                }
                Node::Folder { path: folder, .. } if path.starts_with(folder) => {
                    for parent in path
                        .ancestors()
                        .skip(1)
                        .take_while(|p| p.starts_with(folder))
                    {
                        expanded.insert(parent.to_path_buf());
                    }
                    found = true;
                }
                _ => {}
            }
        }
        found
    }
    if path == project.bundle || reveal(&project.groups, &project.bundle, path, expanded) {
        expanded.insert(project.bundle.clone());
    }
}

#[cfg(test)]
mod project_tree_tests {
    use super::{group_key, project_tree, reveal_project_path};
    use crate::xcodeproj::{self, Node};
    use std::{collections::HashSet, fs, path::Path};

    #[test]
    fn uses_project_groups_and_reveals_files_outside_group_paths() {
        let bundle =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/iOS/PocketTasks.xcodeproj");
        let mut project = xcodeproj::load(&bundle).unwrap();
        let path = bundle
            .parent()
            .unwrap()
            .join("PocketTasks/ContentView.swift");
        project.groups = vec![Node::Group {
            id: "VIRTUAL".into(),
            name: "Views".into(),
            path: None,
            children: vec![Node::Group {
                id: "NESTED".into(),
                name: "Screens".into(),
                path: None,
                children: vec![Node::File {
                    name: "Tasks screen".into(),
                    path: path.clone(),
                }],
            }],
        }];
        let mut expanded = HashSet::new();
        reveal_project_path(&project, &path, &mut expanded);
        assert!(expanded.contains(&bundle));
        assert!(expanded.contains(&group_key(&bundle, "VIRTUAL")));
        assert!(expanded.contains(&group_key(&bundle, "NESTED")));
        let tree = project_tree(&project, &expanded);
        assert_eq!(tree.children[0].label.as_str(), "Views");
        let file = &tree.children[0].children[0].children[0];
        assert_eq!(file.label.as_str(), "Tasks screen");
        assert_eq!(file.id.as_str(), path.to_str().unwrap());
        assert!(!file.is_folder());
    }

    #[test]
    fn synchronized_folders_read_files_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("New.swift"), "import SwiftUI").unwrap();
        let bundle =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/macOS/DeskNotes.xcodeproj");
        let mut project = xcodeproj::load(&bundle).unwrap();
        project.groups = vec![Node::Folder {
            id: "SYNC".into(),
            name: "Sources".into(),
            path: dir.path().to_path_buf(),
        }];
        let expanded = HashSet::from([bundle, dir.path().to_path_buf()]);
        let tree = project_tree(&project, &expanded);
        assert_eq!(tree.children[0].children[0].label.as_str(), "New.swift");
        fs::write(dir.path().join("Added.swift"), "").unwrap();
        assert_eq!(
            project_tree(&project, &expanded).children[0].children.len(),
            2
        );
    }
}
