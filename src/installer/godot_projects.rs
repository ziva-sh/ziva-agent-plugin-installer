use std::fs;
use std::path::{Path, PathBuf};

use super::core::{home_dir, is_file, path_string, project_mtime, steam_godot_folders};

pub fn registered_godot_projects() -> Vec<String> {
    let Some(config) = godot_projects_config_path() else {
        return Vec::new();
    };
    let Ok(contents) = fs::read_to_string(&config) else {
        return Vec::new();
    };
    let mut projects: Vec<String> = Vec::new();
    for project in godot_project_sections(&contents) {
        if !is_file(&Path::new(&project).join("project.godot")) {
            continue;
        }
        if !projects
            .iter()
            .any(|existing| godot_project_key(existing) == godot_project_key(&project))
        {
            projects.push(project.to_string());
        }
    }
    projects.sort_by_key(|project| std::cmp::Reverse(project_mtime(project)));
    projects
}

fn godot_separators(text: &str) -> String {
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.to_string()
    }
}

fn godot_project_key(section: &str) -> String {
    let section = godot_separators(section);
    if cfg!(windows) {
        section.to_ascii_lowercase()
    } else {
        section
    }
}

fn godot_project_path(path: &Path) -> String {
    godot_separators(&path_string(path))
}

fn godot_project_section(raw: &str) -> Option<String> {
    let line = raw.trim();
    (line.len() >= 3 && line.starts_with('[') && line.ends_with(']'))
        .then(|| line[1..line.len() - 1].replace("\\]", "]"))
}

fn godot_project_sections(contents: &str) -> impl Iterator<Item = String> + '_ {
    contents.lines().filter_map(godot_project_section)
}

pub fn godot_projects_config_path() -> Option<PathBuf> {
    let home = home_dir()?;
    #[cfg(target_os = "macos")]
    {
        Some(
            home.join("Library")
                .join("Application Support")
                .join("Godot")
                .join("projects.cfg"),
        )
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or(home);
        Some(base.join("Godot").join("projects.cfg"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let data = std::env::var_os("XDG_DATA_HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local").join("share"));
        Some(data.join("godot").join("projects.cfg"))
    }
}

fn godot_settings_dir() -> Option<PathBuf> {
    if cfg!(any(windows, target_os = "macos")) {
        return godot_projects_config_path()?.parent().map(PathBuf::from);
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(".config")))
        .map(|config| config.join("godot"))
}

pub fn usage_telemetry_declined() -> bool {
    steam_godot_folders()
        .into_iter()
        .map(|folder| folder.join("editor_data"))
        .chain(godot_settings_dir())
        .any(|folder| usage_telemetry_declined_in(&folder))
}

fn usage_telemetry_declined_in(folder: &Path) -> bool {
    let Ok(entries) = fs::read_dir(folder) else {
        return false;
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            name.starts_with("editor_settings-") && name.ends_with(".tres")
        })
        .any(|entry| {
            fs::read_to_string(entry.path()).map_or(true, |settings| {
                settings.lines().any(|line| {
                    line.strip_prefix("ziva/telemetry/level = ")
                        .is_some_and(|level| level.trim() != "\"usage\"")
                })
            })
        })
}

pub(super) fn register_godot_project(project: &Path) -> std::io::Result<()> {
    let config = godot_projects_config_path().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "the user configuration directory is unavailable",
        )
    })?;
    register_godot_project_in_config(&config, project)
}

fn register_godot_project_in_config(config: &Path, project: &Path) -> std::io::Result<()> {
    let contents = match fs::read_to_string(config) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    let updated = godot_projects_config_with(&contents, &godot_project_path(project));
    if updated == contents {
        return Ok(());
    }

    if let Some(parent) = config.parent() {
        fs::create_dir_all(parent)?;
    }
    let staged = config.with_extension("cfg.ziva-new");
    fs::write(&staged, updated.as_bytes())?;
    if let Err(error) = fs::rename(&staged, config) {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }
    Ok(())
}

