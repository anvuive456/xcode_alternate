//! The asset catalog editor: Xcode's outline of sets on the left, the wells of
//! the selected set in the middle and its attributes on the right. Every change
//! is written to `Contents.json` right away, as Xcode does.

use crate::{
    EDGE, EDITOR_BG, MUTED,
    asset_catalog::{
        self as catalog, Appearances, Asset, ColorValue, Kind, NewAsset, RenderAs, Slot,
    },
    file_icons,
};
use gpui_kit::{
    assets::IconName,
    base::Disableable,
    component::{
        Icon, IndexPath, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        select::{Select, SelectEvent, SelectState},
    },
    prelude::*,
    *,
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::SystemTime,
};

const LIST_BG: u32 = 0x24252c;
const SELECTED_ROW: u32 = 0x343b4e;
const ACCENT: u32 = 0x3d7eff;
const WELL_BG: u32 = 0x23242b;

/// The catalog changed on disk; previews that compile it should rebuild.
pub struct AssetsChanged;

#[derive(Clone)]
struct DraggedAsset {
    path: PathBuf,
    name: SharedString,
}

impl Render for DraggedAsset {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(0x343b4e))
            .text_color(rgb(0xe1e4ed))
            .text_size(px(12.))
            .child(self.name.clone())
    }
}

enum Thumbnail {
    Ready(Arc<Image>),
    Loading,
    Failed,
}

/// What a list row shows before the name.
#[derive(Clone)]
enum RowPreview {
    Image(PathBuf),
    Color(gpui_kit::Rgba),
    None,
}

pub struct AssetEditor {
    pub catalog: PathBuf,
    assets: Vec<Asset>,
    previews: HashMap<PathBuf, RowPreview>,
    collapsed: HashSet<PathBuf>,
    selected: Option<PathBuf>,
    contents: Option<Value>,
    slot: Option<usize>,
    thumbnails: HashMap<PathBuf, (Option<SystemTime>, Thumbnail)>,
    filter: Entity<InputState>,
    name_input: Entity<InputState>,
    hex_input: Entity<InputState>,
    channel_inputs: [Entity<InputState>; 4],
    appearance_select: Entity<SelectState<Vec<String>>>,
    scales_select: Entity<SelectState<Vec<String>>>,
    render_select: Entity<SelectState<Vec<String>>>,
    space_select: Entity<SelectState<Vec<String>>>,
    picker: Entity<ColorPickerState>,
    focus: FocusHandle,
    error: Option<String>,
}

impl EventEmitter<AssetsChanged> for AssetEditor {}

const SCALE_CHOICES: [&str; 2] = ["Single Scale", "Individual Scales"];
const CHANNELS: [&str; 4] = ["Red", "Green", "Blue", "Opacity"];

impl AssetEditor {
    pub fn new(catalog: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();

        let name_input = cx.new(|cx| InputState::new(window, cx));
        cx.subscribe_in(
            &name_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if commits(event) {
                    this.commit_name(window, cx);
                }
            },
        )
        .detach();

