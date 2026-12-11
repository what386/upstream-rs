use std::{
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::Result;
use backhand::InnerNode;

use super::{CompletionManager, IconManager, unit_manager::unit_filename};
use crate::{
    application::cancellation,
    models::artifact::{AppImage, AppImageIndex, AppImageNode},
};

pub(crate) struct AppImageResources<'a> {
    pub executable_name: &'a str,
    pub icon: bool,
    pub completions: bool,
    pub units: bool,
}

impl AppImageResources<'_> {
    pub(crate) fn select<'a>(
        &self,
        image: &'a AppImage,
    ) -> Result<Vec<(PathBuf, &'a AppImageNode)>> {
        let index = image.index();
        let mut entries = Vec::new();
        let mut names = vec![self.executable_name.to_owned()];
        let mut icon_names = Vec::new();

        for node in image.files() {
            cancellation::check()?;
            let path = &node.fullpath;
            if path.extension().is_none_or(|ext| ext != "desktop") {
                continue;
            }

            let Some(file_node) = index.resolve_file(path) else {
                continue;
            };

            entries.push((path.clone(), file_node));

            if !self.icon && !self.completions {
                continue;
            }

            if let InnerNode::File(file) = &file_node.inner {
                let mut desktop = String::new();
                if image
                    .read_file(file)?
                    .take(1024 * 1024)
                    .read_to_string(&mut desktop)
                    .is_ok()
                {
                    let mut in_entry = false;
                    for line in desktop.lines().map(str::trim) {
                        if line.starts_with('[') {
                            in_entry = line.eq_ignore_ascii_case("[Desktop Entry]");
                        } else if in_entry {
                            if let Some(icon) = line
                                .strip_prefix("Icon=")
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                icon_names.push(icon.to_owned());
                            } else if let Some(name) = line
                                .strip_prefix("TryExec=")
                                .map(str::trim)
                                .filter(|name| !name.is_empty() && !name.contains('/'))
                            {
                                names.push(name.to_owned());
                            }
                        }
                    }
                }
            }
        }

        if self.units || self.completions {
            for node in image.files() {
                cancellation::check()?;
                if !matches!(node.inner, InnerNode::File(_)) {
                    continue;
                }

                let path = &node.fullpath;
                if (self.units && unit_filename(path))
                    || (self.completions
                        && names
                            .iter()
                            .any(|name| CompletionManager::is_bundled_completion(name, path)))
                {
                    entries.push((path.clone(), node));
                }
            }
        }

        if self.icon
            && let Some((path, node)) =
                select_icon(image, &index, &icon_names, self.executable_name)
        {
            let extension = icon_extension(path)
                .or_else(|| icon_extension(&node.fullpath))
                .unwrap_or("png");

            entries.push((PathBuf::from(format!("/appimage-icon.{extension}")), node));
        }

        Ok(entries)
    }
}

fn icon_extension(path: &Path) -> Option<&str> {
    let extension = path.extension()?.to_str()?;
    ["png", "svg", "xpm", "ico", "svgz"]
        .into_iter()
        .find(|candidate| extension.eq_ignore_ascii_case(candidate))
}

fn select_icon<'a>(
    image: &'a AppImage,
    index: &AppImageIndex<'a>,
    icon_names: &[String],
    executable_name: &str,
) -> Option<(&'a Path, &'a AppImageNode)> {
    for icon in icon_names {
        let path = Path::new("/").join(icon);
        if let Some(node) = index.resolve_file(&path)
            && (icon_extension(&path).is_some() || icon_extension(&node.fullpath).is_some())
        {
            return Some((node.fullpath.as_path(), node));
        }

        if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
            && let Some(matched) = best_icon(image, index, stem, true)
        {
            return Some(matched);
        }
    }

    let dir_icon = Path::new("/.DirIcon");
    index
        .resolve_file(dir_icon)
        .map(|node| (dir_icon, node))
        .or_else(|| best_icon(image, index, executable_name, false))
}

fn best_icon<'a>(
    image: &'a AppImage,
    index: &AppImageIndex<'a>,
    name: &str,
    require_match: bool,
) -> Option<(&'a Path, &'a AppImageNode)> {
    image
        .files()
        .filter_map(|candidate| {
            let path = candidate.fullpath.as_path();
            icon_extension(path)?;
            if require_match && !path.file_stem()?.to_str()?.eq_ignore_ascii_case(name) {
                return None;
            }

            let node = index.resolve_file(path)?;
            let InnerNode::File(file) = &node.inner else {
                return None;
            };

            let score = IconManager::score_icon_at_size(path, name, Some(file.file_len() as u64));
            Some((score, path, node))
        })
        .max_by_key(|(score, _, _)| *score)
        .map(|(_, path, node)| (path, node))
}