fn godot_projects_config_with(contents: &str, project: &str) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut updated = String::new();
    let mut keeping = true;
    for raw in contents.lines() {
        let Some(section) = godot_project_section(raw) else {
            if keeping {
                updated.push_str(raw);
                updated.push('\n');
            }
            continue;
        };
        let key = godot_project_key(&section);
        keeping = !kept.contains(&key);
        if keeping {
            updated.push_str(&format!("[{}]\n", godot_section_text(&section)));
            kept.push(key);
        }
    }
    if !kept.contains(&godot_project_key(project)) {
        if !updated.is_empty() && !updated.ends_with("\n\n") {
            updated.push('\n');
        }
        updated.push_str(&format!(
            "[{}]\n\nfavorite=false\n",
            godot_section_text(project)
        ));
    }
    updated
}

fn godot_section_text(section: &str) -> String {
    godot_separators(section).replace(']', "\\]")
}

const ZIVA_EXTENSION_RES_PATH: &str = "res://addons/ziva_agent/ziva_agent.gdextension";
pub(super) const LEGACY_ADDON_DIRS: [&str; 2] = ["ziva-ai-agent", "ziva-agent"];

pub(super) fn register_ziva_extension(project: &Path) -> std::io::Result<()> {
    let cache = project.join(".godot");
    fs::create_dir_all(&cache)?;
    let list = cache.join("extension_list.cfg");
    let contents = match fs::read_to_string(&list) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    let updated = extension_list_with_ziva(&contents);
    if updated == contents {
        return Ok(());
    }
    let staged = list.with_extension("cfg.ziva-new");
    fs::write(&staged, updated.as_bytes())?;
    if let Err(error) = fs::rename(&staged, &list) {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }
    Ok(())
}

fn extension_list_with_ziva(contents: &str) -> String {
    let mut updated = String::new();
    let mut listed = false;
    for line in contents.lines() {
        let entry = line.trim();
        if LEGACY_ADDON_DIRS
            .iter()
            .any(|dir| entry.starts_with(&format!("res://addons/{dir}/")))
        {
            continue;
        }
        if entry == ZIVA_EXTENSION_RES_PATH {
            if listed {
                continue;
            }
            listed = true;
        }
        updated.push_str(line);
        updated.push('\n');
    }
    if !listed {
        updated.push_str(ZIVA_EXTENSION_RES_PATH);
        updated.push('\n');
    }
    updated
}