        let hex_input = cx.new(|cx| InputState::new(window, cx).placeholder("#RRGGBB"));
        cx.subscribe_in(
            &hex_input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if commits(event) {
                    let hex = input.read(cx).value().to_string();
                    this.edit_color(window, cx, |color| {
                        catalog::Rgba::from_hex(&hex, color.alpha)
                    });
                }
            },
        )
        .detach();

        let channel_inputs = CHANNELS.map(|_| cx.new(|cx| InputState::new(window, cx)));
        for (channel, input) in channel_inputs.iter().enumerate() {
            cx.subscribe_in(
                input,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    if !commits(event) {
                        return;
                    }
                    let Ok(value) = input
                        .read(cx)
                        .value()
                        .trim()
                        .trim_end_matches('%')
                        .parse::<f32>()
                    else {
                        this.sync_inspector(window, cx);
                        return;
                    };
                    this.edit_color(window, cx, |mut color| {
                        match channel {
                            0 => color.red = value / 255.,
                            1 => color.green = value / 255.,
                            2 => color.blue = value / 255.,
                            _ => color.alpha = value / 100.,
                        }
                        Some(color)
                    });
                },
            )
            .detach();
        }

        let appearance_select = cx.new(|cx| SelectState::new(Vec::new(), None, window, cx));
        cx.subscribe_in(
            &appearance_select,
            window,
            |this, _, event: &SelectEvent<Vec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(title)) = event {
                    let choice = [
                        Appearances::None,
                        Appearances::AnyDark,
                        Appearances::AnyLightDark,
                        Appearances::AnyDarkTinted,
                    ]
                    .into_iter()
                    .find(|a| a.title() == title);
                    if let Some(choice) = choice {
                        this.reshape(Some(choice), None, window, cx);
                    }
                }
            },
        )
        .detach();

        let scales_select = cx.new(|cx| {
            SelectState::new(SCALE_CHOICES.map(str::to_owned).to_vec(), None, window, cx)
        });
        cx.subscribe_in(
            &scales_select,
            window,
            |this, _, event: &SelectEvent<Vec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(title)) = event {
                    this.reshape(None, Some(title == SCALE_CHOICES[1]), window, cx);
                }
            },
        )
        .detach();

        let render_select = cx.new(|cx| {
            SelectState::new(
                RenderAs::ALL.map(|r| r.title().to_owned()).to_vec(),
                None,
                window,
                cx,
            )
        });
        cx.subscribe_in(
            &render_select,
            window,
            |this, _, event: &SelectEvent<Vec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(title)) = event
                    && let Some(value) = RenderAs::ALL.into_iter().find(|r| r.title() == title)
                {
                    this.update_contents(window, cx, |_, contents| {
                        catalog::set_render_as(contents, value);
                        Ok(())
                    });
                }
            },
        )
        .detach();

        let space_select = cx.new(|cx| {
            SelectState::new(
                catalog::COLOR_SPACES
                    .map(|(_, title)| title.to_owned())
                    .to_vec(),
                None,
                window,
                cx,
            )
        });
        cx.subscribe_in(
            &space_select,
            window,
            |this, _, event: &SelectEvent<Vec<String>>, window, cx| {
                let SelectEvent::Confirm(Some(title)) = event else {
                    return;
                };
                let Some((space, _)) = catalog::COLOR_SPACES.iter().find(|(_, t)| t == title)
                else {
                    return;
                };
                let Some(index) = this.slot else {
                    return;
                };
                let color = this.slot_color(index).unwrap_or(catalog::Rgba {
                    red: 1.,
                    green: 1.,
                    blue: 1.,
                    alpha: 1.,
                });
                this.update_contents(window, cx, |_, contents| {
                    catalog::set_color(contents, index, space, color);
                    Ok(())
                });
            },
        )
        .detach();

        let picker = cx.new(|cx| ColorPickerState::new(window, cx));
        cx.subscribe_in(
            &picker,
            window,
            |this, _, event: &ColorPickerEvent, window, cx| {
                if let ColorPickerEvent::Change(Some(hsla)) = event {
                    let rgb = hsla.to_rgb();
                    this.edit_color(window, cx, |color| {
                        Some(catalog::Rgba {
                            red: rgb.r,
                            green: rgb.g,
                            blue: rgb.b,
                            alpha: color.alpha,
                        })
                    });
                }
            },
        )
        .detach();

        let mut editor = Self {
            catalog,
            assets: Vec::new(),
            previews: HashMap::new(),
            collapsed: HashSet::new(),
            selected: None,
            contents: None,
            slot: None,
            thumbnails: HashMap::new(),
            filter,
            name_input,
            hex_input,
            channel_inputs,
            appearance_select,
            scales_select,
            render_select,
            space_select,
            picker,
            focus: cx.focus_handle(),
            error: None,
        };
        editor.reload(window, cx);
        let first = editor.first_set().map(|asset| asset.path.clone());
        editor.select(first, window, cx);
        editor
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn first_set(&self) -> Option<&Asset> {
        let mut all = Vec::new();
        for asset in &self.assets {
            asset.walk(&mut all);
        }
        all.into_iter().find(|asset| asset.kind != Kind::Folder)
    }

    /// Reads the catalog again, keeping the selection when it still exists.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match catalog::load(&self.catalog) {
            Ok(assets) => {
                self.assets = assets;
                self.error = None;
            }
            Err(error) => {
                self.assets.clear();
                self.error = Some(error.to_string());
            }
        }
        let mut all = Vec::new();
        for asset in &self.assets {
            asset.walk(&mut all);
        }
        self.previews = all
            .iter()
            .map(|asset| (asset.path.clone(), row_preview(asset)))
            .collect();
        if self.selected.as_ref().is_some_and(|path| !path.exists()) {
            self.selected = None;
        }
        self.contents = self
            .selected
            .as_ref()
            .filter(|path| self.kind_of(path).is_some_and(|kind| kind != Kind::Folder))
            .and_then(|path| catalog::read_contents(path).ok());
        let wells = self.slots().len();
        if self.slot.is_some_and(|slot| slot >= wells) {
            self.slot = None;
        }
        self.sync_inspector(window, cx);
        cx.notify();
    }

    fn kind_of(&self, path: &Path) -> Option<Kind> {
        fn find(assets: &[Asset], path: &Path) -> Option<Kind> {
            assets.iter().find_map(|asset| {
                if asset.path == path {
                    Some(asset.kind)
                } else {
                    find(&asset.children, path)
                }
            })
        }
        find(&self.assets, path)
    }

    fn selected_kind(&self) -> Option<Kind> {
        self.selected.as_deref().and_then(|path| self.kind_of(path))
    }

    fn slots(&self) -> Vec<Slot> {
        match (&self.contents, self.selected_kind()) {
            (Some(contents), Some(kind)) => catalog::slots(contents, kind),
            _ => Vec::new(),
        }
    }

    fn select(&mut self, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected != path {
            self.slot = None;
        }
        self.selected = path;
        self.contents = None;
        self.reload(window, cx);
        if self.slot.is_none() && !self.slots().is_empty() {
            self.slot = Some(0);
            self.sync_inspector(window, cx);
        }
        self.focus.focus(window, cx);
    }

    fn select_slot(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.slot = Some(index);
        self.sync_inspector(window, cx);
        cx.notify();
    }

    /// Puts the selection's values into the inspector controls.
    fn sync_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .selected
            .as_ref()
            .map(|path| display_name(path))
            .unwrap_or_default();
        self.name_input
            .update(cx, |input, cx| input.set_value(name, window, cx));
        let kind = self.selected_kind();
        let Some(contents) = self.contents.clone() else {
            return;
        };
        let Some(kind) = kind else {
            return;
        };
        let appearance = catalog::appearances(&contents, kind);
        let choices: Vec<String> = if kind == Kind::AppIcon {
            vec![
                Appearances::None.title().into(),
                Appearances::AnyDarkTinted.title().into(),
            ]
        } else {
            Appearances::SETS
                .iter()
                .map(|a| a.title().to_owned())
                .collect()
        };
        self.appearance_select.update(cx, |select, cx| {
            select.set_items(choices, window, cx);
            select.set_selected_value(&appearance.title().to_owned(), window, cx);
        });
        let individual = catalog::individual_scales(&contents);
        self.scales_select.update(cx, |select, cx| {
            select.set_selected_index(Some(IndexPath::new(individual as usize)), window, cx)
        });
        let render = catalog::render_as(&contents);
        self.render_select.update(cx, |select, cx| {
            select.set_selected_value(&render.title().to_owned(), window, cx)
        });
        if kind == Kind::Color
            && let Some(index) = self.slot
        {
            let value = catalog::color_at(&contents, index);
            let (space, color) = match value {
                Some(ColorValue::Components { space, color }) => (space, Some(color)),
                Some(ColorValue::System(name)) => {
                    ("srgb".into(), Some(catalog::system_color(&name, false)))
                }
                None => ("srgb".into(), None),
            };
            let space_index = catalog::COLOR_SPACES
                .iter()
                .position(|(id, _)| *id == space);
            self.space_select.update(cx, |select, cx| {
                select.set_selected_index(space_index.map(IndexPath::new), window, cx)
            });
            let texts = match color {
                Some(color) => [
                    color.hex(),
                    format!("{}", (color.red * 255.).round()),
                    format!("{}", (color.green * 255.).round()),
                    format!("{}", (color.blue * 255.).round()),
                    format!("{}%", (color.alpha * 100.).round()),
                ],
                None => Default::default(),
            };
            self.hex_input.update(cx, |input, cx| {
                input.set_value(texts[0].clone(), window, cx)
            });
            for (input, text) in self.channel_inputs.iter().zip(texts.into_iter().skip(1)) {
                input.update(cx, |input, cx| input.set_value(text, window, cx));
            }
            if let Some(color) = color {
                let rgba = gpui_kit::Rgba {
                    r: color.red,
                    g: color.green,
                    b: color.blue,
                    a: 1.,
                };
                self.picker
                    .update(cx, |picker, cx| picker.set_value(rgba, window, cx));
            }
        }
    }

    /// Edits `Contents.json` of the selected set and writes it back.
    fn update_contents(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&Path, &mut Value) -> anyhow::Result<()>,
    ) {
        let (Some(path), Some(mut contents)) = (self.selected.clone(), self.contents.clone())
        else {
            return;
        };
        let result =
            change(&path, &mut contents).and_then(|()| catalog::write_contents(&path, &contents));
        if let Err(error) = result {
            self.error = Some(error.to_string());
        }
        self.reload(window, cx);
        cx.emit(AssetsChanged);
    }

    fn reshape(
        &mut self,
        appearances: Option<Appearances>,
        individual: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(kind), Some(contents)) = (self.selected_kind(), &self.contents) else {
            return;
        };
        let appearances = appearances.unwrap_or_else(|| catalog::appearances(contents, kind));
        let individual = individual.unwrap_or_else(|| catalog::individual_scales(contents));
        let losing = {
            let mut preview = contents.clone();
            let dir = std::env::temp_dir().join("alternate-xcode-reshape-dry-run");
            let _ = catalog::reshape(&dir, &mut preview, kind, appearances, individual);
            let kept = catalog::slots(&preview, kind)
                .into_iter()
                .filter_map(|slot| slot.filename)
                .collect::<HashSet<_>>();
            catalog::slots(contents, kind)
                .into_iter()
                .filter_map(|slot| slot.filename)
                .filter(|file| !kept.contains(file))
                .count()
        };
        let apply = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.update_contents(window, cx, |path, contents| {
                catalog::reshape(path, contents, kind, appearances, individual)
            });
            this.slot = (!this.slots().is_empty()).then_some(0);
            this.sync_inspector(window, cx);
        };
        if losing == 0 {
            apply(self, window, cx);
            return;
        }
        let editor = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (editor, restore) = (editor.clone(), editor.clone());
            dialog
                .title("Remove images?")
                .description(if losing == 1 {
                    "1 image is in a well that this change removes.".to_string()
                } else {
                    format!("{losing} images are in wells that this change removes.")
                })
                .confirm()
                .ok_text("Remove")
                .on_ok(move |_, window, cx| {
                    let _ = editor.update(cx, |this, cx| apply(this, window, cx));
                    true
                })
                .on_cancel(move |_, window, cx| {
                    let _ = restore.update(cx, |this, cx| this.sync_inspector(window, cx));
                    true
                })
        });
    }

    fn slot_color(&self, index: usize) -> Option<catalog::Rgba> {
        match catalog::color_at(self.contents.as_ref()?, index)? {
            ColorValue::Components { color, .. } => Some(color),
            ColorValue::System(name) => Some(catalog::system_color(&name, false)),
        }
    }

    /// Changes the selected color well; a system color becomes an sRGB color.
    fn edit_color(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(catalog::Rgba) -> Option<catalog::Rgba>,
    ) {
        let Some(index) = self
            .slot
            .filter(|_| self.selected_kind() == Some(Kind::Color))
        else {
            return;
        };
        let space = match self
            .contents
            .as_ref()
            .and_then(|c| catalog::color_at(c, index))
        {
            Some(ColorValue::Components { space, .. }) => space,
            _ => "srgb".into(),
        };
        let current = self.slot_color(index).unwrap_or(catalog::Rgba {
            red: 1.,
            green: 1.,
            blue: 1.,
            alpha: 1.,
        });
        let Some(color) = change(current) else {
            self.sync_inspector(window, cx);
            return;
        };
        if color == current
            && self
                .contents
                .as_ref()
                .and_then(|c| catalog::color_at(c, index))
                .is_some()
        {
            self.sync_inspector(window, cx);
            return;
        }
        self.update_contents(window, cx, |_, contents| {
            catalog::set_color(contents, index, &space, color);
            Ok(())
        });
    }

    fn commit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.selected.clone() else {
            return;
        };
        let name = self.name_input.read(cx).value().trim().to_owned();
        if name == display_name(&path) {
            return;
        }
        match catalog::rename(&path, &name) {
            Ok(renamed) => {
                if self.collapsed.remove(&path) {
                    self.collapsed.insert(renamed.clone());
                }
                self.selected = Some(renamed);
                self.error = None;
                cx.emit(AssetsChanged);
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        self.reload(window, cx);
    }

    /// The folder new assets go into: the selected folder or the selection's folder.
    fn insertion_folder(&self) -> PathBuf {
        match &self.selected {
            Some(path) if self.kind_of(path) == Some(Kind::Folder) => path.clone(),
            Some(path) => path
                .parent()
                .filter(|parent| parent.starts_with(&self.catalog))
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.catalog.clone()),
            None => self.catalog.clone(),
        }
    }

    fn add(&mut self, new: NewAsset, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.insertion_folder();
        match catalog::create(&folder, new) {
            Ok(path) => {
                self.collapsed.remove(&folder);
                self.select(Some(path), window, cx);
                cx.emit(AssetsChanged);
                // Xcode puts the new asset's name into edit mode.
                self.name_input
                    .update(cx, |input, cx| input.focus(window, cx));
            }
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    fn import(
        &mut self,
        folder: PathBuf,
        files: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match catalog::import_images(&folder, files) {
            Ok(created) => {
                self.collapsed.remove(&folder);
                self.select(created.into_iter().next(), window, cx);
                cx.emit(AssetsChanged);
            }
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    fn move_asset(
        &mut self,
        asset: &Path,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if asset.parent() == Some(folder.as_path()) {
            return;
        }
        match catalog::move_into(asset, &folder) {
            Ok(moved) => {
                self.collapsed.remove(&folder);
                self.select(Some(moved), window, cx);
                cx.emit(AssetsChanged);
            }
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    fn remove_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.selected.clone() else {
            return;
        };
        let name = display_name(&path);
        let editor = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (editor, path) = (editor.clone(), path.clone());
            dialog
                .title(format!("Remove “{name}”?"))
                .description("The asset moves to the Trash.")
                .confirm()
                .ok_text("Move to Trash")
                .on_ok(move |_, window, cx| {
                    let _ = editor.update(cx, |this, cx| {
                        if let Err(error) = catalog::remove(&path) {
                            this.error = Some(error.to_string());
                        }
                        this.selected = path
                            .parent()
                            .filter(|parent| *parent != this.catalog)
                            .map(Path::to_path_buf);
                        this.reload(window, cx);
                        cx.emit(AssetsChanged);
                    });
                    true
                })
        });
    }

    fn assign(&mut self, index: usize, file: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.selected_kind() else {
            return;
        };
        self.slot = Some(index);
        self.update_contents(window, cx, |path, contents| {
            catalog::assign_image(path, contents, kind, index, &file)
        });
    }

    fn choose_image(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = selection.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| this.assign(index, path, window, cx));
            }
        })
        .detach();
    }

    fn clear(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.selected_kind() else {
            return;
        };
        self.update_contents(window, cx, |path, contents| {
            catalog::clear_image(path, contents, kind, index);
            Ok(())
        });
    }

    /// A decoded image for a well or row, loaded once per file version. PDF and
    /// HEIC files are rendered to PNG with `sips` in the background.
    fn thumbnail(&mut self, path: &Path, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        let modified = fs::metadata(path).and_then(|m| m.modified()).ok();
        if let Some((version, thumbnail)) = self.thumbnails.get(path)
            && *version == modified
        {
            return match thumbnail {
                Thumbnail::Ready(image) => Some(image.clone()),
                _ => None,
            };
        }
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_lowercase)
            .unwrap_or_default();
        let format = match extension.as_str() {
            "png" => Some(ImageFormat::Png),
            "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
            "gif" => Some(ImageFormat::Gif),
            "svg" => Some(ImageFormat::Svg),
            "webp" => Some(ImageFormat::Webp),
            "tif" | "tiff" => Some(ImageFormat::Tiff),
            "bmp" => Some(ImageFormat::Bmp),
            _ => None,
        };
        if let Some(format) = format {
            let thumbnail = match fs::read(path) {
                Ok(bytes) => Thumbnail::Ready(Arc::new(Image::from_bytes(format, bytes))),
                Err(_) => Thumbnail::Failed,
            };
            let image = match &thumbnail {
                Thumbnail::Ready(image) => Some(image.clone()),
                _ => None,
            };
            self.thumbnails
                .insert(path.to_path_buf(), (modified, thumbnail));
            return image;
        }
        self.thumbnails
            .insert(path.to_path_buf(), (modified, Thumbnail::Loading));
        let source = path.to_path_buf();
        let rendered = cx.background_spawn(async move { render_with_sips(&source) });
        let key = path.to_path_buf();
        cx.spawn(async move |this, cx| {
            let bytes = rendered.await;
            let _ = this.update(cx, |this, cx| {
                let thumbnail = match bytes {
                    Some(bytes) => {
                        Thumbnail::Ready(Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
                    }
                    None => Thumbnail::Failed,
                };
                this.thumbnails.insert(key, (modified, thumbnail));
                cx.notify();
            });
        })
        .detach();
        None
    }

    // -----------------------------------------------------------------------
    // Rendering

    fn visible_rows(&self, cx: &App) -> Vec<(usize, Asset)> {
        let query = self.filter.read(cx).value().trim().to_lowercase();
        fn matches(asset: &Asset, query: &str) -> bool {
            asset.name.to_lowercase().contains(query)
                || asset.children.iter().any(|child| matches(child, query))
        }
        fn walk(
            assets: &[Asset],
            depth: usize,
            query: &str,
            collapsed: &HashSet<PathBuf>,
            rows: &mut Vec<(usize, Asset)>,
        ) {
            for asset in assets {
                if !query.is_empty() && !matches(asset, query) {
                    continue;
                }
                rows.push((depth, asset.clone()));
                if asset.kind == Kind::Folder
                    && (!query.is_empty() || !collapsed.contains(&asset.path))
                {
                    walk(&asset.children, depth + 1, query, collapsed, rows);
                }
            }
        }
        let mut rows = Vec::new();
        walk(&self.assets, 0, &query, &self.collapsed, &mut rows);
        rows
    }

    fn outline(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.visible_rows(cx);
        let mut thumbnails = HashMap::new();
        for (_, asset) in &rows {
            if let Some(RowPreview::Image(file)) = self.previews.get(&asset.path).cloned()
                && let Some(image) = self.thumbnail(&file, cx)
            {
                thumbnails.insert(asset.path.clone(), image);
            }
        }
        let filtering = !self.filter.read(cx).value().trim().is_empty();
        let mut list = div()
            .id("asset-outline")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .py_1()
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(rgb(0x2b3142)))
            .drag_over::<DraggedAsset>(|style, _, _, _| style.bg(rgb(0x2b3142)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                let folder = this.catalog.clone();
                this.import(folder, paths.paths(), window, cx);
            }))
            .on_drop(cx.listener(|this, dragged: &DraggedAsset, window, cx| {
                let folder = this.catalog.clone();
                this.move_asset(&dragged.path, folder, window, cx);
            }));
        if rows.is_empty() {
            list = list.child(div().p_4().text_size(px(12.)).text_color(rgb(MUTED)).child(
                if filtering {
                    "No matching assets"
                } else {
                    "No assets. Use + or drop images here."
                },
            ));
        }
        for (index, (depth, asset)) in rows.into_iter().enumerate() {
            let selected = self.selected.as_ref() == Some(&asset.path);
            let folder = asset.kind == Kind::Folder;
            let expanded = folder && (filtering || !self.collapsed.contains(&asset.path));
            let leading: AnyElement =
                match (thumbnails.get(&asset.path), self.previews.get(&asset.path)) {
                    (Some(image), _) => img(image.clone())
                        .size(px(16.))
                        .object_fit(ObjectFit::Contain)
                        .into_any_element(),
                    (None, Some(RowPreview::Color(color))) => div()
                        .size(px(14.))
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(0x5a5f6d))
                        .bg(*color)
                        .into_any_element(),
                    _ => Icon::new(kind_icon(asset.kind, expanded))
                        .size(px(14.))
                        .text_color(rgb(kind_color(asset.kind)))
                        .into_any_element(),
                };
            let toggle_path = asset.path.clone();
            let select_path = asset.path.clone();
            let drop_folder = asset.path.clone();
            let import_folder = asset.path.clone();
            let dragged = DraggedAsset {
                path: asset.path.clone(),
                name: asset.name.clone().into(),
            };
            let mut row = div()
                .id(("asset-row", index))
                .h(px(24.))
                .mx_1()
                .px_1()
                .pl(px(4. + depth as f32 * 14.))
                .flex()
                .items_center()
                .gap_1()
                .rounded_sm()
                .text_size(px(12.))
                .when(selected, |row| row.bg(rgb(SELECTED_ROW)))
                .hover(|row| row.bg(rgb(0x2e3039)))
                .child(div().w(px(12.)).flex_none().when(folder, |slot| {
                    slot.child(
                        div()
                            .id(("asset-disclosure", index))
                            .child(
                                Icon::new(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(12.))
                                .text_color(rgb(MUTED)),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if !this.collapsed.remove(&toggle_path) {
                                    this.collapsed.insert(toggle_path.clone());
                                }
                                cx.notify();
                            })),
                    )
                }))
                .child(
                    div()
                        .w(px(16.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .child(leading),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .child(asset.name.clone()),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select(Some(select_path.clone()), window, cx)
                }))
                .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()));
            if folder {
                row = row
                    .drag_over::<DraggedAsset>(|style, _, _, _| style.bg(rgb(0x2f4a7a)))
                    .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(rgb(0x2f4a7a)))
                    .on_drop(
                        cx.listener(move |this, dragged: &DraggedAsset, window, cx| {
                            cx.stop_propagation();
                            this.move_asset(&dragged.path, drop_folder.clone(), window, cx);
                        }),
                    )
                    .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                        cx.stop_propagation();
                        this.import(import_folder.clone(), paths.paths(), window, cx);
                    }));
            }
            list = list.child(row);
        }

        let editor = cx.weak_entity();
        div()
            .w(px(230.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(LIST_BG))
            .border_r_1()
            .border_color(rgb(EDGE))
            .child(list)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .p_1()
                    .border_t_1()
                    .border_color(rgb(EDGE))
                    .child(
                        Button::new("add-asset")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip("Add Asset")
                            .accessibility_label("Add Asset")
                            .dropdown_menu(move |menu, _, _| {
                                let item = |label: &str, new: NewAsset| {
                                    let editor = editor.clone();
                                    PopupMenuItem::new(label.to_owned()).on_click(
                                        move |_, window, cx| {
                                            let _ = editor
                                                .update(cx, |this, cx| this.add(new, window, cx));
                                        },
                                    )
                                };
                                let import = editor.clone();
                                menu.item(item("Image Set", NewAsset::Image))
                                    .item(item("Color Set", NewAsset::Color))
                                    .separator()
                                    .item(item("iOS App Icon", NewAsset::IosAppIcon))
                                    .item(item("macOS App Icon", NewAsset::MacAppIcon))
                                    .separator()
                                    .item(item("Folder", NewAsset::Folder))
                                    .separator()
                                    .item(PopupMenuItem::new("Import Images…").on_click(
                                        move |_, window, cx| {
                                            let _ = import.update(cx, |this, cx| {
                                                this.import_dialog(window, cx)
                                            });
                                        },
                                    ))
                            }),
                    )
                    .child(
                        Button::new("remove-asset")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Minus)
                            .tooltip("Remove Selected Asset")
                            .accessibility_label("Remove Selected Asset")
                            .disabled(self.selected.is_none())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.remove_selected(window, cx)),
                            ),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.filter)
                                .xsmall()
                                .cleanable(true)
                                .aria_label("Filter assets"),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn import_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import".into()),
        });
        let folder = self.insertion_folder();
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = selection.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.import(folder, &paths, window, cx)
                });
            }
        })
        .detach();
    }

    fn detail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let empty = |text: &str| {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(MUTED))
                .child(text.to_owned())
                .into_any_element()
        };
        let (Some(path), Some(kind)) = (self.selected.clone(), self.selected_kind()) else {
            return empty("Select an asset, or drop images into the list");
        };
        if kind == Kind::Folder {
            let count = {
                fn count(assets: &[Asset], path: &Path) -> Option<usize> {
                    assets.iter().find_map(|a| {
                        if a.path == path {
                            Some(a.children.len())
                        } else {
                            count(&a.children, path)
                        }
                    })
                }
                count(&self.assets, &path).unwrap_or(0)
            };
            return empty(&format!(
                "{} · {count} item{}",
                display_name(&path),
                if count == 1 { "" } else { "s" }
            ));
        }
        if !matches!(kind, Kind::Image | Kind::Color | Kind::AppIcon) {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(rgb(MUTED))
                .child(format!(
                    "{} assets are shown but not edited here yet.",
                    kind.title()
                ))
                .child(
                    Button::new("reveal-unsupported")
                        .small()
                        .label("Show in Finder")
                        .on_click(move |_, _, _| reveal(&path)),
                )
                .into_any_element();
        }
        let slots = self.slots();
        let files = slots
            .iter()
            .filter_map(|slot| slot.filename.as_ref().map(|f| (slot.index, path.join(f))))
            .collect::<Vec<_>>();
        let mut images = HashMap::new();
        for (index, file) in files {
            if let Some(image) = self.thumbnail(&file, cx) {
                images.insert(index, image);
            }
        }
        // Wells grouped by device, as Xcode lays them out.
        let has_appearances = slots
            .iter()
            .any(|slot| slot.appearance.is_some() || slot.high_contrast);
        let mut groups: Vec<(String, Vec<Slot>)> = Vec::new();
        for slot in slots {
            let title = slot.group(kind, has_appearances);
            match groups.iter_mut().find(|(t, _)| *t == title) {
                Some((_, list)) => list.push(slot),
                None => groups.push((title, vec![slot])),
            }
        }
        let code = catalog::code_name(&self.catalog, &path);
        let usage = match kind {
            Kind::Image => format!("Image(\"{code}\")"),
            Kind::Color => format!("Color(\"{code}\")"),
            _ => format!("App icon set “{code}” · ASSETCATALOG_COMPILER_APPICON_NAME"),
        };
        let mut body = div()
            .id("asset-wells")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_5()
            .flex()
            .flex_col()
            .gap_5();
        if groups.is_empty() {
            body = body.child(div().text_color(rgb(MUTED)).child("This set has no wells."));
        }
        for (title, slots) in groups {
            let mut row = div().flex().flex_wrap().gap_4();
            for slot in slots {
                row =
                    row.child(self.well(kind, &path, &slot, images.get(&slot.index).cloned(), cx));
            }
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_size(px(12.)).text_color(rgb(MUTED)).child(title))
                    .child(row),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px_5()
                    .pt_4()
                    .pb_2()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(display_name(&path)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .child(kind.title()),
                    ),
            )
            .child(body)
            .child(
                div()
                    .flex_none()
                    .px_5()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(EDGE))
                    .font_family("Menlo")
                    .text_size(px(11.))
                    .text_color(rgb(MUTED))
                    .child(usage),
            )
            .into_any_element()
    }

    fn well(
        &self,
        kind: Kind,
        set: &Path,
        slot: &Slot,
        image: Option<Arc<Image>>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let index = slot.index;
        let selected = self.slot == Some(index);
        let size = match (kind, slot.size.as_deref()) {
            (Kind::Color, _) => 76.,
            (Kind::AppIcon, Some("1024x1024")) => 132.,
            _ => 92.,
        };
        let border = if selected { ACCENT } else { 0x464a55 };
        let mut well = div()
            .id(("asset-well", index))
            .size(px(size))
            .flex_none()
            .rounded_md()
            .border_2()
            .border_color(rgb(border))
            .bg(rgb(WELL_BG))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.select_slot(index, window, cx);
                if event.click_count() >= 2 && this.selected_kind() != Some(Kind::Color) {
                    this.choose_image(index, window, cx);
                }
            }));
        if kind == Kind::Color {
            let value = self
                .contents
                .as_ref()
                .and_then(|contents| catalog::color_at(contents, index));
            let dark = slot.appearance.as_deref() == Some("dark");
            let color = match &value {
                Some(ColorValue::Components { color, .. }) => Some(*color),
                Some(ColorValue::System(name)) => Some(catalog::system_color(name, dark)),
                None => None,
            };
            well = match color {
                Some(color) => well.child(div().size_full().bg(checker()).child(
                    div().size_full().bg(gpui_kit::Rgba {
                        r: color.red,
                        g: color.green,
                        b: color.blue,
                        a: color.alpha,
                    }),
                )),
                None => well.child(div().text_xs().text_color(rgb(MUTED)).child("No color")),
            };
        } else {
            let set = set.to_path_buf();
            well = well
                .drag_over::<ExternalPaths>(|style, _, _, _| {
                    style.border_color(rgb(ACCENT)).bg(rgb(0x2b3142))
                })
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                    cx.stop_propagation();
                    if let Some(file) = paths.paths().first() {
                        this.assign(index, file.clone(), window, cx);
                    }
                }))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(
                        "Drop an image, or double-click to choose one",
                    )
                    .build(window, cx)
                });
            well = match (&slot.filename, image) {
                (Some(_), Some(image)) => well
                    .p_1()
                    .child(img(image).size_full().object_fit(ObjectFit::Contain)),
                (Some(file), None) => {
                    let missing = !set.join(file).exists();
                    well.p_1().child(
                        div()
                            .text_xs()
                            .text_center()
                            .text_color(rgb(if missing { 0xff8a80 } else { MUTED }))
                            .child(if missing {
                                format!("Missing\n{file}")
                            } else {
                                file.clone()
                            }),
                    )
                }
                (None, _) => well.child(
                    Icon::new(IconName::Plus)
                        .size(px(16.))
                        .text_color(rgb(0x5a5f6d)),
                ),
            };
        }
        let mut caption = div()
            .w(px(size.max(92.)))
            .text_center()
            .text_size(px(11.))
            .text_color(rgb(if selected { 0xe1e4ed } else { MUTED }))
            .child(slot.caption(kind));
        if kind == Kind::AppIcon
            && slot.platform.is_some()
            && let Some(size) = &slot.size
        {
            let points = size.split('x').next().unwrap_or(size);
            caption = caption.child(div().text_color(rgb(0x7d8391)).child(format!("{points}pt")));
        }
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .child(well)
            .child(caption)
    }

    fn inspector(&self, cx: &Context<Self>) -> impl IntoElement {
        let heading = |title: &str| {
            div()
                .px_3()
                .pt_4()
                .pb_1()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MUTED))
                .child(title.to_uppercase())
        };
        let field = |label: &str, control: AnyElement| {
            div()
                .px_3()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(84.))
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(rgb(0xc4c9d4))
                        .child(label.to_owned()),
                )
                .child(div().flex_1().min_w_0().child(control))
        };
        let mut panel = div()
            .id("asset-inspector")
            .w(px(272.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .bg(rgb(LIST_BG))
            .border_l_1()
            .border_color(rgb(EDGE))
            .pb_4();
        let (Some(path), Some(kind)) = (self.selected.clone(), self.selected_kind()) else {
            return panel.child(
                div()
                    .p_4()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child("No selection"),
            );
        };
        panel = panel.child(heading(kind.title())).child(field(
            "Name",
            Input::new(&self.name_input)
                .small()
                .aria_label("Asset name")
                .into_any_element(),
        ));
        if kind == Kind::Folder {
            let namespace = catalog::provides_namespace(&path);
            let folder = path.clone();
            return panel.child(
                div().px_3().py_2().child(
                    Checkbox::new("provides-namespace")
                        .label("Provides Namespace")
                        .checked(namespace)
                        .on_click(cx.listener(move |this, on: &bool, window, cx| {
                            if let Err(error) = catalog::set_provides_namespace(&folder, *on) {
                                this.error = Some(error.to_string());
                            }
                            this.reload(window, cx);
                            cx.emit(AssetsChanged);
                        })),
                ),
            );
        }
        let Some(contents) = self.contents.clone() else {
            return panel;
        };
        let ios_icon = kind == Kind::AppIcon
            && catalog::slots(&contents, kind)
                .iter()
                .all(|slot| slot.platform.as_deref() == Some("ios"));
        if matches!(kind, Kind::Image | Kind::Color) || ios_icon {
            panel = panel.child(heading("Attributes")).child(field(
                "Appearances",
                Select::new(&self.appearance_select)
                    .id("asset-appearances")
                    .accessibility_label("Appearances")
                    .small()
                    .into_any_element(),
            ));
        }
        if kind == Kind::Image {
            panel = panel
                .child(field(
                    "Scales",
                    Select::new(&self.scales_select)
                        .id("asset-scales")
                        .accessibility_label("Scales")
                        .small()
                        .into_any_element(),
                ))
                .child(field(
                    "Render As",
                    Select::new(&self.render_select)
                        .id("asset-render-as")
                        .accessibility_label("Render As")
                        .small()
                        .into_any_element(),
                ))
                .child(
                    div().px_3().py_2().child(
                        Checkbox::new("preserve-vector")
                            .label("Preserve Vector Data")
                            .checked(catalog::preserves_vector(&contents))
                            .on_click(cx.listener(|this, on: &bool, window, cx| {
                                let on = *on;
                                this.update_contents(window, cx, |_, contents| {
                                    catalog::set_preserves_vector(contents, on);
                                    Ok(())
                                });
                            })),
                    ),
                );
        }
        let Some(slot) = self.slot.and_then(|index| {
            catalog::slots(&contents, kind)
                .into_iter()
                .find(|s| s.index == index)
        }) else {
            return panel;
        };
        panel = panel.child(heading(&slot.label(kind)));
        if kind == Kind::Color {
            if let Some(ColorValue::System(name)) = catalog::color_at(&contents, slot.index) {
                panel = panel.child(
                    div()
                        .px_3()
                        .py_1()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(format!(
                            "System color {name}. Editing makes it a custom color."
                        )),
                );
            }
            panel = panel
                .child(field(
                    "Content",
                    Select::new(&self.space_select)
                        .id("color-space")
                        .accessibility_label("Color space")
                        .placeholder("sRGB")
                        .small()
                        .into_any_element(),
                ))
                .child(field(
                    "Color",
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            ColorPicker::new(&self.picker)
                                .small()
                                .accessibility_label("Pick color"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .child(Input::new(&self.hex_input).small().aria_label("Hex color")),
                        )
                        .into_any_element(),
                ));
            for (label, input) in CHANNELS.iter().zip(&self.channel_inputs) {
                panel = panel.child(field(
                    label,
                    Input::new(input)
                        .small()
                        .aria_label(*label)
                        .into_any_element(),
                ));
            }
            return panel;
        }
        let index = slot.index;
        panel = panel.child(
            div()
                .px_3()
                .py_1()
                .text_size(px(12.))
                .text_color(rgb(if slot.filename.is_some() {
                    0xe1e4ed
                } else {
                    MUTED
                }))
                .truncate()
                .child(slot.filename.clone().unwrap_or_else(|| "No image".into())),
        );
        if let Some(size) = &slot.size {
            panel = panel.child(
                div()
                    .px_3()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child(format!(
                        "Size {size} pt{}",
                        slot.scale
                            .as_deref()
                            .map(|s| format!(" @{s}"))
                            .unwrap_or_default()
                    )),
            );
        }
        let file = slot.filename.as_ref().map(|f| path.join(f));
        panel.child(
            div()
                .px_3()
                .pt_2()
                .flex()
                .flex_wrap()
                .gap_1()
                .child(
                    Button::new("choose-image")
                        .small()
                        .label("Choose…")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose_image(index, window, cx)
                        })),
                )
                .child(
                    Button::new("clear-image")
                        .small()
                        .ghost()
                        .label("Clear")
                        .disabled(slot.filename.is_none())
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.clear(index, window, cx)),
                        ),
                )
                .when_some(file, |row, file| {
                    row.child(
                        Button::new("reveal-image")
                            .small()
                            .ghost()
                            .label("Show in Finder")
                            .on_click(move |_, _, _| reveal(&file)),
                    )
                }),
        )
    }
}

