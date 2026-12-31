use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::Sha256;

use super::archive;
#[cfg(windows)]
use super::core::windows_path_locked;
use super::core::{
    asset_sha256_digest, compare_digest, dir_empty, fetch_release, find_asset, home_dir, is_dir,
    is_file, no_window, path_exists, path_string, remove_macos_quarantine, resolve_project_path,
    temp_path, unique_child, validate_project, FileGuard, TreeGuard,
};
#[cfg(not(windows))]
use super::core::{line_reports_unity_editor, run_capture, PROCESS_TIMEOUT};
use super::http;
use super::types::*;

const UNITY_PLUGIN_REPO: &str = "ziva-sh/ziva-agent-plugin-unity";
const UNITY_PLUGIN_API: &str =
    "https://api.github.com/repos/ziva-sh/ziva-agent-plugin-unity/releases/latest";
pub const UNITY_PLUGIN_RELEASES_API: &str =
    "https://api.github.com/repos/ziva-sh/ziva-agent-plugin-unity/releases?per_page=100";
const MIN_UNITY: (u64, u64) = (6000, 4);

pub fn detect_project_engine(project_path: &str) -> Result<EngineKind> {
    let project = Path::new(project_path);
    let godot = is_file(&project.join("project.godot"));
    let unity = is_file(&project.join("Packages").join("manifest.json"));
    match (godot, unity) {
        (true, false) => Ok(EngineKind::Godot),
        (false, true) => Ok(EngineKind::Unity),
        (true, true) => Err(InstallerError::validation(
            "ENGINE_AMBIGUOUS",
            "project contains both project.godot and Packages/manifest.json; pass --engine",
        )),
        (false, false) => Err(InstallerError::validation(
            "PROJECT_NOT_FOUND",
            "project path contains neither project.godot nor Packages/manifest.json",
        )),
    }
}

pub fn plan_unity(
    project_path: &str,
    mode: ProjectMode,
    plugin_version: VersionSelector,
) -> Result<UnityInstallationPlan> {
    let project_path = resolve_project_path(project_path)?;
    let (editor_version, editor_executable) = match mode {
        ProjectMode::Existing => {
            let version = validate_unity_project(&project_path)?;
            let executable = find_unity_editor(&version);
            (version, executable)
        }
        ProjectMode::New => {
            validate_project(ProjectMode::New, &project_path)?;
            let (version, executable) =
                newest_installed_unity_editor().ok_or_else(|| {
                    InstallerError::validation(
                        "UNITY_EDITOR_NOT_FOUND",
                        "no Unity 6000.4 or later editor is installed; install one with Unity Hub first",
                    )
                })?;
            (version, Some(executable))
        }
    };
    let plugin = resolve_unity_plugin(plugin_version)?;
    let packages = Path::new(&project_path).join("Packages");
    Ok(UnityInstallationPlan {
        mode,
        project_path,
        plugin,
        packages_dir: path_string(&packages),
        editor_executable,
        hub_executable: find_unity_hub(),
        editor_version,
    })
}

pub fn find_unity_editor(version: &str) -> Option<String> {
    find_unity_editor_in(&unity_editor_roots(), version)
}

pub fn newest_installed_unity_editor() -> Option<(String, String)> {
    newest_installed_unity_editor_in(&unity_editor_roots())
}

fn newest_installed_unity_editor_in(roots: &[PathBuf]) -> Option<(String, String)> {
    let mut best: Option<((u64, u64, u64), String, String)> = None;
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(key) = unity_version_sort_key(&name) else {
                continue;
            };
            if (key.0, key.1) < MIN_UNITY {
                continue;
            }
            let executable = unity_editor_executable(&entry.path());
            if !is_file(&executable) {
                continue;
            }
            if best
                .as_ref()
                .map(|(current, _, _)| key > *current)
                .unwrap_or(true)
            {
                best = Some((key, name, path_string(&executable)));
            }
        }
    }
    best.map(|(_, version, executable)| (version, executable))
}

fn unity_version_sort_key(name: &str) -> Option<(u64, u64, u64)> {
    let mut parts = name.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next()?.parse().ok()?;
    let digits: String = parts
        .next()
        .unwrap_or("0")
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect();
    Some((major, minor, digits.parse().unwrap_or(0)))
}

fn find_unity_editor_in(roots: &[PathBuf], version: &str) -> Option<String> {
    for root in roots {
        let executable = unity_editor_executable(&root.join(version));
        if is_file(&executable) {
            return Some(path_string(&executable));
        }
    }
    None
}

fn unity_editor_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for dir in unity_hub_config_dirs() {
        let Ok(contents) = fs::read_to_string(dir.join("secondaryInstallPath.json")) else {
            continue;
        };
        let Ok(serde_json::Value::String(path)) = serde_json::from_str(&contents) else {
            continue;
        };
        if !path.is_empty() {
            roots.push(PathBuf::from(path));
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(home) = home_dir() {
        roots.push(home.join("Unity").join("Hub").join("Editor"));
    }
    #[cfg(target_os = "macos")]
    roots.push(PathBuf::from("/Applications/Unity/Hub/Editor"));
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("C:\\Program Files"));
        roots.push(base.join("Unity").join("Hub").join("Editor"));
    }
    roots
}