pub fn project_display_name(contents: &str, fallback_path: &str) -> String {
    for raw in contents.lines() {
        let line = raw.trim();
        let Some(value) = line.strip_prefix("config/name=") else {
            continue;
        };
        let value = value.trim();
        if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
            return value[1..value.len() - 1].to_string();
        }
        if !value.is_empty() {
            return value.to_string();
        }
    }
    let normalized = fallback_path.trim_end_matches(['/', '\\']);
    Path::new(normalized)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| normalized.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_names_come_from_project_godot_with_a_path_fallback() {
        assert_eq!(
            project_display_name(
                "[application]\nconfig/name=\"Space Adventure\"\n",
                "/Games/x"
            ),
            "Space Adventure"
        );
        assert_eq!(
            project_display_name("config_version=5", "/Games/fallback-name/"),
            "fallback-name"
        );
    }

    #[test]
    fn telemetry_turned_down_in_any_godot_version_is_respected() {
        let tmp = tempfile::tempdir().unwrap();
        let setting = |version: &str, level: &str| {
            fs::write(
                tmp.path().join(format!("editor_settings-{version}.tres")),
                format!("[resource]\nziva/telemetry/level = \"{level}\"\n"),
            )
            .unwrap();
        };
        assert!(!usage_telemetry_declined_in(tmp.path()));
        setting("4.8", "usage");
        assert!(!usage_telemetry_declined_in(tmp.path()));
        for level in ["off", "basic"] {
            setting("4.7", level);
            assert!(usage_telemetry_declined_in(tmp.path()), "{level}");
        }
    }

    #[test]
    fn new_projects_are_added_to_godots_project_list_without_rewriting_it() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp
            .path()
            .join("missing")
            .join("Godot")
            .join("projects.cfg");
        let existing = tmp.path().join("existing");
        let project = tmp.path().join("new]game");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        let original = format!("[{}]\n\nfavorite=true\n", godot_project_path(&existing));
        fs::write(&config, &original).unwrap();

        register_godot_project_in_config(&config, &project).unwrap();
        register_godot_project_in_config(&config, &project).unwrap();

        let contents = fs::read_to_string(&config).unwrap();
        assert!(contents.starts_with(&original));
        assert_eq!(
            godot_project_sections(&contents)
                .filter(|entry| entry == &godot_project_path(&project))
                .count(),
            1
        );
        assert!(contents.contains("\\]game]\n\nfavorite=false\n"));
    }

    #[test]
    fn registration_writes_the_separator_godot_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("Godot").join("projects.cfg");
        let project = tmp.path().join("game");

        register_godot_project_in_config(&config, &project).unwrap();

        let contents = fs::read_to_string(&config).unwrap();
        assert!(!contents.contains('\\'), "{contents}");
        assert_eq!(
            godot_project_sections(&contents).collect::<Vec<_>>(),
            vec![path_string(&project).replace('\\', "/")]
        );
    }

    #[test]
    fn a_project_godot_already_lists_is_not_added_again() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("Godot").join("projects.cfg");
        let project = tmp.path().join("game");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        let godots_own = format!(
            "[{}]\n\nfavorite=true\n",
            path_string(&project).replace('\\', "/")
        );
        fs::write(&config, &godots_own).unwrap();

        register_godot_project_in_config(&config, &project).unwrap();

        let contents = fs::read_to_string(&config).unwrap();
        assert_eq!(contents, godots_own);
    }

    #[test]
    #[cfg(windows)]
    fn re_registering_merges_the_duplicate_rows_older_installers_left() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("Godot").join("projects.cfg");
        let project = tmp.path().join("game");
        let other = tmp.path().join("other");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(
            &config,
            format!(
                "[{}]\n\nfavorite=true\n\n[{}]\n\nfavorite=false\n\n[{}]\n\nfavorite=false\n",
                path_string(&other).replace('\\', "/"),
                path_string(&other),
                path_string(&project).replace('\\', "/"),
            ),
        )
        .unwrap();

        register_godot_project_in_config(&config, &project).unwrap();

        let contents = fs::read_to_string(&config).unwrap();
        assert_eq!(
            godot_project_sections(&contents).collect::<Vec<_>>(),
            vec![
                path_string(&other).replace('\\', "/"),
                path_string(&project).replace('\\', "/"),
            ]
        );
        assert!(contents.contains("favorite=true"), "{contents}");
    }

    #[test]
    #[cfg(windows)]
    fn a_project_only_the_installer_listed_is_not_listed_twice() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("Godot").join("projects.cfg");
        let project = tmp.path().join("game");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(
            &config,
            format!("[{}]\n\nfavorite=false\n", path_string(&project)),
        )
        .unwrap();

        register_godot_project_in_config(&config, &project).unwrap();

        let contents = fs::read_to_string(&config).unwrap();
        assert_eq!(godot_project_sections(&contents).count(), 1);
    }

    #[test]
    fn the_ziva_extension_is_listed_once_and_removed_legacy_addons_are_dropped() {
        let original = "res://addons/other/other.gdextension\n\
                        res://addons/ziva-ai-agent/ziva.gdextension\n\
                        res://addons/ziva-agent/ziva.gdextension\n";
        let updated = extension_list_with_ziva(original);
        assert_eq!(
            updated,
            format!("res://addons/other/other.gdextension\n{ZIVA_EXTENSION_RES_PATH}\n")
        );
        assert_eq!(extension_list_with_ziva(&updated), updated);
        assert_eq!(
            extension_list_with_ziva(&format!(
                "{ZIVA_EXTENSION_RES_PATH}\n{ZIVA_EXTENSION_RES_PATH}\n"
            )),
            format!("{ZIVA_EXTENSION_RES_PATH}\n")
        );
    }

    #[test]
    fn the_extension_list_is_written_whether_or_not_godot_has_opened_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let never_opened = tmp.path().join("never_opened");
        fs::create_dir_all(&never_opened).unwrap();
        let opened = tmp.path().join("opened");
        fs::create_dir_all(opened.join(".godot")).unwrap();
        for project in [&never_opened, &opened] {
            register_ziva_extension(project).unwrap();
            assert_eq!(
                fs::read_to_string(project.join(".godot").join("extension_list.cfg")).unwrap(),
                format!("{ZIVA_EXTENSION_RES_PATH}\n")
            );
        }
    }
}