impl Focusable for AssetEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AssetEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let outline = self.outline(cx);
        let detail = self.detail(cx);
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(EDITOR_BG))
            .when_some(self.error.clone(), |view, error| {
                view.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .px_3()
                        .py_1()
                        .bg(rgb(0x512e34))
                        .text_size(px(12.))
                        .child(div().flex_1().child(error))
                        .child(
                            Button::new("dismiss-asset-error")
                                .ghost()
                                .xsmall()
                                .icon(IconName::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.error = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(outline)
                    .child(div().flex_1().min_w_0().h_full().child(detail))
                    .child(self.inspector(cx)),
            )
    }
}

fn commits(event: &InputEvent) -> bool {
    matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
}

fn display_name(path: &Path) -> String {
    match path.extension() {
        Some(_) => path.file_stem(),
        None => path.file_name(),
    }
    .unwrap_or_default()
    .to_string_lossy()
    .into_owned()
}

fn row_preview(asset: &Asset) -> RowPreview {
    let Ok(contents) = catalog::read_contents(&asset.path) else {
        return RowPreview::None;
    };
    match asset.kind {
        Kind::Image | Kind::AppIcon => catalog::slots(&contents, asset.kind)
            .into_iter()
            // Prefer the largest Any-appearance image for a sharp thumbnail.
            .filter(|slot| slot.appearance.is_none())
            .filter_map(|slot| slot.filename.map(|file| asset.path.join(file)))
            .next_back()
            .map(RowPreview::Image)
            .unwrap_or(RowPreview::None),
        Kind::Color => match catalog::color_at(&contents, 0) {
            Some(ColorValue::Components { color, .. }) => RowPreview::Color(gpui_kit::Rgba {
                r: color.red,
                g: color.green,
                b: color.blue,
                a: color.alpha,
            }),
            Some(ColorValue::System(name)) => {
                let color = catalog::system_color(&name, false);
                RowPreview::Color(gpui_kit::Rgba {
                    r: color.red,
                    g: color.green,
                    b: color.blue,
                    a: 1.,
                })
            }
            None => RowPreview::None,
        },
        _ => RowPreview::None,
    }
}

fn kind_icon(kind: Kind, expanded: bool) -> IconName {
    match kind {
        Kind::Folder if expanded => IconName::FolderOpen,
        Kind::Folder => IconName::Folder,
        Kind::Image => IconName::Image,
        Kind::Color => IconName::Palette,
        Kind::AppIcon => IconName::AppWindow,
        Kind::Symbol => IconName::Shapes,
        Kind::Data => IconName::File,
        Kind::Other => IconName::Package,
    }
}

fn kind_color(kind: Kind) -> u32 {
    match kind {
        Kind::Folder => 0x7f9fd8,
        Kind::AppIcon => file_icons::PROJECT,
        _ => MUTED,
    }
}

/// A light gray behind translucent colors so their opacity shows.
fn checker() -> Hsla {
    rgb(0x9aa0ab).into()
}

fn reveal(path: &Path) {
    let _ = Command::new("open").arg("-R").arg(path).spawn();
}

fn render_with_sips(source: &Path) -> Option<Vec<u8>> {
    let out = tempfile::Builder::new().suffix(".png").tempfile().ok()?;
    let status = Command::new("sips")
        .args(["-s", "format", "png", "-Z", "512"])
        .arg(source)
        .arg("--out")
        .arg(out.path())
        .output()
        .ok()?;
    if !status.status.success() {
        return None;
    }
    fs::read(out.path()).ok().filter(|bytes| !bytes.is_empty())
}
