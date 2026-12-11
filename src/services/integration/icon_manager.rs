#[cfg(target_os = "linux")]
use crate::services::artifact::AppImageExtractor;
use crate::{models::common::enums::Filetype, utils::static_paths::UpstreamPaths};
use anyhow::Result;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

macro_rules! message {
    ($cb:expr, $($arg:tt)*) => {{
        if let Some(cb) = $cb.as_mut() {
            cb(&format!($($arg)*));
        }
    }};
}

pub struct IconManager<'a> {
    paths: &'a UpstreamPaths,
    #[cfg(target_os = "linux")]
    extractor: &'a AppImageExtractor,
}

impl<'a> IconManager<'a> {
    #[cfg(target_os = "linux")]
    pub fn new(paths: &'a UpstreamPaths, extractor: &'a AppImageExtractor) -> Self {
        Self { paths, extractor }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn new(paths: &'a UpstreamPaths) -> Self {
        Self { paths }
    }

    pub async fn add_icon_to<H>(
        &self,
        name: &str,
        storage_key: &str,
        path: &Path,
        filetype: &Filetype,
        output_dir: &Path,
        message_callback: &mut Option<H>,
    ) -> Result<Option<PathBuf>>
    where
        H: FnMut(&str),
    {
        let icon_path = match filetype {
            Filetype::AppImage => {
                #[cfg(target_os = "linux")]
                {
                    let squashfs_root = self.extractor.extract(path, message_callback).await?;

                    Self::search_embedded_icon(&squashfs_root, message_callback)
                        .or_else(|| {
                            Self::search_for_best_icon(&squashfs_root, name, message_callback)
                        })
                        .or_else(|| self.search_system_icons(name, message_callback))
                }

                #[cfg(not(target_os = "linux"))]
                {
                    anyhow::bail!("AppImage integration is only supported on Linux hosts");
                }
            }
            Filetype::Archive => Self::search_embedded_icon(path, message_callback)
                .or_else(|| Self::search_for_best_icon(path, name, message_callback))
                .or_else(|| self.search_system_icons(name, message_callback)),
            _ => self.search_system_icons(name, message_callback),
        };

        let Some(icon_path) = icon_path else {
            message!(
                message_callback,
                "No icon found; using empty Icon field in .desktop file"
            );

            return Ok(None);
        };

        self.copy_icon_to_output(&icon_path, output_dir, storage_key)
            .map(Some)
    }

    fn copy_icon_to_output(
        &self,
        icon_path: &Path,
        output_dir: &Path,
        storage_key: &str,
    ) -> Result<PathBuf> {
        fs::create_dir_all(output_dir)?;
        let mut output_path = output_dir.join(storage_key);
        if let Some(extension) = icon_path.extension() {
            output_path.set_extension(extension);
        }
        fs::copy(icon_path, &output_path)?;
        Ok(output_path)
    }

    fn search_system_icons<H>(
        &self,
        name: &str,
        message_callback: &mut Option<H>,
    ) -> Option<PathBuf>
    where
        H: FnMut(&str),
    {
        message!(message_callback, "Searching system icon themes …");

        let icon_dirs = vec![
            self.paths.integration.xdg_data_dir.join("icons"),
            self.paths.dirs.user_dir.join(".icons"),
            PathBuf::from("/usr/share/icons"),
            PathBuf::from("/usr/local/share/icons"),
            PathBuf::from("/usr/share/pixmaps"),
            PathBuf::from("/usr/local/share/pixmaps"),
        ];

        let name_lower = name.to_lowercase();
        // Also try hyphenated variant (e.g. "YouTube Music" -> "youtube-music")
        let name_hyphen = name_lower.replace(' ', "-");
        let name_variants: Vec<&str> = if name_hyphen != name_lower {
            vec![&name_lower, &name_hyphen]
        } else {
            vec![&name_lower]
        };

        let extensions = [".svg", ".png", ".xpm", ".ico"];

        // Strategy 1: exact matches (case-insensitive via lowercased variants)
        for dir in &icon_dirs {
            if !dir.exists() {
                continue;
            }

            for variant in &name_variants {
                for ext in extensions {
                    let exact_match = dir.join(format!("{}{}", variant, ext));
                    if exact_match.exists() {
                        message!(
                            message_callback,
                            "Found system icon: {}",
                            exact_match.display()
                        );

                        return Some(exact_match);
                    }
                }
            }
        }

        // Strategy 2: themed subdirectories
        message!(message_callback, "Scanning themed icon directories …");
        let common_subdirs = [
            "hicolor/48x48/apps",
            "hicolor/scalable/apps",
            "hicolor/256x256/apps",
        ];

        for dir in &icon_dirs {
            for subdir in common_subdirs {
                let theme_dir = dir.join(subdir);
                if !theme_dir.exists() {
                    continue;
                }

                for variant in &name_variants {
                    for ext in extensions {
                        let icon_path = theme_dir.join(format!("{}{}", variant, ext));
                        if icon_path.exists() {
                            message!(
                                message_callback,
                                "Found themed icon: {}",
                                icon_path.display()
                            );

                            return Some(icon_path);
                        }
                    }
                }
            }
        }

        // Strategy 3: recursive glob — name-matched + generic fallbacks
        message!(message_callback, "Falling back to recursive icon search …");
        let mut all_candidates = Vec::new();

        for dir in &icon_dirs {
            if !dir.exists() {
                continue;
            }

            // Name-matched globs (case-insensitive via lowercased variants)
            for variant in &name_variants {
                for ext in extensions {
                    if let Ok(entries) =
                        glob::glob(&format!("{}/**/*{}*{}", dir.display(), variant, ext))
                    {
                        all_candidates.extend(entries.flatten().take(50));
                    }
                }
            }

            // Generic fallbacks: anything ending in .svg or .ico
            for ext in [".svg", ".ico"] {
                if let Ok(entries) = glob::glob(&format!("{}/**/*{}", dir.display(), ext)) {
                    all_candidates.extend(entries.flatten().take(20));
                }
            }

            if all_candidates.len() >= 10 {
                break;
            }
        }

        if all_candidates.is_empty() {
            message!(message_callback, "No system icons found");
            return None;
        }

        all_candidates.dedup();
        let best = all_candidates
            .into_iter()
            .max_by_key(|path| Self::score_icon(path, name));

        if let Some(ref path) = best {
            message!(
                message_callback,
                "Selected best system icon: {}",
                path.display()
            );
        }

        best
    }

    fn search_for_best_icon<H>(
        dir: &Path,
        name: &str,
        message_callback: &mut Option<H>,
    ) -> Option<PathBuf>
    where
        H: FnMut(&str),
    {
        message!(message_callback, "Searching extracted files for icons …");

        let name_lower = name.to_lowercase();
        // Also try hyphenated variant (e.g. "YouTube Music" -> "youtube-music")
        let name_hyphen = name_lower.replace(' ', "-");
        let name_variants: Vec<&str> = if name_hyphen != name_lower {
            vec![&name_lower, &name_hyphen]
        } else {
            vec![&name_lower]
        };

        let extracted_icons: Vec<_> =
            Self::extracted_icons(dir, &["svg", "png", "xpm", "ico"]).collect();

        let mut all_candidates = Vec::new();

        // Keep the name-matched and generic candidates in their scoring order.
        for variant in &name_variants {
            for ext in ["svg", "png", "xpm", "ico"] {
                all_candidates.extend(extracted_icons.iter().filter(|path| {
                    path.extension().is_some_and(|extension| extension == ext)
                        && path
                            .file_stem()
                            .and_then(|stem| stem.to_str())
                            .is_some_and(|stem| stem.contains(*variant))
                }));
            }
        }

        // Generic fallbacks include PNGs such as icon.png and bundled app artwork.
        for ext in ["svg", "png", "ico"] {
            all_candidates.extend(
                extracted_icons
                    .iter()
                    .filter(|path| path.extension().is_some_and(|extension| extension == ext)),
            );
        }

        if all_candidates.is_empty() {
            message!(message_callback, "No icons found in extracted files");
            return None;
        }

        all_candidates.dedup();
        let best = all_candidates
            .into_iter()
            .max_by_key(|path| Self::score_icon(path, name))
            .cloned();

        if let Some(ref path) = best {
            message!(
                message_callback,
                "Selected extracted icon: {}",
                path.display()
            );
        }

        best
    }

    pub(super) fn extracted_icons(dir: &Path, formats: &[&str]) -> impl Iterator<Item = PathBuf> {
        WalkDir::new(dir)
            .min_depth(1)
            .follow_links(!cfg!(windows))
            .sort_by_file_name()
            .into_iter()
            .filter_map(Result::ok)
            .filter(move |entry| {
                entry.file_type().is_file()
                    && entry.path().extension().is_some_and(|extension| {
                        formats
                            .iter()
                            .any(|format| extension.eq_ignore_ascii_case(format))
                    })
            })
            .map(walkdir::DirEntry::into_path)
    }

    fn search_embedded_icon<H>(dir: &Path, message_callback: &mut Option<H>) -> Option<PathBuf>
    where
        H: FnMut(&str),
    {
        let desktop_files = glob::glob(&format!("{}/**/*.desktop", dir.display())).ok()?;
        let mut desktop_files: Vec<_> = desktop_files.flatten().collect();
        desktop_files.sort();

        for desktop_file in desktop_files {
            let Ok(content) = fs::read_to_string(&desktop_file) else {
                continue;
            };

            let mut in_desktop_entry = false;
            let mut icon = None;

            for line in content.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with('[') {
                    in_desktop_entry = trimmed.eq_ignore_ascii_case("[Desktop Entry]");
                    continue;
                }

                if in_desktop_entry {
                    icon = trimmed
                        .strip_prefix("Icon=")
                        .map(str::trim)
                        .filter(|value| !value.is_empty());
                    if icon.is_some() {
                        break;
                    }
                }
            }

            let Some(icon) = icon else { continue };
            let icon_path = Path::new(icon);
            let icon_name = icon_path
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or(icon);

            if icon_path.is_absolute() && icon_path.is_file() {
                message!(
                    message_callback,
                    "Found embedded icon: {}",
                    icon_path.display()
                );

                return Some(icon_path.to_path_buf());
            }

            let relative_icon = dir.join(icon);
            if relative_icon.is_file() {
                message!(
                    message_callback,
                    "Found embedded icon: {}",
                    relative_icon.display()
                );

                return Some(relative_icon);
            }

            if let Some(found) = [".svg", ".png", ".xpm", ".ico"].iter().find_map(|ext| {
                let candidate = dir.join(format!("{icon_name}{ext}"));
                candidate.is_file().then_some(candidate)
            }) {
                message!(message_callback, "Found embedded icon: {}", found.display());
                return Some(found);
            }

            let mut matches = Vec::new();
            for ext in [".svg", ".png", ".xpm", ".ico"] {
                if let Ok(entries) = glob::glob(&format!(
                    "{}/**/*{}*{}",
                    dir.display(),
                    icon_name.to_lowercase(),
                    ext
                )) {
                    matches.extend(entries.flatten());
                }
            }

            if let Some(found) = matches
                .into_iter()
                .max_by_key(|path| Self::score_icon(path, icon_name))
            {
                message!(message_callback, "Found embedded icon: {}", found.display());
                return Some(found);
            }
        }

        None
    }