fn unity_editor_executable(version_dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        version_dir.join("Editor").join("Unity.exe")
    }
    #[cfg(target_os = "macos")]
    {
        version_dir
            .join("Unity.app")
            .join("Contents")
            .join("MacOS")
            .join("Unity")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        version_dir.join("Editor").join("Unity")
    }
}

pub fn launch_unity(executable: &str, project: &str) -> std::io::Result<()> {
    let mut command = Command::new(executable);
    command
        .args(["-projectPath", project])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    no_window(&mut command);
    command.spawn().map(|_| ())
}

pub fn find_unity_hub() -> Option<String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(path_env) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path_env) {
            candidates.push(directory.join(if cfg!(windows) {
                "Unity Hub.exe"
            } else {
                "unityhub"
            }));
        }
    }
    #[cfg(target_os = "linux")]
    candidates.push(PathBuf::from("/opt/unityhub/unityhub"));
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("C:\\Program Files"));
        candidates.push(base.join("Unity Hub").join("Unity Hub.exe"));
    }
    #[cfg(target_os = "macos")]
    candidates.push(PathBuf::from(
        "/Applications/Unity Hub.app/Contents/MacOS/Unity Hub",
    ));
    candidates
        .into_iter()
        .find(|candidate| is_file(candidate))
        .map(|candidate| path_string(&candidate))
}

pub fn launch_unity_hub(executable: &str, project: &str) -> std::io::Result<()> {
    let mut command = Command::new(executable);
    command
        .args(["--", "--projectPath", project])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    no_window(&mut command);
    command.spawn().map(|_| ())
}

pub fn execute_unity(
    installation: &UnityInstallationPlan,
    progress: ProgressSink<'_>,
) -> Result<UnityExecutionResult> {
    let step = |progress: ProgressSink<'_>, message: &str, number: u8| -> Result<()> {
        progress(&ProgressUpdate::of(message, number, UNITY_STEP_COUNT))
            .map_err(|_| progress_write_failed())
    };
    let mut warnings: Vec<String> = Vec::new();
    let validate = |installation: &UnityInstallationPlan| -> Result<()> {
        match installation.mode {
            ProjectMode::Existing => validate_unity_project(&installation.project_path).map(|_| ()),
            ProjectMode::New => validate_project(ProjectMode::New, &installation.project_path),
        }
    };
    step(progress, "Preparing project", 1)?;
    validate(installation)?;

    step(progress, "Downloading Ziva plugin", 2)?;
    let plugin_archive = temp_path("ziva-installer-unity-plugin", ".zip");
    let _plugin_archive_guard = FileGuard(plugin_archive.clone());
    let digest = http::download_file::<Sha256>(
        &installation.plugin.download_url,
        &plugin_archive,
        "Downloading Ziva plugin",
        2,
        UNITY_STEP_COUNT,
        progress,
        None,
    )?;
    compare_digest(
        &digest,
        &installation.plugin.checksum,
        "PLUGIN_CHECKSUM_MISMATCH",
    )?;
    let payload_root = unity_payload_root(&plugin_archive, &installation.plugin.version)?;
    validate(installation)?;

    step(progress, "Installing Ziva plugin", 3)?;
    let project = Path::new(&installation.project_path);
    let created_root = installation.mode == ProjectMode::New && !path_exists(project);
    if installation.mode == ProjectMode::New {
        if let Err(error) = create_unity_project(project, &installation.editor_version) {
            rollback_new_unity_project(project, &installation.editor_version, created_root);
            return Err(error);
        }
    }
    if let Err(error) = replace_unity_packages_transactionally(
        Path::new(&installation.packages_dir),
        &plugin_archive,
        &payload_root,
        &installation.project_path,
    ) {
        if installation.mode == ProjectMode::New {
            rollback_new_unity_project(project, &installation.editor_version, created_root);
        }
        return Err(error);
    }
    if let Some(warning) = remove_macos_quarantine(Path::new(&installation.packages_dir)) {
        warnings.push(warning);
    }

    if step(progress, "Complete", 4).is_err() {
        warnings.push("Progress output failed after installation completed".to_string());
    }
    Ok(UnityExecutionResult {
        status: ExecutionStatus::Success,
        installation_completed: true,
        plan: installation.clone(),
        warnings,
    })
}

pub fn unity_platform_suffix() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok("linux-x64"),
        ("windows", "x86_64") => Ok("windows-x64"),
        ("macos", _) => Ok("macos"),
        _ => Err(InstallerError::validation(
            "PLATFORM_UNSUPPORTED",
            "Ziva for Unity is not available for this platform yet",
        )),
    }
}

