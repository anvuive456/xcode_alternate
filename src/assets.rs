//! App assets: the language logos for file icons, then GPUI Kit's bundled icons.

use gpui_kit::{AssetSource, SharedString, assets::AllAssets};
use std::borrow::Cow;

macro_rules! file_icons {
    ($($name:literal),* $(,)?) => {
        &[$((
            concat!("file-icons/", $name, ".svg"),
            include_bytes!(concat!("../assets/file-icons/", $name, ".svg")) as &[u8],
        )),*]
    };
}

const FILE_ICONS: &[(&str, &[u8])] = file_icons![
    "swift", "rust", "c", "cpp", "h", "objc", "metal", "js", "ts", "python", "shell", "markdown",
    "json",
];

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, data)) = FILE_ICONS.iter().find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(data)));
        }
        AllAssets.load(path)
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        let mut names = AllAssets.list(path)?;
        names.extend(
            FILE_ICONS
                .iter()
                .filter(|(name, _)| name.starts_with(path))
                .map(|(name, _)| SharedString::from(*name)),
        );
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_file_icons_and_falls_back_to_bundled_assets() {
        let swift = AppAssets.load("file-icons/swift.svg").unwrap().unwrap();
        assert!(std::str::from_utf8(&swift).unwrap().contains("<svg"));
        assert!(AppAssets.load("icons/file.svg").unwrap().is_some());
        assert!(AppAssets.list("file-icons/").unwrap().len() >= FILE_ICONS.len());
    }
}