    fn score_icon(path: &Path, app_name: &str) -> i32 {
        let mut score = 0i32;

        let path_str = path.to_string_lossy().to_lowercase();
        let file_stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();

        let name_lower = app_name.to_lowercase();
        let name_hyphen = name_lower.replace(' ', "-");

        // Format scores
        if path_str.ends_with(".svg") {
            score += 100;
        } else if path_str.ends_with(".png") {
            score += 70;
        } else if path_str.ends_with(".ico") {
            score += 50;
        } else if path_str.ends_with(".xpm") {
            score += 30;
        }

        // Name match (check both spaced and hyphenated variants)
        if file_stem == name_lower || file_stem == name_hyphen {
            score += 60;
        } else if file_stem.contains(&name_lower) || file_stem.contains(&name_hyphen) {
            score += 30;
        }

        // Generic "icon" filename bonus — rewards things like "icon.svg" or "app-icon.png"
        // when no name match is found (fallback path)
        if file_stem == "icon" {
            score += 55; // near-name-match quality for a dedicated icon file
        } else if file_stem.ends_with("-icon")
            || file_stem.ends_with("_icon")
            || file_stem.starts_with("icon-")
            || file_stem.starts_with("icon_")
        {
            score += 40;
        } else if file_stem.contains("icon") {
            score += 20;
        }

        // Location bonuses
        if path_str.contains("icons/")
            || path_str.contains("pixmaps/")
            || path_str.contains(".diricon")
        {
            score += 30;
        }

        if path_str.contains("/hicolor/") || path_str.contains("/theme/") {
            score += 25;
        }

        // Penalise obviously wrong images
        if file_stem.contains("screenshot")
            || file_stem.contains("banner")
            || file_stem.contains("splash")
            || file_stem.contains("background")
            || file_stem.contains("preview")
        {
            score -= 30;
        }

        // Prefer larger (but not huge) raster sizes
        let size_indicators = ["16", "22", "24", "32", "48", "64", "128", "256", "512"];
        for size in size_indicators {
            if path_str.contains(&format!("{}x{}", size, size)) || file_stem.contains(size) {
                score += 20;
                break;
            }
        }

        // File-size sanity
        if let Ok(metadata) = fs::metadata(path) {
            let size = metadata.len();
            if size > 10_000_000 {
                score -= 100;
            } else if size > 1_000_000 {
                score -= 50;
            } else if (1024..=500_000).contains(&size) {
                score += 10;
            } else if size < 512 {
                score -= 20;
            }
        }

        score
    }
}

