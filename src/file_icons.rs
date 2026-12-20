//! Icons for files and folders in the navigator and editor tabs, chosen by
//! name and extension the way Xcode distinguishes them.

use gpui_kit::{assets::IconName, component::Icon, prelude::*, *};
use std::path::Path;

/// A multi-color language logo from `assets/file-icons`, when there is one.
pub fn language_logo(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_string_lossy().to_lowercase();
    if path.file_name().is_some_and(|name| name == "Package.swift") {
        return None;
    }
    Some(match extension.as_str() {
        "swift" => "file-icons/swift.svg",
        "rs" => "file-icons/rust.svg",
        "c" => "file-icons/c.svg",
        "cc" | "cpp" | "cxx" | "hpp" => "file-icons/cpp.svg",
        "h" => "file-icons/h.svg",
        "m" | "mm" => "file-icons/objc.svg",
        "metal" => "file-icons/metal.svg",
        "js" | "mjs" | "cjs" | "jsx" => "file-icons/js.svg",
        "ts" | "tsx" => "file-icons/ts.svg",
        "py" => "file-icons/python.svg",
        "sh" | "zsh" | "bash" | "command" => "file-icons/shell.svg",
        "md" | "markdown" => "file-icons/markdown.svg",
        "json" => "file-icons/json.svg",
        _ => return None,
    })
}

/// The icon element for a navigator row or tab: a language logo for source
/// files, otherwise a tinted symbol from [`file_icon`].
pub fn icon_element(path: &Path, folder: bool, expanded: bool) -> AnyElement {
    const SIZE: f32 = 13.;
    if !folder && let Some(logo) = language_logo(path) {
        return img(logo).size(px(SIZE)).flex_none().into_any_element();
    }
    let (icon, color) = file_icon(path, folder, expanded);
    Icon::new(icon)
        .size(px(SIZE))
        .text_color(rgb(color))
        .into_any_element()
}

pub const SWIFT: u32 = 0xf6844f;
pub const PROJECT: u32 = 0x6daaff;
const FOLDER: u32 = 0x7f9fd8;
const CODE: u32 = 0x9cb8ff;
const DATA: u32 = 0xe5c07b;
const CONFIG: u32 = 0x9aa5b8;
const MEDIA: u32 = 0x7fc98f;
const TEXT: u32 = 0xc4c9d4;
const MUTED: u32 = 0xa1a7b5;

/// Icon and color for `path`. `expanded` picks an open folder icon.
pub fn file_icon(path: &Path, folder: bool, expanded: bool) -> (IconName, u32) {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    // Asset catalogs open in the asset editor, so they show as a leaf too.
    if extension == "xcassets" {
        return (IconName::Images, PROJECT);
    }
    if folder {
        return match extension.as_str() {
            "xcodeproj" | "xcworkspace" => (IconName::Hammer, PROJECT),
            "lproj" => (IconName::Globe, FOLDER),
            "swiftpm" | "bundle" | "framework" | "xcframework" | "app" => {
                (IconName::Package, FOLDER)
            }
            _ if expanded => (IconName::FolderOpen, FOLDER),
            _ => (IconName::Folder, FOLDER),
        };
    }
    match name.as_str() {
        "package.swift" => return (IconName::Package, SWIFT),
        "package.resolved" | "cargo.lock" | "podfile.lock" => return (IconName::FileLock, CONFIG),
        "cargo.toml" | "podfile" | "makefile" | "project.yml" | "dockerfile" => {
            return (IconName::FileCog, CONFIG);
        }
        ".gitignore" | ".gitattributes" | ".swiftlint.yml" | ".swift-format" => {
            return (IconName::FileCog, CONFIG);
        }
        "license" | "license.md" | "license.txt" => return (IconName::FileKey, TEXT),
        _ => {}
    }
    match extension.as_str() {
        "swift" => (IconName::FileCode, SWIFT),
        "swiftinterface" => (IconName::FileType, MUTED),
        "m" | "mm" | "c" | "cc" | "cpp" | "h" | "hpp" | "metal" => (IconName::FileCode, CODE),
        "rs" => (IconName::FileCode, 0xdea584),
        "js" | "ts" | "py" | "rb" | "go" | "java" | "kt" => (IconName::FileCode, CODE),
        "sh" | "zsh" | "bash" | "command" => (IconName::FileTerminal, MEDIA),
        "storyboard" | "xib" => (IconName::LayoutTemplate, PROJECT),
        "plist" => (IconName::FileSliders, CONFIG),
        "entitlements" => (IconName::FileKey, CONFIG),
        "xcconfig" | "yml" | "yaml" | "toml" | "ini" | "cfg" | "conf" => {
            (IconName::FileCog, CONFIG)
        }
        "xcscheme" | "xctestplan" | "xcstrings" | "strings" | "stringsdict" => {
            (IconName::Languages, CONFIG)
        }
        "json" | "geojson" => (IconName::FileBraces, DATA),
        "xml" | "html" | "css" => (IconName::FileCode, DATA),
        "md" | "markdown" | "txt" | "rtf" => (IconName::FileText, TEXT),
        "lock" => (IconName::FileLock, CONFIG),
        "png" | "jpg" | "jpeg" | "gif" | "heic" | "webp" | "tiff" | "bmp" | "svg" | "ico"
        | "icns" => (IconName::FileImage, MEDIA),
        "pdf" => (IconName::FileText, 0xe06c75),
        "ttf" | "otf" | "woff" | "woff2" => (IconName::Type, TEXT),
        "mp3" | "wav" | "aiff" | "caf" | "m4a" => (IconName::FileMusic, MEDIA),
        "mp4" | "mov" | "m4v" => (IconName::FileVideoCamera, MEDIA),
        "zip" | "tar" | "gz" | "xz" => (IconName::FileArchive, CONFIG),
        "pbxproj" => (IconName::Hammer, PROJECT),
        _ => (IconName::File, MUTED),
    }
}

#[cfg(test)]
mod tests {
    use super::{file_icon, language_logo};
    use gpui_kit::assets::IconName;
    use std::path::Path;

    #[test]
    fn picks_icons_by_name_and_extension() {
        let icon = |path: &str, folder: bool| file_icon(Path::new(path), folder, false).0;
        assert_eq!(icon("App/ContentView.swift", false), IconName::FileCode);
        assert_eq!(icon("Package.swift", false), IconName::Package);
        assert_eq!(icon("PocketTasks.xcodeproj", true), IconName::Hammer);
        assert_eq!(icon("Assets.xcassets", true), IconName::Images);
        assert_eq!(icon("Info.plist", false), IconName::FileSliders);
        assert_eq!(icon("project.yml", false), IconName::FileCog);
        assert_eq!(icon("Cargo.lock", false), IconName::FileLock);
        assert_eq!(icon("logo.PNG", false), IconName::FileImage);
        assert_eq!(icon("README.md", false), IconName::FileText);
        assert_eq!(icon("data.json", false), IconName::FileBraces);
        assert_eq!(icon("unknown.bin", false), IconName::File);
        assert_eq!(file_icon(Path::new("src"), true, true).0, IconName::FolderOpen);
    }

    #[test]
    fn source_files_use_language_logos() {
        assert_eq!(language_logo(Path::new("A/ContentView.swift")), Some("file-icons/swift.svg"));
        assert_eq!(language_logo(Path::new("main.rs")), Some("file-icons/rust.svg"));
        assert_eq!(language_logo(Path::new("View.MM")), Some("file-icons/objc.svg"));
        assert_eq!(language_logo(Path::new("Package.swift")), None);
        assert_eq!(language_logo(Path::new("Info.plist")), None);
    }
}