fn resolve_unity_plugin(selector: VersionSelector) -> Result<ArtifactPlan> {
    let api_url = match selector {
        VersionSelector::Latest => UNITY_PLUGIN_API.to_string(),
        VersionSelector::Exact(version) => {
            format!("https://api.github.com/repos/{UNITY_PLUGIN_REPO}/releases/tags/v{version}")
        }
    };
    let release = fetch_release(&api_url, "RELEASE_RESOLUTION_FAILED")?;
    if release.draft || release.prerelease {
        return Err(InstallerError::operational(
            "PLUGIN_VERSION_NOT_FOUND",
            "plugin release is not a stable published release",
        ));
    }
    let suffix = unity_platform_suffix()?;
    let asset_name = format!("ziva-unity-{}-{suffix}.zip", release.tag_name);
    let asset = find_asset(&release.assets, &asset_name).ok_or_else(|| {
        InstallerError::operational(
            "PLUGIN_ASSET_NOT_FOUND",
            "plugin release has no asset for this platform",
        )
    })?;
    let digest = asset_sha256_digest(asset)?;
    Ok(ArtifactPlan {
        version: release.tag_name,
        asset: asset_name,
        download_url: asset.browser_download_url.clone(),
        checksum: digest,
    })
}

pub fn parse_unity_editor_version(contents: &str) -> Option<(u64, u64, String)> {
    for raw in contents.lines() {
        let line = raw.trim();
        let Some(value) = line.strip_prefix("m_EditorVersion:") else {
            continue;
        };
        let value = value.trim();
        let mut parts = value.split('.');
        let major: u64 = parts.next()?.parse().ok()?;
        let minor: u64 = parts.next()?.parse().ok()?;
        return Some((major, minor, value.to_string()));
    }
    None
}

pub fn unity_project_valid(project_path: &str) -> bool {
    let project = Path::new(project_path);
    if !is_file(&project.join("Packages").join("manifest.json")) {
        return false;
    }
    let Ok(contents) =
        fs::read_to_string(project.join("ProjectSettings").join("ProjectVersion.txt"))
    else {
        return false;
    };
    parse_unity_editor_version(&contents)
        .is_some_and(|(major, minor, _)| (major, minor) >= MIN_UNITY)
}

fn validate_unity_project(project_path: &str) -> Result<String> {
    let project = Path::new(project_path);
    if !is_file(&project.join("Packages").join("manifest.json")) {
        return Err(InstallerError::validation(
            "PROJECT_NOT_FOUND",
            "project path does not contain Packages/manifest.json",
        ));
    }
    let version_file = project.join("ProjectSettings").join("ProjectVersion.txt");
    let contents = fs::read_to_string(&version_file).map_err(|_| {
        InstallerError::validation(
            "UNITY_VERSION_UNREADABLE",
            "could not read ProjectSettings/ProjectVersion.txt",
        )
    })?;
    let (major, minor, version) = parse_unity_editor_version(&contents).ok_or_else(|| {
        InstallerError::validation(
            "UNITY_VERSION_UNREADABLE",
            "ProjectSettings/ProjectVersion.txt has no m_EditorVersion",
        )
    })?;
    if (major, minor) < MIN_UNITY {
        return Err(InstallerError::validation(
            "UNITY_VERSION_UNSUPPORTED",
            format!("Unity 6000.4 or later is required (this project uses {version})"),
        ));
    }
    if is_unity_project_open(project_path) {
        return Err(InstallerError::validation(
            "PROJECT_IN_USE",
            "the target project is open in Unity; close the editor before installing Ziva",
        ));
    }
    Ok(version)
}

fn is_unity_project_open(project: &str) -> bool {
    let lockfile = Path::new(project).join("Temp").join("UnityLockfile");
    if !is_file(&lockfile) {
        return false;
    }
    #[cfg(windows)]
    {
        windows_path_locked(&lockfile)
    }
    #[cfg(not(windows))]
    {
        unity_editor_running_for(project)
    }
}

#[cfg(not(windows))]
fn unity_editor_running_for(project: &str) -> bool {
    let argv: Vec<String> = vec!["ps".into(), "-axo".into(), "comm=,command=".into()];
    if let Some(output) = run_capture(&argv, PROCESS_TIMEOUT, 16 * 1024 * 1024) {
        for line in output.stdout.lines() {
            if line_reports_unity_editor(line, project) {
                return true;
            }
        }
    }
    let argv: Vec<String> = vec![
        "lsof".into(),
        "-a".into(),
        "-d".into(),
        "cwd".into(),
        "-c".into(),
        "Unity".into(),
        "-Fcn".into(),
    ];
    if let Some(output) = run_capture(&argv, PROCESS_TIMEOUT, 4 * 1024 * 1024) {
        let mut command_is_editor = false;
        for line in output.stdout.lines() {
            if let Some(name) = line.strip_prefix('c') {
                command_is_editor = name == "Unity";
            } else if let Some(path) = line.strip_prefix('n') {
                if command_is_editor && path == project {
                    return true;
                }
            }
        }
    }
    false
}

