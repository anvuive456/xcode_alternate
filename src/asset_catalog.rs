//! Asset catalogs (`.xcassets`): the folder tree of image, color and app icon
//! sets and their `Contents.json` files, read and written the way Xcode does.

use anyhow::{Context as _, Result, bail};
use serde_json::{Map, Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub const CONTENTS: &str = "Contents.json";

/// Files actool accepts in image sets. App icons take PNG and JPEG only.
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "pdf", "svg", "heic", "heif"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Image,
    Color,
    AppIcon,
    Symbol,
    Data,
    Other,
}

impl Kind {
    fn of(path: &Path) -> Kind {
        match path.extension().and_then(|ext| ext.to_str()) {
            None | Some("spriteatlas") => Kind::Folder,
            Some("imageset") => Kind::Image,
            Some("colorset") => Kind::Color,
            Some("appiconset") => Kind::AppIcon,
            Some("symbolset") => Kind::Symbol,
            Some("dataset") => Kind::Data,
            Some(_) => Kind::Other,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Kind::Folder | Kind::Other => "",
            Kind::Image => "imageset",
            Kind::Color => "colorset",
            Kind::AppIcon => "appiconset",
            Kind::Symbol => "symbolset",
            Kind::Data => "dataset",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Kind::Folder => "Folder",
            Kind::Image => "Image Set",
            Kind::Color => "Color Set",
            Kind::AppIcon => "App Icon",
            Kind::Symbol => "Symbol Image Set",
            Kind::Data => "Data Set",
            Kind::Other => "Asset",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Asset {
    pub path: PathBuf,
    /// The name without the set extension, which is the name code uses.
    pub name: String,
    pub kind: Kind,
    pub children: Vec<Asset>,
}

impl Asset {
    /// This asset and every asset nested in its folders, depth first.
    pub fn walk<'a>(&'a self, out: &mut Vec<&'a Asset>) {
        out.push(self);
        for child in &self.children {
            child.walk(out);
        }
    }
}

/// The assets of `catalog`, folders first, then by name as Xcode lists them.
pub fn load(catalog: &Path) -> Result<Vec<Asset>> {
    let mut assets = Vec::new();
    for entry in
        fs::read_dir(catalog).with_context(|| format!("Could not read {}", catalog.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.starts_with('.') || !entry.file_type()?.is_dir() {
            continue;
        }
        let kind = Kind::of(&path);
        let name = match path.file_stem() {
            Some(stem) if path.extension().is_some() => stem.to_string_lossy().into_owned(),
            _ => file_name,
        };
        let children = if kind == Kind::Folder {
            load(&path).unwrap_or_default()
        } else {
            Vec::new()
        };
        assets.push(Asset {
            path,
            name,
            kind,
            children,
        });
    }
    assets.sort_by_cached_key(|asset| (asset.kind != Kind::Folder, asset.name.to_lowercase()));
    Ok(assets)
}

/// The asset catalog that contains `path`, if any.
pub fn catalog_of(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|dir| dir.extension().is_some_and(|ext| ext == "xcassets"))
        .map(Path::to_path_buf)
}

pub fn is_catalog(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "xcassets")
}

fn info() -> Value {
    json!({ "author": "xcode", "version": 1 })
}

pub fn read_contents(dir: &Path) -> Result<Value> {
    let file = dir.join(CONTENTS);
    match fs::read_to_string(&file) {
        Ok(text) => {
            serde_json::from_str(&text).with_context(|| format!("Invalid {}", file.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(json!({ "info": info() })),
        Err(error) => Err(error).with_context(|| format!("Could not read {}", file.display())),
    }
}

pub fn write_contents(dir: &Path, contents: &Value) -> Result<()> {
    let file = dir.join(CONTENTS);
    fs::write(&file, to_xcode_json(contents))
        .with_context(|| format!("Could not write {}", file.display()))
}

/// JSON in Xcode's style: two-space indent, `" : "` separators, sorted keys.
pub fn to_xcode_json(value: &Value) -> String {
    fn write(value: &Value, indent: usize, out: &mut String) {
        let pad = |n: usize| "  ".repeat(n);
        match value {
            Value::Object(map) if map.is_empty() => out.push_str("{\n\n}"),
            Value::Object(map) => {
                let mut keys = map.keys().collect::<Vec<_>>();
                keys.sort();
                out.push_str("{\n");
                for (i, key) in keys.iter().enumerate() {
                    out.push_str(&pad(indent + 1));
                    out.push_str(&Value::String((*key).clone()).to_string());
                    out.push_str(" : ");
                    write(&map[*key], indent + 1, out);
                    if i + 1 < keys.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                out.push_str(&pad(indent));
                out.push('}');
            }
            Value::Array(items) if items.is_empty() => {
                out.push_str("[\n\n");
                out.push_str(&pad(indent));
                out.push(']');
            }
            Value::Array(items) => {
                out.push_str("[\n");
                for (i, item) in items.iter().enumerate() {
                    out.push_str(&pad(indent + 1));
                    write(item, indent + 1, out);
                    if i + 1 < items.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                out.push_str(&pad(indent));
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    write(value, 0, &mut out);
    out.push('\n');
    out
}

// ---------------------------------------------------------------------------
// Creating, renaming and removing assets

/// `parent/base.ext`, or `parent/base N.ext` when that name is taken.
pub fn unique_path(parent: &Path, base: &str, extension: &str) -> PathBuf {
    let file = |name: &str| {
        if extension.is_empty() {
            parent.join(name)
        } else {
            parent.join(format!("{name}.{extension}"))
        }
    };
    let taken = |name: &str| {
        // Names are unique per catalog regardless of the set type.
        file(name).exists()
            || fs::read_dir(parent).is_ok_and(|entries| {
                entries.flatten().any(|entry| {
                    entry
                        .path()
                        .file_stem()
                        .is_some_and(|stem| stem.eq_ignore_ascii_case(name))
                })
            })
    };
    if !taken(base) {
        return file(base);
    }
    (1..)
        .map(|n| format!("{base} {n}"))
        .find(|name| !taken(name))
        .map(|name| file(&name))
        .unwrap()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewAsset {
    Image,
    Color,
    IosAppIcon,
    MacAppIcon,
    Folder,
}

/// Creates an empty asset in `parent` the way Xcode's + menu does.
pub fn create(parent: &Path, new: NewAsset) -> Result<PathBuf> {
    let (base, kind) = match new {
        NewAsset::Image => ("Image", Kind::Image),
        NewAsset::Color => ("Color", Kind::Color),
        NewAsset::IosAppIcon | NewAsset::MacAppIcon => ("AppIcon", Kind::AppIcon),
        NewAsset::Folder => ("New Folder", Kind::Folder),
    };
    let path = unique_path(parent, base, kind.extension());
    fs::create_dir_all(&path).with_context(|| format!("Could not create {}", path.display()))?;
    let contents = match new {
        NewAsset::Image => json!({
            "images": scales().iter().map(|scale| json!({ "idiom": "universal", "scale": scale })).collect::<Vec<_>>(),
            "info": info(),
        }),
        NewAsset::Color => json!({
            "colors": [{ "idiom": "universal" }],
            "info": info(),
        }),
        NewAsset::IosAppIcon => json!({
            "images": ios_icon_entries(Appearances::AnyDarkTinted, &[]),
            "info": info(),
        }),
        NewAsset::MacAppIcon => json!({
            "images": mac_icon_entries(),
            "info": info(),
        }),
        NewAsset::Folder => json!({ "info": info() }),
    };
    write_contents(&path, &contents)?;
    Ok(path)
}

/// Renames an asset and keeps its set extension.
pub fn rename(asset: &Path, name: &str) -> Result<PathBuf> {
    let name = name.trim();
    if name.is_empty() {
        bail!("Enter a name");
    }
    if name.contains('/') || name.starts_with('.') {
        bail!("Names cannot contain “/” or start with “.”");
    }
    let parent = asset.parent().context("Asset has no folder")?;
    let target = match asset.extension() {
        Some(ext) => parent.join(format!("{name}.{}", ext.to_string_lossy())),
        None => parent.join(name),
    };
    if target == asset {
        return Ok(target);
    }
    // Names are unique within a folder whatever the set type, as in Xcode.
    let taken = fs::read_dir(parent)?.flatten().any(|entry| {
        let path = entry.path();
        path != asset
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && path
                .file_stem()
                .is_some_and(|stem| stem.to_string_lossy().eq_ignore_ascii_case(name))
    });
    if taken {
        bail!("An asset named “{name}” already exists");
    }
    fs::rename(asset, &target).with_context(|| format!("Could not rename to {name}"))?;
    Ok(target)
}

/// Moves an asset to the Trash, or deletes it when the Trash is unavailable.
pub fn remove(asset: &Path) -> Result<()> {
    let trashed = Command::new("/usr/bin/trash")
        .arg(asset)
        .output()
        .is_ok_and(|output| output.status.success());
    if !trashed && asset.exists() {
        fs::remove_dir_all(asset)
            .with_context(|| format!("Could not remove {}", asset.display()))?;
    }
    Ok(())
}

/// Moves an asset into another folder of the catalog.
pub fn move_into(asset: &Path, folder: &Path) -> Result<PathBuf> {
    if folder.starts_with(asset) {
        bail!("A folder cannot move into itself");
    }
    let name = asset.file_name().context("Asset has no name")?;
    let target = folder.join(name);
    if target == asset {
        return Ok(target);
    }
    if target.exists() {
        bail!(
            "{} already has “{}”",
            folder.display(),
            name.to_string_lossy()
        );
    }
    fs::rename(asset, &target).context("Could not move the asset")?;
    Ok(target)
}

/// Creates image sets from image files, grouping `name@2x.png` with `name.png`.
pub fn import_images(parent: &Path, files: &[PathBuf]) -> Result<Vec<PathBuf>> {
    /// A set name and its files with their `@Nx` scale, if any.
    type Group<'a> = (String, Vec<(Option<&'static str>, &'a PathBuf)>);
    let mut groups: Vec<Group> = Vec::new();
    for file in files {
        if !is_image_file(file) {
            continue;
        }
        let stem = file
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (base, scale) = split_scale(&stem);
        match groups.iter_mut().find(|(name, _)| *name == base) {
            Some((_, list)) => list.push((scale, file)),
            None => groups.push((base, vec![(scale, file)])),
        }
    }
    if groups.is_empty() {
        bail!("Drop PNG, JPEG, PDF, SVG or HEIC files to add images");
    }
    let mut created = Vec::new();
    for (name, list) in groups {
        let path = unique_path(parent, &name, "imageset");
        fs::create_dir_all(&path)?;
        let vector = list.len() == 1 && list[0].0.is_none() && is_vector(list[0].1);
        let mut contents = if vector {
            json!({ "images": [{ "idiom": "universal" }], "info": info() })
        } else {
            json!({
                "images": scales().iter().map(|scale| json!({ "idiom": "universal", "scale": scale })).collect::<Vec<_>>(),
                "info": info(),
            })
        };
        for (scale, file) in list {
            let scale = scale.unwrap_or("1x");
            let index = slots(&contents, Kind::Image)
                .into_iter()
                .find(|slot| vector || slot.scale.as_deref() == Some(scale))
                .map(|slot| slot.index);
            if let Some(index) = index {
                let filename = copy_into_set(&path, file)?;
                contents["images"][index]["filename"] = Value::String(filename);
            }
        }
        if vector {
            contents["properties"] = json!({ "preserves-vector-representation": true });
        }
        write_contents(&path, &contents)?;
        created.push(path);
    }
    Ok(created)
}

fn split_scale(stem: &str) -> (String, Option<&'static str>) {
    for scale in ["1x", "2x", "3x"] {
        if let Some(base) = stem.strip_suffix(&format!("@{scale}")) {
            return (base.to_owned(), Some(scale));
        }
    }
    (stem.to_owned(), None)
}

fn scales() -> [&'static str; 3] {
    ["1x", "2x", "3x"]
}

pub fn is_image_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| IMAGE_EXTENSIONS.contains(&ext.to_lowercase().as_str()))
}

fn is_vector(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_lowercase().as_str(), "pdf" | "svg"))
}

// ---------------------------------------------------------------------------
// Slots: the wells of image sets, app icons and color sets

#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    /// Position in the `images` or `colors` array.
    pub index: usize,
    pub idiom: String,
    pub scale: Option<String>,
    pub size: Option<String>,
    pub platform: Option<String>,
    /// `dark`, `light`, `tinted` or None for Any.
    pub appearance: Option<String>,
    pub high_contrast: bool,
    pub filename: Option<String>,
}

impl Slot {
    /// The caption under the well, like Xcode's "2x", "Dark 3x" or "Mac 32pt 2x".
    pub fn label(&self, kind: Kind) -> String {
        let mut parts = Vec::new();
        if let Some(appearance) = &self.appearance {
            parts.push(capitalize(appearance));
        } else if kind == Kind::Color {
            parts.push("Any Appearance".into());
        }
        if self.high_contrast {
            parts.push("High Contrast".into());
        }
        if let Some(size) = &self.size {
            let points = size.split('x').next().unwrap_or(size);
            parts.push(format!("{points}pt"));
        }
        if let Some(scale) = &self.scale {
            parts.push(scale.clone());
        }
        if parts.is_empty() {
            parts.push(
                if kind == Kind::Color {
                    "Any Appearance"
                } else {
                    "Universal"
                }
                .into(),
            );
        }
        parts.join(" ")
    }

    /// The caption under a well. Image sets are grouped by appearance, so
    /// their wells show only the scale.
    pub fn caption(&self, kind: Kind) -> String {
        let appearance = || {
            let mut text = self
                .appearance
                .as_deref()
                .map(capitalize)
                .unwrap_or_else(|| "Any Appearance".into());
            if self.high_contrast {
                text.push_str(" High Contrast");
            }
            text
        };
        match kind {
            Kind::Color => appearance(),
            Kind::AppIcon => {
                let mut parts = Vec::new();
                if self.size.as_deref() == Some("1024x1024") && self.platform.is_some() {
                    parts.push(appearance());
                } else {
                    if let Some(size) = &self.size {
                        parts.push(format!("{}pt", size.split('x').next().unwrap_or(size)));
                    }
                    if let Some(scale) = &self.scale {
                        parts.push(scale.clone());
                    }
                }
                parts.join(" ")
            }
            _ => self.scale.clone().unwrap_or_else(|| "Universal".into()),
        }
    }

    /// The heading of the row this well sits in.
    pub fn group(&self, kind: Kind, has_appearances: bool) -> String {
        let idiom = self.idiom_title();
        if kind == Kind::Image && has_appearances {
            let mut text = self
                .appearance
                .as_deref()
                .map(capitalize)
                .unwrap_or_else(|| "Any Appearance".into());
            if self.high_contrast {
                text.push_str(" High Contrast");
            }
            format!("{idiom} · {text}")
        } else {
            idiom
        }
    }

    pub fn idiom_title(&self) -> String {
        let idiom = match self.idiom.as_str() {
            "universal" => "Universal",
            "iphone" => "iPhone",
            "ipad" => "iPad",
            "mac" => "Mac",
            "watch" => "Apple Watch",
            "tv" => "Apple TV",
            "vision" => "Apple Vision",
            "car" => "CarPlay",
            "ios-marketing" => "App Store",
            "watch-marketing" => "App Store (Watch)",
            other => other,
        };
        match (self.idiom.as_str(), self.platform.as_deref()) {
            ("universal", Some("ios")) => "iOS".into(),
            ("universal", Some("macos")) => "macOS".into(),
            ("universal", Some("watchos")) => "watchOS".into(),
            ("universal", Some("visionos")) => "visionOS".into(),
            _ => idiom.into(),
        }
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn array_key(kind: Kind) -> &'static str {
    if kind == Kind::Color {
        "colors"
    } else {
        "images"
    }
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn appearance_of(entry: &Value) -> (Option<String>, bool) {
    let mut luminosity = None;
    let mut contrast = false;
    for appearance in entry
        .get("appearances")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match appearance.get("appearance").and_then(Value::as_str) {
            Some("luminosity") => luminosity = text(appearance, "value"),
            Some("contrast") => {
                contrast = appearance.get("value").and_then(Value::as_str) == Some("high")
            }
            _ => {}
        }
    }
    (luminosity, contrast)
}

pub fn slots(contents: &Value, kind: Kind) -> Vec<Slot> {
    contents
        .get(array_key(kind))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, entry)| {
            let (appearance, high_contrast) = appearance_of(entry);
            Slot {
                index,
                idiom: text(entry, "idiom").unwrap_or_else(|| "universal".into()),
                scale: text(entry, "scale"),
                size: text(entry, "size"),
                platform: text(entry, "platform"),
                appearance,
                high_contrast,
                filename: text(entry, "filename"),
            }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearances {
    None,
    AnyDark,
    AnyLightDark,
    /// iOS app icons: Any, Dark and Tinted.
    AnyDarkTinted,
}

impl Appearances {
    pub const SETS: [Appearances; 3] = [
        Appearances::None,
        Appearances::AnyDark,
        Appearances::AnyLightDark,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Appearances::None => "None",
            Appearances::AnyDark => "Any, Dark",
            Appearances::AnyLightDark => "Any, Light, Dark",
            Appearances::AnyDarkTinted => "Any, Dark, Tinted",
        }
    }

    fn values(self) -> &'static [Option<&'static str>] {
        match self {
            Appearances::None => &[None],
            Appearances::AnyDark => &[None, Some("dark")],
            Appearances::AnyLightDark => &[None, Some("light"), Some("dark")],
            Appearances::AnyDarkTinted => &[None, Some("dark"), Some("tinted")],
        }
    }
}

pub fn appearances(contents: &Value, kind: Kind) -> Appearances {
    let slots = slots(contents, kind);
    let has = |value: &str| {
        slots
            .iter()
            .any(|slot| slot.appearance.as_deref() == Some(value))
    };
    if has("tinted") {
        Appearances::AnyDarkTinted
    } else if has("light") {
        Appearances::AnyLightDark
    } else if has("dark") {
        Appearances::AnyDark
    } else {
        Appearances::None
    }
}

/// Whether the image set has a well per scale (Xcode's "Individual Scales").
pub fn individual_scales(contents: &Value) -> bool {
    let slots = slots(contents, Kind::Image);
    slots.is_empty() || slots.iter().any(|slot| slot.scale.is_some())
}

fn appearance_value(appearance: Option<&str>) -> Option<Value> {
    appearance.map(|value| json!([{ "appearance": "luminosity", "value": value }]))
}

/// Rebuilds the entries of a set for new appearance and scale choices. Entries
/// that stay keep their files and colors; files of removed wells are deleted.
pub fn reshape(
    dir: &Path,
    contents: &mut Value,
    kind: Kind,
    appearances: Appearances,
    individual: bool,
) -> Result<()> {
    let key = array_key(kind);
    let old = contents
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let old_slots = slots(contents, kind);
    let mut idioms = Vec::<(String, Option<String>)>::new();
    for slot in &old_slots {
        let pair = (slot.idiom.clone(), slot.platform.clone());
        if !idioms.contains(&pair) {
            idioms.push(pair);
        }
    }
    if idioms.is_empty() {
        idioms.push(("universal".into(), None));
    }
    let mut entries = Vec::new();
    if kind == Kind::AppIcon {
        // Only single-size iOS icons have appearance variants; others keep their wells.
        if old_slots
            .iter()
            .all(|slot| slot.platform.as_deref() == Some("ios"))
        {
            entries = ios_icon_entries(appearances, &old);
        } else {
            return Ok(());
        }
    } else {
        for (idiom, platform) in &idioms {
            for appearance in appearances.values() {
                let scales: Vec<Option<&str>> = if kind == Kind::Image && individual {
                    scales().map(Some).to_vec()
                } else {
                    vec![None]
                };
                for scale in scales {
                    let existing = old_slots.iter().find(|slot| {
                        &slot.idiom == idiom
                            && &slot.platform == platform
                            && slot.appearance.as_deref() == *appearance
                            && !slot.high_contrast
                            && (kind != Kind::Image || slot.scale.as_deref() == scale)
                    });
                    let entry = match existing {
                        Some(slot) => old[slot.index].clone(),
                        None => {
                            let mut entry = Map::new();
                            entry.insert("idiom".into(), idiom.clone().into());
                            if let Some(platform) = platform {
                                entry.insert("platform".into(), platform.clone().into());
                            }
                            if let Some(scale) = scale {
                                entry.insert("scale".into(), scale.into());
                            }
                            if let Some(value) = appearance_value(*appearance) {
                                entry.insert("appearances".into(), value);
                            }
                            // A new color well starts from the Any color, as in Xcode.
                            if kind == Kind::Color
                                && let Some(any) = old_slots
                                    .iter()
                                    .find(|s| &s.idiom == idiom && s.appearance.is_none())
                                && let Some(color) = old[any.index].get("color")
                            {
                                entry.insert("color".into(), color.clone());
                            }
                            Value::Object(entry)
                        }
                    };
                    entries.push(entry);
                }
            }
            // High contrast wells are not offered here; keep the ones that exist.
            for slot in old_slots
                .iter()
                .filter(|s| s.high_contrast && &s.idiom == idiom)
            {
                entries.push(old[slot.index].clone());
            }
        }
    }
    let kept = entries
        .iter()
        .filter_map(|entry| text(entry, "filename"))
        .collect::<Vec<_>>();
    for slot in &old_slots {
        if let Some(file) = &slot.filename
            && !kept.contains(file)
        {
            let _ = fs::remove_file(dir.join(file));
        }
    }
    contents[key] = Value::Array(entries);
    Ok(())
}

fn mac_icon_entries() -> Vec<Value> {
    [16, 32, 128, 256, 512]
        .iter()
        .flat_map(|size| {
            ["1x", "2x"].map(
                |scale| json!({ "idiom": "mac", "scale": scale, "size": format!("{size}x{size}") }),
            )
        })
        .collect()
}

fn ios_icon_entries(appearances: Appearances, old: &[Value]) -> Vec<Value> {
    let values: &[Option<&str>] = match appearances {
        Appearances::None => &[None],
        _ => Appearances::AnyDarkTinted.values(),
    };
    values
        .iter()
        .map(|appearance| {
            old.iter()
                .find(|entry| appearance_of(entry).0.as_deref() == *appearance)
                .cloned()
                .unwrap_or_else(|| {
                    let mut entry =
                        json!({ "idiom": "universal", "platform": "ios", "size": "1024x1024" });
                    if let Some(value) = appearance_value(*appearance) {
                        entry["appearances"] = value;
                    }
                    entry
                })
        })
        .collect()
}

/// Copies `file` into the set folder and returns its file name there.
fn copy_into_set(dir: &Path, file: &Path) -> Result<String> {
    let name = file
        .file_name()
        .context("Not a file")?
        .to_string_lossy()
        .into_owned();
    let mut target = dir.join(&name);
    if file.parent() == Some(dir) {
        return Ok(name);
    }
    if target.exists() && fs::read(&target).ok() != fs::read(file).ok() {
        let stem = file
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let ext = file
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        target = (1..)
            .map(|n| dir.join(format!("{stem} {n}{ext}")))
            .find(|path| !path.exists())
            .unwrap();
    }
    fs::copy(file, &target).with_context(|| format!("Could not copy {}", file.display()))?;
    Ok(target.file_name().unwrap().to_string_lossy().into_owned())
}

/// Puts `file` in a well, replacing and deleting the file it held before.
pub fn assign_image(
    dir: &Path,
    contents: &mut Value,
    kind: Kind,
    index: usize,
    file: &Path,
) -> Result<()> {
    let ext = file
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_lowercase)
        .unwrap_or_default();
    let allowed: &[&str] = if kind == Kind::AppIcon {
        &["png", "jpg", "jpeg"]
    } else {
        IMAGE_EXTENSIONS
    };
    if !file.is_file() || !allowed.contains(&ext.as_str()) {
        bail!(
            "{} cannot hold {}",
            if kind == Kind::AppIcon {
                "An app icon"
            } else {
                "An image set"
            },
            file.file_name().unwrap_or_default().to_string_lossy()
        );
    }
    let key = array_key(kind);
    let previous = contents[key]
        .get(index)
        .context("Well no longer exists")?
        .get("filename")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let filename = copy_into_set(dir, file)?;
    contents[key][index]["filename"] = Value::String(filename.clone());
    if let Some(previous) = previous
        && previous != filename
    {
        release_file(dir, contents, kind, &previous);
    }
    Ok(())
}

pub fn clear_image(dir: &Path, contents: &mut Value, kind: Kind, index: usize) {
    let key = array_key(kind);
    let Some(entry) = contents[key].get_mut(index).and_then(Value::as_object_mut) else {
        return;
    };
    if let Some(Value::String(file)) = entry.remove("filename") {
        release_file(dir, contents, kind, &file);
    }
}

/// Deletes `file` from the set unless another well still uses it.
fn release_file(dir: &Path, contents: &Value, kind: Kind, file: &str) {
    if !slots(contents, kind)
        .iter()
        .any(|slot| slot.filename.as_deref() == Some(file))
    {
        let _ = fs::remove_file(dir.join(file));
    }
}

// ---------------------------------------------------------------------------
// Properties

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderAs {
    Default,
    Original,
    Template,
}

impl RenderAs {
    pub const ALL: [RenderAs; 3] = [RenderAs::Default, RenderAs::Original, RenderAs::Template];

    pub fn title(self) -> &'static str {
        match self {
            RenderAs::Default => "Default",
            RenderAs::Original => "Original Image",
            RenderAs::Template => "Template Image",
        }
    }
}

pub fn render_as(contents: &Value) -> RenderAs {
    match contents
        .pointer("/properties/template-rendering-intent")
        .and_then(Value::as_str)
    {
        Some("original") => RenderAs::Original,
        Some("template") => RenderAs::Template,
        _ => RenderAs::Default,
    }
}

pub fn set_render_as(contents: &mut Value, value: RenderAs) {
    match value {
        RenderAs::Default => remove_property(contents, "template-rendering-intent"),
        RenderAs::Original => {
            set_property(contents, "template-rendering-intent", "original".into())
        }
        RenderAs::Template => {
            set_property(contents, "template-rendering-intent", "template".into())
        }
    }
}

pub fn preserves_vector(contents: &Value) -> bool {
    contents
        .pointer("/properties/preserves-vector-representation")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn set_preserves_vector(contents: &mut Value, on: bool) {
    if on {
        set_property(contents, "preserves-vector-representation", true.into());
    } else {
        remove_property(contents, "preserves-vector-representation");
    }
}

fn set_property(contents: &mut Value, key: &str, value: Value) {
    if !contents.get("properties").is_some_and(Value::is_object) {
        contents["properties"] = json!({});
    }
    contents["properties"][key] = value;
}

fn remove_property(contents: &mut Value, key: &str) {
    if let Some(properties) = contents
        .get_mut("properties")
        .and_then(Value::as_object_mut)
    {
        properties.remove(key);
        if properties.is_empty() {
            contents.as_object_mut().unwrap().remove("properties");
        }
    }
}

/// Folders that provide a namespace prefix their assets' names, as `Folder/Name`.
pub fn provides_namespace(folder: &Path) -> bool {
    read_contents(folder)
        .ok()
        .and_then(|contents| {
            contents
                .pointer("/properties/provides-namespace")
                .and_then(Value::as_bool)
        })
        .unwrap_or(false)
}

pub fn set_provides_namespace(folder: &Path, on: bool) -> Result<()> {
    let mut contents = read_contents(folder)?;
    if on {
        set_property(&mut contents, "provides-namespace", true.into());
    } else {
        remove_property(&mut contents, "provides-namespace");
    }
    write_contents(folder, &contents)
}

/// The name code uses for an asset: `Image("Icons/Star")` in a namespace folder.
pub fn code_name(catalog: &Path, asset: &Path) -> String {
    let mut parts = Vec::new();
    parts.push(
        asset
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    );
    for folder in asset.ancestors().skip(1).take_while(|dir| *dir != catalog) {
        if provides_namespace(folder) {
            parts.push(
                folder
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    parts.reverse();
    parts.join("/")
}

// ---------------------------------------------------------------------------
// Colors

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub alpha: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ColorValue {
    Components {
        space: String,
        color: Rgba,
    },
    /// A system color such as `systemBlueColor`.
    System(String),
}

pub const COLOR_SPACES: [(&str, &str); 4] = [
    ("srgb", "sRGB"),
    ("display-p3", "Display P3"),
    ("extended-srgb", "Extended Range sRGB"),
    ("extended-linear-srgb", "Extended Range Linear sRGB"),
];

/// Reads a component in any of Xcode's input methods: `0.200`, `0x33` or `51`.
fn component(value: Option<&Value>) -> Option<f32> {
    match value? {
        Value::Number(n) => n.as_f64().map(|v| v as f32),
        Value::String(s) => {
            let s = s.trim();
            if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                u8::from_str_radix(hex, 16).ok().map(|v| v as f32 / 255.)
            } else if s.contains('.') {
                s.parse().ok()
            } else {
                s.parse::<f32>().ok().map(|v| v / 255.)
            }
        }
        _ => None,
    }
}

pub fn color_at(contents: &Value, index: usize) -> Option<ColorValue> {
    let color = contents.get("colors")?.get(index)?.get("color")?;
    if let Some(reference) = color.get("reference").and_then(Value::as_str) {
        return Some(ColorValue::System(reference.to_owned()));
    }
    let space = text(color, "color-space").unwrap_or_else(|| "srgb".into());
    let components = color.get("components")?;
    let alpha = component(components.get("alpha")).unwrap_or(1.);
    let rgba = if let Some(white) = component(components.get("white")) {
        Rgba {
            red: white,
            green: white,
            blue: white,
            alpha,
        }
    } else {
        Rgba {
            red: component(components.get("red"))?,
            green: component(components.get("green"))?,
            blue: component(components.get("blue"))?,
            alpha,
        }
    };
    let space = if space.contains("gray") {
        "srgb".into()
    } else {
        space
    };
    Some(ColorValue::Components { space, color: rgba })
}

pub fn set_color(contents: &mut Value, index: usize, space: &str, color: Rgba) {
    // Extended ranges allow values outside 0...1.
    let (low, high) = if space.starts_with("extended") {
        (-1., 2.)
    } else {
        (0., 1.)
    };
    let format = |v: f32| format!("{:.3}", v.clamp(low, high));
    if let Some(entry) = contents.get_mut("colors").and_then(|c| c.get_mut(index)) {
        entry["color"] = json!({
            "color-space": space,
            "components": {
                "alpha": format(color.alpha),
                "blue": format(color.blue),
                "green": format(color.green),
                "red": format(color.red),
            }
        });
    }
}

impl Rgba {
    pub fn hex(self) -> String {
        let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
        format!(
            "#{:02X}{:02X}{:02X}",
            byte(self.red),
            byte(self.green),
            byte(self.blue)
        )
    }

    pub fn from_hex(hex: &str, alpha: f32) -> Option<Rgba> {
        let hex = hex.trim().trim_start_matches('#').trim_start_matches("0x");
        let hex = match hex.len() {
            3 => hex.chars().flat_map(|c| [c, c]).collect::<String>(),
            6 => hex.to_owned(),
            _ => return None,
        };
        let value = u32::from_str_radix(&hex, 16).ok()?;
        Some(Rgba {
            red: ((value >> 16) & 0xff) as f32 / 255.,
            green: ((value >> 8) & 0xff) as f32 / 255.,
            blue: (value & 0xff) as f32 / 255.,
            alpha,
        })
    }
}

/// Approximate sRGB values for system color references, for the swatch only.
pub fn system_color(name: &str, dark: bool) -> Rgba {
    let (light, dark_value) = match name {
        "systemRedColor" => (0xff3b30, 0xff453a),
        "systemOrangeColor" => (0xff9500, 0xff9f0a),
        "systemYellowColor" => (0xffcc00, 0xffd60a),
        "systemGreenColor" => (0x34c759, 0x30d158),
        "systemMintColor" => (0x00c7be, 0x63e6e2),
        "systemTealColor" => (0x30b0c7, 0x40c8e0),
        "systemCyanColor" => (0x32ade6, 0x64d2ff),
        "systemBlueColor" => (0x007aff, 0x0a84ff),
        "systemIndigoColor" => (0x5856d6, 0x5e5ce6),
        "systemPurpleColor" => (0xaf52de, 0xbf5af2),
        "systemPinkColor" => (0xff2d55, 0xff375f),
        "systemBrownColor" => (0xa2845e, 0xac8e68),
        "systemGrayColor" => (0x8e8e93, 0x8e8e93),
        "labelColor" => (0x000000, 0xffffff),
        "systemBackgroundColor" => (0xffffff, 0x000000),
        _ => (0x8e8e93, 0x8e8e93),
    };
    let value = if dark { dark_value } else { light };
    Rgba {
        red: ((value >> 16) & 0xff) as f32 / 255.,
        green: ((value >> 8) & 0xff) as f32 / 255.,
        blue: (value & 0xff) as f32 / 255.,
        alpha: 1.,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_json_like_xcode() {
        let value = json!({ "info": { "version": 1, "author": "xcode" }, "images": [{ "idiom": "universal", "scale": "1x" }] });
        assert_eq!(
            to_xcode_json(&value),
            "{\n  \"images\" : [\n    {\n      \"idiom\" : \"universal\",\n      \"scale\" : \"1x\"\n    }\n  ],\n  \"info\" : {\n    \"author\" : \"xcode\",\n    \"version\" : 1\n  }\n}\n"
        );
        assert_eq!(
            to_xcode_json(&json!({ "images": [] })),
            "{\n  \"images\" : [\n\n  ]\n}\n"
        );
    }

    #[test]
    fn creates_lists_renames_and_removes_assets() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("Assets.xcassets");
        fs::create_dir(&catalog).unwrap();
        let image = create(&catalog, NewAsset::Image).unwrap();
        let second = create(&catalog, NewAsset::Image).unwrap();
        assert_eq!(second.file_name().unwrap(), "Image 1.imageset");
        let color = create(&catalog, NewAsset::Color).unwrap();
        let folder = create(&catalog, NewAsset::Folder).unwrap();
        create(&folder, NewAsset::IosAppIcon).unwrap();
        let assets = load(&catalog).unwrap();
        assert_eq!(
            assets.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            ["New Folder", "Color", "Image", "Image 1"]
        );
        assert_eq!(assets[0].children[0].kind, Kind::AppIcon);
        let renamed = rename(&image, "Logo").unwrap();
        assert_eq!(renamed.file_name().unwrap(), "Logo.imageset");
        assert!(
            rename(&second, "color").is_err(),
            "names are unique across set types"
        );
        assert_eq!(slots(&read_contents(&color).unwrap(), Kind::Color).len(), 1);
        let moved = move_into(&renamed, &folder).unwrap();
        assert!(moved.starts_with(&folder));
        set_provides_namespace(&folder, true).unwrap();
        assert_eq!(code_name(&catalog, &moved), "New Folder/Logo");
        remove(&second).unwrap();
        assert!(!second.exists());
    }

    #[test]
    fn assigns_images_and_reshapes_wells() {
        let dir = tempfile::tempdir().unwrap();
        let set = dir.path().join("Star.imageset");
        let source = dir.path().join("star@2x.png");
        fs::write(&source, b"png").unwrap();
        fs::create_dir(&set).unwrap();
        let mut contents = json!({ "images": [
            { "idiom": "universal", "scale": "1x" },
            { "idiom": "universal", "scale": "2x" },
            { "idiom": "universal", "scale": "3x" },
        ]});
        assign_image(&set, &mut contents, Kind::Image, 1, &source).unwrap();
        assert!(set.join("star@2x.png").exists());
        assert_eq!(
            slots(&contents, Kind::Image)[1].filename.as_deref(),
            Some("star@2x.png")
        );

        reshape(&set, &mut contents, Kind::Image, Appearances::AnyDark, true).unwrap();
        let wells = slots(&contents, Kind::Image);
        assert_eq!(wells.len(), 6);
        assert_eq!(wells[1].filename.as_deref(), Some("star@2x.png"));
        assert_eq!(wells[4].appearance.as_deref(), Some("dark"));
        assert_eq!(appearances(&contents, Kind::Image), Appearances::AnyDark);

        reshape(&set, &mut contents, Kind::Image, Appearances::None, false).unwrap();
        assert_eq!(slots(&contents, Kind::Image).len(), 1);
        assert!(
            !set.join("star@2x.png").exists(),
            "the removed well's file is deleted"
        );
        assert!(!individual_scales(&contents));
    }

    #[test]
    fn imports_scaled_files_into_one_set() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("Assets.xcassets");
        fs::create_dir(&catalog).unwrap();
        let files = ["logo.png", "logo@2x.png", "logo@3x.png", "badge.pdf"].map(|name| {
            let path = dir.path().join(name);
            fs::write(&path, name).unwrap();
            path
        });
        let created = import_images(&catalog, &files).unwrap();
        assert_eq!(created.len(), 2);
        let logo = read_contents(&created[0]).unwrap();
        let names = slots(&logo, Kind::Image)
            .into_iter()
            .map(|s| s.filename)
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                Some("logo.png".into()),
                Some("logo@2x.png".into()),
                Some("logo@3x.png".into())
            ]
        );
        let badge = read_contents(&created[1]).unwrap();
        assert!(preserves_vector(&badge));
        assert_eq!(slots(&badge, Kind::Image)[0].scale, None);
    }

    #[test]
    fn reads_and_writes_colors() {
        let mut contents = json!({ "colors": [
            { "idiom": "universal", "color": { "color-space": "srgb", "components": { "red": "0x33", "green": "102", "blue": "0.600", "alpha": "1.000" } } },
            { "idiom": "universal", "color": { "platform": "ios", "reference": "systemBlueColor" } },
        ]});
        let Some(ColorValue::Components { color, .. }) = color_at(&contents, 0) else {
            panic!()
        };
        assert_eq!(color.hex(), "#336699");
        assert_eq!(
            color_at(&contents, 1),
            Some(ColorValue::System("systemBlueColor".into()))
        );
        reshape(
            Path::new("/nonexistent"),
            &mut contents,
            Kind::Color,
            Appearances::AnyDark,
            false,
        )
        .unwrap();
        let wells = slots(&contents, Kind::Color);
        assert_eq!(wells.len(), 2);
        assert_eq!(
            color_at(&contents, 1),
            color_at(&contents, 0),
            "dark starts from Any"
        );
        set_color(
            &mut contents,
            1,
            "display-p3",
            Rgba::from_hex("#FF8000", 0.5).unwrap(),
        );
        assert_eq!(
            contents["colors"][1]["color"]["components"]["green"],
            "0.502"
        );
        assert_eq!(contents["colors"][1]["color"]["color-space"], "display-p3");
    }

    #[test]
    fn app_icon_appearances() {
        let dir = tempfile::tempdir().unwrap();
        let icon = create(dir.path(), NewAsset::IosAppIcon).unwrap();
        let mut contents = read_contents(&icon).unwrap();
        assert_eq!(
            appearances(&contents, Kind::AppIcon),
            Appearances::AnyDarkTinted
        );
        reshape(
            &icon,
            &mut contents,
            Kind::AppIcon,
            Appearances::None,
            false,
        )
        .unwrap();
        assert_eq!(slots(&contents, Kind::AppIcon).len(), 1);
        let mac = create(dir.path(), NewAsset::MacAppIcon).unwrap();
        let wells = slots(&read_contents(&mac).unwrap(), Kind::AppIcon);
        assert_eq!(wells.len(), 10);
        assert_eq!(wells[3].label(Kind::AppIcon), "32pt 2x");
    }
}

#[cfg(test)]
mod actool_tests {
    use super::*;

    /// Compiles a catalog written by this module with Apple's actool.
    #[test]
    #[ignore = "needs Xcode; run with --ignored"]
    fn actool_accepts_generated_catalogs() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("Assets.xcassets");
        fs::create_dir(&catalog).unwrap();
        write_contents(&catalog, &json!({ "info": info() })).unwrap();
        let color = create(&catalog, NewAsset::Color).unwrap();
        let mut contents = read_contents(&color).unwrap();
        set_color(
            &mut contents,
            0,
            "srgb",
            Rgba::from_hex("#336699", 1.).unwrap(),
        );
        reshape(
            &color,
            &mut contents,
            Kind::Color,
            Appearances::AnyDark,
            false,
        )
        .unwrap();
        write_contents(&color, &contents).unwrap();
        let png = dir.path().join("dot.png");
        let status = Command::new("sips")
            .args(["-s", "format", "png", "/System/Library/CoreServices/CoreTypes.bundle/Contents/Resources/GenericDocumentIcon.icns", "--out"])
            .arg(&png)
            .output()
            .unwrap();
        assert!(status.status.success());
        import_images(&catalog, &[png]).unwrap();
        let folder = create(&catalog, NewAsset::Folder).unwrap();
        set_provides_namespace(&folder, true).unwrap();
        create(&folder, NewAsset::Image).unwrap();
        let out = dir.path().join("out");
        fs::create_dir(&out).unwrap();
        let output = Command::new("xcrun")
            .args(["actool", "--compile"])
            .arg(&out)
            .args([
                "--platform",
                "iphonesimulator",
                "--minimum-deployment-target",
                "17.0",
                "--output-format",
                "human-readable-text",
            ])
            .arg(&catalog)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{text}");
        assert!(!text.contains("error"), "{text}");
        assert!(out.join("Assets.car").exists(), "{text}");
    }
}