#[cfg(test)]
mod tests {
    use super::IconManager;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[cfg(target_os = "linux")]
    #[test]
    fn packages_can_install_icons_with_the_same_source_name() {
        use crate::{services::artifact::AppImageExtractor, utils::test_support};

        let root = test_support::temp_root("upstream-icons", "collision");
        let paths = test_support::upstream_paths(&root);
        let extractor = AppImageExtractor::new("icon-test").unwrap();
        let manager = IconManager::new(&paths, &extractor);
        let output = root.join("icons");
        for (name, contents) in [("first", "first icon"), ("second", "second icon")] {
            let source = root.join(name).join("icon.png");
            fs::create_dir_all(source.parent().unwrap()).unwrap();
            fs::write(&source, contents).unwrap();
            manager.copy_icon_to_output(&source, &output, name).unwrap();
        }
        assert_eq!(
            fs::read_to_string(output.join("first.png")).unwrap(),
            "first icon"
        );
        assert_eq!(
            fs::read_to_string(output.join("second.png")).unwrap(),
            "second icon"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn extracted_pngs_are_candidates_and_generic_icon_beats_screenshot() {
        let root = std::env::temp_dir().join(format!(
            "upstream-png-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        fs::create_dir_all(&root).expect("create root");
        let artwork = root.join("artwork.png");
        fs::write(&artwork, b"bundled artwork").expect("write artwork");
        let mut callback = None::<fn(&str)>;
        assert_eq!(
            IconManager::search_for_best_icon(&root, "Quartermaster.Gui", &mut callback),
            Some(artwork)
        );

        let icon = root.join("icon.png");
        fs::write(&icon, b"bundled icon").expect("write icon");
        fs::write(root.join("screenshot.png"), b"screenshot").expect("write screenshot");
        assert_eq!(
            IconManager::search_for_best_icon(&root, "Quartermaster.Gui", &mut callback),
            Some(icon)
        );

        fs::remove_dir_all(root).expect("cleanup");
    }
}