pub fn registered_unity_projects() -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let push = |paths: &mut Vec<String>, path: String| {
        if !paths.contains(&path) {
            paths.push(path);
        }
    };
    if let Some(prefs) = unity_editor_prefs_path() {
        if let Ok(contents) = fs::read_to_string(prefs) {
            for path in unity_prefs_recent_paths(&contents) {
                push(&mut paths, path);
            }
        }
    }
    for registry in unity_hub_projects_paths() {
        let Ok(contents) = fs::read_to_string(registry) else {
            continue;
        };
        for path in unity_hub_recent_paths(&contents) {
            push(&mut paths, path);
        }
    }
    paths.retain(|path| is_file(&Path::new(path).join("Packages").join("manifest.json")));
    paths
}

fn unity_editor_prefs_path() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        Some(home_dir()?.join(".config").join("unity3d").join("prefs"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn unity_hub_projects_paths() -> Vec<PathBuf> {
    unity_hub_config_dirs()
        .into_iter()
        .map(|dir| dir.join("projects-v1.json"))
        .collect()
}

fn unity_hub_config_dirs() -> Vec<PathBuf> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    #[cfg(target_os = "linux")]
    {
        vec![
            home.join(".config").join("UnityHub"),
            home.join(".config").join("unityhub"),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or(home);
        vec![base.join("UnityHub")]
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        vec![home
            .join("Library")
            .join("Application Support")
            .join("UnityHub")]
    }
}

pub fn unity_prefs_recent_paths(contents: &str) -> Vec<String> {
    let mut entries: Vec<(u64, String)> = Vec::new();
    for raw in contents.lines() {
        let Some(rest) = raw
            .trim()
            .strip_prefix("<pref name=\"RecentlyUsedProjectPaths-")
        else {
            continue;
        };
        let Some((index, rest)) = rest.split_once('"') else {
            continue;
        };
        let Ok(index) = index.parse::<u64>() else {
            continue;
        };
        let Some((_, value)) = rest.split_once('>') else {
            continue;
        };
        let Some(value) = value.split('<').next() else {
            continue;
        };
        let Some(decoded) = base64_decode(value.trim()) else {
            continue;
        };
        let Ok(path) = String::from_utf8(decoded) else {
            continue;
        };
        entries.push((index, path));
    }
    entries.sort_by_key(|(index, _)| *index);
    entries.into_iter().map(|(_, path)| path).collect()
}

pub fn unity_hub_recent_paths(contents: &str) -> Vec<String> {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(contents) else {
        return Vec::new();
    };
    let Some(data) = root.get("data").and_then(|value| value.as_object()) else {
        return Vec::new();
    };
    let mut entries: Vec<(i64, String)> = data
        .iter()
        .map(|(key, entry)| {
            let path = entry
                .get("path")
                .and_then(|value| value.as_str())
                .unwrap_or(key)
                .to_string();
            let modified = entry
                .get("lastModified")
                .and_then(|value| value.as_i64())
                .unwrap_or(0);
            (modified, path)
        })
        .collect();
    entries.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    entries.into_iter().map(|(_, path)| path).collect()
}

fn base64_decode(value: &str) -> Option<Vec<u8>> {
    fn sextet(byte: u8) -> Option<u32> {
        match byte {
            b'A'..=b'Z' => Some((byte - b'A') as u32),
            b'a'..=b'z' => Some((byte - b'a') as u32 + 26),
            b'0'..=b'9' => Some((byte - b'0') as u32 + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut bytes = value.as_bytes();
    while let Some((&b'=', rest)) = bytes.split_last() {
        bytes = rest;
    }
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in bytes {
        buffer = (buffer << 6) | sextet(byte)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

const UNITY_DEFAULT_MANIFEST: &str = r#"{
  "dependencies": {
    "com.unity.multiplayer.center": "1.0.1",
    "com.unity.modules.accessibility": "1.0.0",
    "com.unity.modules.adaptiveperformance": "1.0.0",
    "com.unity.modules.ai": "1.0.0",
    "com.unity.modules.androidjni": "1.0.0",
    "com.unity.modules.animation": "1.0.0",
    "com.unity.modules.assetbundle": "1.0.0",
    "com.unity.modules.audio": "1.0.0",
    "com.unity.modules.cloth": "1.0.0",
    "com.unity.modules.director": "1.0.0",
    "com.unity.modules.imageconversion": "1.0.0",
    "com.unity.modules.imgui": "1.0.0",
    "com.unity.modules.jsonserialize": "1.0.0",
    "com.unity.modules.particlesystem": "1.0.0",
    "com.unity.modules.physics": "1.0.0",
    "com.unity.modules.physics2d": "1.0.0",
    "com.unity.modules.screencapture": "1.0.0",
    "com.unity.modules.terrain": "1.0.0",
    "com.unity.modules.terrainphysics": "1.0.0",
    "com.unity.modules.tilemap": "1.0.0",
    "com.unity.modules.ui": "1.0.0",
    "com.unity.modules.uielements": "1.0.0",
    "com.unity.modules.umbra": "1.0.0",
    "com.unity.modules.unityanalytics": "1.0.0",
    "com.unity.modules.unitywebrequest": "1.0.0",
    "com.unity.modules.unitywebrequestassetbundle": "1.0.0",
    "com.unity.modules.unitywebrequestaudio": "1.0.0",
    "com.unity.modules.unitywebrequesttexture": "1.0.0",
    "com.unity.modules.unitywebrequestwww": "1.0.0",
    "com.unity.modules.vectorgraphics": "1.0.0",
    "com.unity.modules.vehicles": "1.0.0",
    "com.unity.modules.video": "1.0.0",
    "com.unity.modules.vr": "1.0.0",
    "com.unity.modules.wind": "1.0.0",
    "com.unity.modules.xr": "1.0.0"
  }
}
"#;

fn unity_project_version_pin(editor_version: &str) -> String {
    format!("m_EditorVersion: {editor_version}\n")
}

fn create_unity_project(path: &Path, editor_version: &str) -> Result<()> {
    let failed = |message: &str| InstallerError::operational("PROJECT_CREATE_FAILED", message);
    for directory in ["Assets", "Packages", "ProjectSettings"] {
        fs::create_dir_all(path.join(directory))
            .map_err(|_| failed("could not create project directories"))?;
    }
    let write_new = |target: &Path, contents: &str| -> Result<()> {
        use std::io::Write as _;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)
            .map_err(|_| {
                failed("could not create project files without replacing existing ones")
            })?;
        file.write_all(contents.as_bytes())
            .map_err(|_| failed("could not write project files"))
    };
    write_new(
        &path.join("Packages").join("manifest.json"),
        UNITY_DEFAULT_MANIFEST,
    )?;
    write_new(
        &path.join("ProjectSettings").join("ProjectVersion.txt"),
        &unity_project_version_pin(editor_version),
    )
}

fn rollback_new_unity_project(path: &Path, editor_version: &str, remove_root: bool) {
    let manifest = path.join("Packages").join("manifest.json");
    if fs::read_to_string(&manifest)
        .map(|contents| contents == UNITY_DEFAULT_MANIFEST)
        .unwrap_or(false)
    {
        let _ = fs::remove_file(&manifest);
    }
    let pin = path.join("ProjectSettings").join("ProjectVersion.txt");
    if fs::read_to_string(&pin)
        .map(|contents| contents == unity_project_version_pin(editor_version))
        .unwrap_or(false)
    {
        let _ = fs::remove_file(&pin);
    }
    for directory in ["Assets", "Packages", "ProjectSettings"] {
        let child = path.join(directory);
        if is_dir(&child) && dir_empty(&child) {
            let _ = fs::remove_dir(&child);
        }
    }
    if remove_root && is_dir(path) && dir_empty(path) {
        let _ = fs::remove_dir(path);
    }
}

fn unity_payload_root(archive_path: &Path, version_tag: &str) -> Result<String> {
    archive::validate_zip(archive_path, archive::Limits::default())?;
    let root = format!("ziva-unity-{version_tag}");
    let prefix = format!("{root}/");
    let names = archive::zip_entry_names(archive_path)?;
    if names.is_empty()
        || !names
            .iter()
            .all(|name| name == &root || name.starts_with(&prefix))
    {
        return Err(InstallerError::operational(
            "PLUGIN_ARCHIVE_INVALID",
            "archive does not contain a single ziva-unity payload root",
        ));
    }
    let marker = format!("{prefix}com.ziva.agent/package.json");
    if !names.iter().any(|name| name == &marker) {
        return Err(InstallerError::operational(
            "PLUGIN_ARCHIVE_INVALID",
            "archive payload has no com.ziva.agent package",
        ));
    }
    Ok(root)
}

fn replace_unity_packages_transactionally(
    packages: &Path,
    archive_path: &Path,
    payload_root: &str,
    project_path: &str,
) -> Result<()> {
    let failed = |message: &str| InstallerError::operational("PACKAGE_INSTALL_FAILED", message);
    let metadata = fs::symlink_metadata(packages)
        .map_err(|_| failed("could not inspect Packages directory"))?;
    if metadata.file_type().is_symlink() {
        return Err(InstallerError::validation(
            "PROJECT_DESTINATION_INVALID",
            "project Packages directory must not be a symbolic link",
        ));
    }
    recover_interrupted_unity_swap(packages)?;

    let stage = unique_child(packages, ".ziva-stage-").map_err(|_| failed("could not stage"))?;
    let _stage_guard = TreeGuard(stage.clone());
    let extracted = stage.join("extracted");
    archive::extract_zip(archive_path, &extracted)?;
    let payload = extracted.join(payload_root);
    let mut names: Vec<String> = Vec::new();
    let entries = fs::read_dir(&payload).map_err(|_| failed("could not read staged payload"))?;
    for entry in entries.flatten() {
        if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            names.push(entry.file_name().to_string_lossy().to_string());
        }
    }
    names.sort();
    if !names.iter().any(|name| name == "com.ziva.agent") {
        return Err(InstallerError::operational(
            "PLUGIN_ARCHIVE_INVALID",
            "staged payload has no com.ziva.agent package",
        ));
    }
    if is_unity_project_open(project_path) {
        return Err(InstallerError::validation(
            "PROJECT_IN_USE",
            "the target project opened in Unity during installation; close it and retry",
        ));
    }

    let backup = unique_child(packages, ".ziva-backup-").map_err(|_| failed("could not stage"))?;
    let mut swapped: Vec<String> = Vec::new();
    let mut failure: Option<&'static str> = None;
    for name in &names {
        let target = packages.join(name);
        if path_exists(&target) && fs::rename(&target, backup.join(name)).is_err() {
            failure = Some("could not preserve a previous package");
            break;
        }
        if fs::rename(payload.join(name), &target).is_err() {
            failure = Some("could not install a package");
            break;
        }
        swapped.push(name.clone());
    }
    let Some(message) = failure else {
        let _ = fs::remove_dir_all(&backup);
        return Ok(());
    };

    let mut rollback_failed = false;
    for name in swapped.iter().rev() {
        let target = packages.join(name);
        if fs::rename(&target, payload.join(name)).is_err() && fs::remove_dir_all(&target).is_err()
        {
            rollback_failed = true;
        }
    }
    for name in &names {
        let saved = backup.join(name);
        if path_exists(&saved) && fs::rename(&saved, packages.join(name)).is_err() {
            rollback_failed = true;
        }
    }
    if rollback_failed {
        return Err(InstallerError::operational(
            "PACKAGE_ROLLBACK_FAILED",
            "package swap and rollback both failed; backup was retained",
        ));
    }
    let _ = fs::remove_dir_all(&backup);
    Err(InstallerError::operational("PACKAGE_SWAP_FAILED", message))
}

fn recover_interrupted_unity_swap(packages: &Path) -> Result<()> {
    let entries = fs::read_dir(packages).map_err(|_| {
        InstallerError::operational(
            "PACKAGE_RECOVERY_FAILED",
            "could not inspect transaction backups",
        )
    })?;
    let mut stale: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(".ziva-backup-") || name.starts_with(".ziva-stage-") {
            stale.push(entry.path());
        }
    }
    for path in stale {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.starts_with(".ziva-backup-") {
            if let Ok(children) = fs::read_dir(&path) {
                for child in children.flatten() {
                    let target = packages.join(child.file_name());
                    if !path_exists(&target) {
                        fs::rename(child.path(), &target).map_err(|_| {
                            InstallerError::operational(
                                "PACKAGE_RECOVERY_FAILED",
                                "could not restore interrupted installation",
                            )
                        })?;
                    }
                }
            }
        }
        let _ = fs::remove_dir_all(&path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unity_zip(dir: &Path, root: &str, packages: &[&str]) -> PathBuf {
        use std::io::Write as _;
        let path = dir.join(format!("{root}.zip"));
        let file = fs::File::create(&path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for package in packages {
            writer
                .start_file(format!("{root}/{package}/package.json"), options)
                .unwrap();
            writer
                .write_all(format!("{{\"name\":\"{package}\"}}").as_bytes())
                .unwrap();
        }
        writer.finish().unwrap();
        path
    }

    fn unity_project(dir: &Path, editor_version: &str) -> PathBuf {
        let project = dir.join("game");
        fs::create_dir_all(project.join("Packages")).unwrap();
        fs::write(project.join("Packages").join("manifest.json"), "{}").unwrap();
        fs::create_dir_all(project.join("ProjectSettings")).unwrap();
        fs::write(
            project.join("ProjectSettings").join("ProjectVersion.txt"),
            format!(
                "m_EditorVersion: {editor_version}\nm_EditorVersionWithRevision: {editor_version} (9c6b1e4051f6)\n"
            ),
        )
        .unwrap();
        project
    }

    #[test]
    fn unity_editor_versions_parse_from_project_version_txt() {
        let contents =
            "m_EditorVersion: 6000.4.7f1\nm_EditorVersionWithRevision: 6000.4.7f1 (9c6b1e4051f6)\n";
        assert_eq!(
            parse_unity_editor_version(contents),
            Some((6000, 4, "6000.4.7f1".to_string()))
        );
        assert_eq!(
            parse_unity_editor_version("m_EditorVersion: 2022.3.10f1"),
            Some((2022, 3, "2022.3.10f1".to_string()))
        );
        assert_eq!(parse_unity_editor_version("nothing here"), None);
        assert_eq!(parse_unity_editor_version("m_EditorVersion: banana"), None);
    }

    #[test]
    fn unity_projects_below_the_floor_are_rejected_with_their_version() {
        let tmp = tempfile::tempdir().unwrap();
        let project = unity_project(tmp.path(), "2022.3.10f1");
        let failure = validate_unity_project(&path_string(&project)).unwrap_err();
        assert_eq!(failure.code, "UNITY_VERSION_UNSUPPORTED");
        assert!(
            failure.message.contains("2022.3.10f1"),
            "the message must name the project's version: {}",
            failure.message
        );

        let supported = unity_project(&tmp.path().join("ok"), "6000.4.7f1");
        assert_eq!(
            validate_unity_project(&path_string(&supported)).unwrap(),
            "6000.4.7f1"
        );
        let failure =
            validate_unity_project(&path_string(&tmp.path().join("missing"))).unwrap_err();
        assert_eq!(failure.code, "PROJECT_NOT_FOUND");
    }

    #[test]
    fn a_stale_unity_lockfile_does_not_block_the_install() {
        let tmp = tempfile::tempdir().unwrap();
        let project = unity_project(tmp.path(), "6000.4.7f1");
        fs::create_dir_all(project.join("Temp")).unwrap();
        fs::write(project.join("Temp").join("UnityLockfile"), "").unwrap();
        assert!(!is_unity_project_open(&path_string(&project)));
        assert!(validate_unity_project(&path_string(&project)).is_ok());
    }

    #[test]
    fn unity_payload_roots_must_be_single_and_versioned() {
        let tmp = tempfile::tempdir().unwrap();
        let good = unity_zip(
            tmp.path(),
            "ziva-unity-v0.1.0",
            &["com.ziva.agent", "dev.voltstro.unitywebbrowser"],
        );
        assert_eq!(
            unity_payload_root(&good, "v0.1.0").unwrap(),
            "ziva-unity-v0.1.0"
        );
        assert_eq!(
            unity_payload_root(&good, "v0.2.0").unwrap_err().code,
            "PLUGIN_ARCHIVE_INVALID"
        );
        let no_agent = unity_zip(
            tmp.path(),
            "ziva-unity-v0.3.0",
            &["dev.voltstro.unitywebbrowser"],
        );
        assert_eq!(
            unity_payload_root(&no_agent, "v0.3.0").unwrap_err().code,
            "PLUGIN_ARCHIVE_INVALID"
        );
    }

    #[test]
    fn unity_package_swaps_replace_the_shipped_set_and_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let project = unity_project(tmp.path(), "6000.4.7f1");
        let packages = project.join("Packages");
        fs::create_dir_all(packages.join("com.ziva.agent")).unwrap();
        fs::write(packages.join("com.ziva.agent").join("old.txt"), "old").unwrap();
        fs::create_dir_all(packages.join("com.user.tools")).unwrap();
        fs::write(packages.join("com.user.tools").join("keep.txt"), "keep").unwrap();

        let archive = unity_zip(
            tmp.path(),
            "ziva-unity-v0.1.0",
            &["com.ziva.agent", "dev.voltstro.unitywebbrowser"],
        );
        replace_unity_packages_transactionally(
            &packages,
            &archive,
            "ziva-unity-v0.1.0",
            &path_string(&project),
        )
        .unwrap();

        assert!(packages
            .join("com.ziva.agent")
            .join("package.json")
            .is_file());
        assert!(
            !packages.join("com.ziva.agent").join("old.txt").exists(),
            "the previous install must be replaced, not merged"
        );
        assert!(packages
            .join("dev.voltstro.unitywebbrowser")
            .join("package.json")
            .is_file());
        assert!(packages.join("com.user.tools").join("keep.txt").is_file());
        assert!(packages.join("manifest.json").is_file());
        let leftovers: Vec<String> = fs::read_dir(&packages)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with(".ziva-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "stage/backup leftovers: {leftovers:?}"
        );
    }

    #[test]
    fn an_interrupted_unity_swap_is_restored_before_the_next_install() {
        let tmp = tempfile::tempdir().unwrap();
        let project = unity_project(tmp.path(), "6000.4.7f1");
        let packages = project.join("Packages");
        let backup = packages.join(".ziva-backup-dead");
        fs::create_dir_all(backup.join("com.ziva.agent")).unwrap();
        fs::write(backup.join("com.ziva.agent").join("previous.txt"), "v0").unwrap();
        fs::create_dir_all(packages.join(".ziva-stage-dead")).unwrap();

        recover_interrupted_unity_swap(&packages).unwrap();
        assert!(
            packages
                .join("com.ziva.agent")
                .join("previous.txt")
                .is_file(),
            "the displaced package must be restored"
        );
        assert!(!packages.join(".ziva-backup-dead").exists());
        assert!(!packages.join(".ziva-stage-dead").exists());
    }

    #[test]
    fn unity_prefs_recents_decode_in_mru_order() {
        let prefs = "<unity_prefs version_major=\"1\" version_minor=\"1\">\n\
            \t<pref name=\"ziva/dock/engine_reattach\" type=\"string\">dHJ1ZQ==</pref>\n\
            \t<pref name=\"RecentlyUsedProjectPaths-1\" type=\"string\">L2hvbWUvZGV2L29sZGVy</pref>\n\
            \t<pref name=\"RecentlyUsedProjectPaths-0\" type=\"string\">L2hvbWUvZGV2L25ld2VzdA==</pref>\n\
            \t<pref name=\"RecentlyUsedProjectPaths-2\" type=\"string\">not base64!</pref>\n\
            </unity_prefs>";
        assert_eq!(
            unity_prefs_recent_paths(prefs),
            vec![
                "/home/dev/newest".to_string(),
                "/home/dev/older".to_string()
            ]
        );
    }

    #[test]
    fn unity_hub_registry_orders_by_last_modified() {
        let registry = serde_json::json!({
            "schema_version": "v1",
            "data": {
                "/games/older": { "title": "Older", "lastModified": 1_700_000_000_000i64 },
                "/games/newer": { "path": "/games/newer", "lastModified": 1_800_000_000_000i64 },
            }
        })
        .to_string();
        assert_eq!(
            unity_hub_recent_paths(&registry),
            vec!["/games/newer".to_string(), "/games/older".to_string()]
        );
        assert!(unity_hub_recent_paths("{\"something\":1}").is_empty());
        assert!(unity_hub_recent_paths("not json").is_empty());
    }

    #[test]
    fn engine_detection_requires_exactly_one_project_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let godot = tmp.path().join("godot-game");
        fs::create_dir_all(&godot).unwrap();
        fs::write(godot.join("project.godot"), "config_version=5").unwrap();
        assert_eq!(
            detect_project_engine(&path_string(&godot)).unwrap(),
            EngineKind::Godot
        );

        let unity = unity_project(&tmp.path().join("u"), "6000.4.7f1");
        assert_eq!(
            detect_project_engine(&path_string(&unity)).unwrap(),
            EngineKind::Unity
        );

        fs::write(unity.join("project.godot"), "config_version=5").unwrap();
        assert_eq!(
            detect_project_engine(&path_string(&unity))
                .unwrap_err()
                .code,
            "ENGINE_AMBIGUOUS"
        );

        let empty = tmp.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        let failure = detect_project_engine(&path_string(&empty)).unwrap_err();
        assert_eq!(failure.code, "PROJECT_NOT_FOUND");
        assert!(
            failure.message.contains("project.godot")
                && failure.message.contains("Packages/manifest.json"),
            "the error must name both markers: {}",
            failure.message
        );
    }

    #[test]
    fn unity_editors_match_only_the_exact_project_version() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("editors");
        let installed = unity_editor_executable(&root.join("6000.4.7f1"));
        fs::create_dir_all(installed.parent().unwrap()).unwrap();
        fs::write(&installed, "").unwrap();

        let roots = vec![root];
        assert_eq!(
            find_unity_editor_in(&roots, "6000.4.7f1"),
            Some(path_string(&installed))
        );
        assert_eq!(find_unity_editor_in(&roots, "6000.4.8f1"), None);
    }

    #[test]
    fn new_unity_projects_pin_the_newest_installed_editor_above_the_floor() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("editors");
        for version in ["2022.3.10f1", "6000.4.7f1", "6000.4.10f2"] {
            let executable = unity_editor_executable(&root.join(version));
            fs::create_dir_all(executable.parent().unwrap()).unwrap();
            fs::write(&executable, "").unwrap();
        }
        let (version, executable) = newest_installed_unity_editor_in(std::slice::from_ref(&root))
            .expect("an editor must be found");
        assert_eq!(version, "6000.4.10f2");
        assert!(executable.contains("6000.4.10f2"));

        let old_root = tmp.path().join("old");
        let executable = unity_editor_executable(&old_root.join("2022.3.10f1"));
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        fs::write(&executable, "").unwrap();
        assert!(newest_installed_unity_editor_in(&[old_root]).is_none());
    }

    #[test]
    fn creating_a_unity_project_writes_the_pin_and_manifest_and_rolls_back_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("My New Game");
        create_unity_project(&project, "6000.4.7f1").unwrap();
        assert!(project.join("Assets").is_dir());
        assert_eq!(
            fs::read_to_string(project.join("Packages").join("manifest.json")).unwrap(),
            UNITY_DEFAULT_MANIFEST
        );
        assert_eq!(
            validate_unity_project(&path_string(&project)).unwrap(),
            "6000.4.7f1"
        );
        assert_eq!(
            create_unity_project(&project, "6000.4.7f1")
                .unwrap_err()
                .code,
            "PROJECT_CREATE_FAILED"
        );

        rollback_new_unity_project(&project, "6000.4.7f1", true);
        assert!(
            !project.exists(),
            "an untouched rollback removes everything"
        );

        let kept = tmp.path().join("kept");
        create_unity_project(&kept, "6000.4.7f1").unwrap();
        fs::write(
            kept.join("Packages").join("manifest.json"),
            "{\"edited\":1}",
        )
        .unwrap();
        rollback_new_unity_project(&kept, "6000.4.7f1", true);
        assert!(kept.join("Packages").join("manifest.json").is_file());
    }
}
