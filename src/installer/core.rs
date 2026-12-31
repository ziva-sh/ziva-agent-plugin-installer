use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Sha256, Sha512};

use super::archive;
use super::godot_projects::{register_godot_project, register_ziva_extension, LEGACY_ADDON_DIRS};
use super::http;
use super::types::*;

const MIN_GODOT: Version = Version {
    major: 4,
    minor: 2,
    patch: 0,
};
const PLUGIN_REPO: &str = "ziva-sh/ziva-agent-plugin-godot";
const GODOT_RELEASES_API: &str = "https://api.github.com/repos/godotengine/godot/releases";
const GODOT_TAG_REFS_API: &str =
    "https://api.github.com/repos/godotengine/godot/git/matching-refs/tags";
const PLUGIN_RELEASES_API: &str =
    "https://api.github.com/repos/ziva-sh/ziva-agent-plugin-godot/releases?per_page=100";
const PLUGIN_GODOT_VERSION: &str = "v4.2.0";
pub(super) const PROCESS_TIMEOUT: Duration = Duration::from_secs(5);
const SLOW_GODOT_PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const FILE_LOCK_PATIENCE: Duration = Duration::from_secs(15);
const PREFETCH_CANCEL_GRACE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, serde::Deserialize)]
pub(super) struct GithubAsset {
    name: String,
    pub(super) browser_download_url: String,
    digest: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub(super) struct GithubRelease {
    pub(super) tag_name: String,
    #[serde(default)]
    pub(super) draft: bool,
    #[serde(default)]
    pub(super) prerelease: bool,
    #[serde(default)]
    pub(super) assets: Vec<GithubAsset>,
}

#[derive(Debug, Clone)]
struct FoundGodot {
    version: Version,
    path: String,
    dotnet: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProjectEngine {
    major: u64,
    minor: u64,
    dotnet: bool,
}

impl ProjectEngine {
    fn supported(self) -> bool {
        (self.major, self.minor) >= (MIN_GODOT.major, MIN_GODOT.minor)
    }

    fn runs_on(self, found: &FoundGodot) -> bool {
        found.version.major == self.major
            && found.version.minor == self.minor
            && found.dotnet == self.dotnet
    }
}

pub fn plan(
    request: &InstallRequest,
    source: &ReleaseSource,
    prefetch: Option<&PluginPrefetch>,
) -> Result<InstallationPlan> {
    let project_path = resolve_project_path(&request.project_path)?;
    validate_project(request.mode, &project_path)?;
    let project_engine = match request.mode {
        ProjectMode::Existing => read_project_engine(&project_path).filter(|e| e.supported()),
        ProjectMode::New => None,
    };
    let (plugin, godot) = std::thread::scope(|scope| {
        let godot = scope.spawn(|| {
            resolve_godot(
                request.godot_path.as_deref(),
                request.godot_version,
                request.download_godot,
                project_engine,
            )
        });
        let plugin = match prefetch.and_then(|p| p.plugin_for(request.plugin_version, source)) {
            Some(plugin) => Ok(plugin.clone()),
            None => resolve_plugin(request.plugin_version, source),
        };
        let godot = godot
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        (plugin, godot)
    });
    let plugin = plugin?;
    let godot = godot?;
    let managed = is_managed_godot(&godot);
    let project = PathBuf::from(&project_path);
    let create_entry = request.create_launch_entry && managed;
    Ok(InstallationPlan {
        engine: request.engine,
        mode: request.mode,
        project_path: project_path.clone(),
        project_name: request.project_name.clone(),
        plugin,
        godot,
        replace_addon: path_string(&project.join("addons").join("ziva_agent")),
        remove_addons: LEGACY_ADDON_DIRS
            .iter()
            .map(|dir| path_string(&project.join("addons").join(dir)))
            .collect(),
        project_file: match request.mode {
            ProjectMode::New => Some(path_string(&project.join("project.godot"))),
            ProjectMode::Existing => None,
        },
        create_launch_entry: create_entry,
        launch_entry: if create_entry {
            planned_launch_entry_path().map(|path| path_string(&path))
        } else {
            None
        },
        launch: request.launch,
    })
}

pub fn execute(
    installation: &InstallationPlan,
    progress: ProgressSink<'_>,
    prefetch: Option<PluginPrefetch>,
) -> Result<ExecutionResult> {
    let mut warnings: Vec<String> = Vec::new();
    warnings.extend(unsupported_project_warning(installation));
    report(progress, "Preparing project", 1)?;
    validate_project(installation.mode, &installation.project_path)?;

    let mut godot_prefetch = match &installation.godot {
        GodotPlan::Download(download) => godot_prefetch_for(download),
        _ => None,
    };

    report(progress, "Downloading Ziva plugin", 2)?;
    let compressed = installation.plugin.asset.ends_with(".tar.zst");
    let prefetched = match prefetch.filter(|prefetch| prefetch.plugin == installation.plugin) {
        Some(prefetch) => Some(
            prefetch
                .download
                .finish("Downloading Ziva plugin", progress)?,
        ),
        None => None,
    };
    let (plugin_archive, prefetched_digest, prefetched_decoded) = match prefetched {
        Some(download) => (download.archive, download.digest.ok(), download.decoded),
        None => (
            temp_path(
                "ziva-installer-plugin",
                if compressed { ".tar.zst" } else { ".zip" },
            ),
            None,
            None,
        ),
    };
    let _plugin_archive_guard = FileGuard(plugin_archive.clone());
    let _prefetched_decoded_guard = prefetched_decoded
        .as_ref()
        .map(|(path, _)| FileGuard(path.clone()));
    let decoded_archive = temp_path("ziva-installer-plugin", ".tar");
    let _decoded_archive_guard = FileGuard(decoded_archive.clone());
    let (digest, decoded) = match prefetched_digest {
        Some(digest) => (digest, prefetched_decoded),
        None => {
            let mut stream = compressed.then(|| archive::ZstdStream::start(&decoded_archive));
            let digest = http::download_file::<Sha256>(
                &installation.plugin.download_url,
                &plugin_archive,
                "Downloading Ziva plugin",
                2,
                STEP_COUNT,
                progress,
                stream
                    .as_mut()
                    .map(|stream| stream as &mut dyn std::io::Write),
            )?;
            let decoded = stream.map(|stream| (decoded_archive.clone(), stream.finish()));
            (digest, decoded)
        }
    };
    compare_digest(
        &digest,
        &installation.plugin.checksum,
        "PLUGIN_CHECKSUM_MISMATCH",
    )?;
    let plugin_archive = match decoded {
        Some((path, decoded)) => {
            decoded?;
            path
        }
        None => plugin_archive,
    };
    let (validated_archive, payload_prefix) = validate_addon_archive(&plugin_archive)?;
    validate_project(installation.mode, &installation.project_path)?;

    let project_path = Path::new(&installation.project_path);
    report(progress, "Installing Ziva plugin", 3)?;
    let new_project = match installation.mode {
        ProjectMode::New => Some(NewProject::create(
            project_path,
            installation.project_name.as_deref(),
            validated_archive.names(),
            payload_prefix,
        )?),
        ProjectMode::Existing => None,
    };
    replace_addon_transactionally(
        project_path,
        &validated_archive,
        payload_prefix,
        &installation.remove_addons,
        &mut warnings,
    )?;
    if let Some(warning) = remove_macos_quarantine(Path::new(&installation.replace_addon)) {
        warnings.push(warning);
    }

    let godot_executable = match &installation.godot {
        GodotPlan::Reuse { path, .. } => Some(path.clone()),
        GodotPlan::Missing => None,
        GodotPlan::Download(download) => {
            report(
                progress,
                format!("Downloading Godot to {}", download.destination),
                4,
            )?;
            install_managed_godot(download, progress, godot_prefetch.take())?;
            Some(download.executable.clone())
        }
    };
    if godot_executable.is_none() {
        warnings.push("Godot was not downloaded. Install Godot to open this project.".to_string());
    }
    if let Some(new_project) = new_project {
        new_project.commit();
    }
    if let Err(error) = register_godot_project(project_path) {
        warnings.push(format!(
            "Ziva was installed, but the project could not be added to Godot's project list: {error}"
        ));
    }
    let _ = register_ziva_extension(project_path);

    if report(progress, "Finalizing installation", 5).is_err() {
        warnings.push("Progress output failed after installation completed".to_string());
    }
    if let Some(executable) = &godot_executable {
        if installation.create_launch_entry {
            if let Err(message) = create_launch_entry(executable) {
                warnings.push(format!("Godot launch entry was not created: {message}"));
            }
        }
    }

    let mut status = ExecutionStatus::Success;
    let mut code: Option<String> = None;
    if installation.launch {
        if report(progress, "Launching Godot", 6).is_err() {
            warnings.push("Progress output failed after installation completed".to_string());
        }
        match &godot_executable {
            Some(executable) => {
                if let Err(error) = launch_godot(executable, &installation.project_path) {
                    status = ExecutionStatus::PartialSuccess;
                    code = Some("LAUNCH_FAILED".to_string());
                    warnings.push(format!(
                        "Ziva was installed, but Godot could not be launched: {error}"
                    ));
                }
            }
            None => {
                status = ExecutionStatus::PartialSuccess;
                code = Some("GODOT_NOT_AVAILABLE".to_string());
            }
        }
    }
    if report(progress, "Complete", 6).is_err() {
        warnings.push("Progress output failed after installation completed".to_string());
    }
    Ok(ExecutionResult {
        status,
        code,
        installation_completed: true,
        plan: installation.clone(),
        warnings,
    })
}

fn unsupported_project_warning(installation: &InstallationPlan) -> Option<String> {
    if installation.mode != ProjectMode::Existing {
        return None;
    }
    read_project_engine(&installation.project_path).filter(|e| !e.supported())?;
    Some(format!(
        "This project uses a Godot version Ziva does not support. Open it in Godot {}.{} or later.",
        MIN_GODOT.major, MIN_GODOT.minor
    ))
}

fn report(progress: ProgressSink<'_>, message: impl Into<String>, step: u8) -> Result<()> {
    progress(&ProgressUpdate::step(message, step)).map_err(|_| progress_write_failed())
}

pub fn list_plugin_versions(api_url: Option<&str>) -> Result<Vec<String>> {
    let url = api_url
        .map(|value| value.to_string())
        .or_else(|| std::env::var("ZIVA_PLUGIN_RELEASES_API_URL").ok())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| PLUGIN_RELEASES_API.to_string());
    let body = http::http_get(&url, 16 * 1024 * 1024, "RELEASE_LIST_FAILED")?;
    let releases: Vec<GithubRelease> = serde_json::from_slice(&body).map_err(|_| {
        InstallerError::operational("RELEASE_LIST_FAILED", "release list JSON is invalid")
    })?;
    let mut versions: Vec<Version> = Vec::new();
    for release in releases {
        if release.draft || release.prerelease {
            continue;
        }
        let tag = release.tag_name.trim_start_matches('v');
        let Some(version) = Version::parse(tag) else {
            continue;
        };
        if !versions.contains(&version) {
            versions.push(version);
        }
    }
    versions.sort_by(|a, b| b.cmp(a));
    if versions.is_empty() {
        return Err(InstallerError::operational(
            "RELEASE_LIST_EMPTY",
            "GitHub returned no stable plugin releases",
        ));
    }
    Ok(versions.iter().map(|version| version.to_string()).collect())
}

fn resolve_plugin(selector: VersionSelector, source: &ReleaseSource) -> Result<ArtifactPlan> {
    let custom_source = source.latest_api_url != DEFAULT_PLUGIN_API;
    let api_url = match selector {
        VersionSelector::Latest => source.latest_api_url.clone(),
        VersionSelector::Exact(version) => {
            if custom_source {
                source.latest_api_url.clone()
            } else {
                format!("https://api.github.com/repos/{PLUGIN_REPO}/releases/tags/v{version}")
            }
        }
    };
    let release = fetch_release(&api_url, "RELEASE_RESOLUTION_FAILED")?;
    if release.draft || release.prerelease {
        return Err(InstallerError::operational(
            "PLUGIN_VERSION_NOT_FOUND",
            "plugin release is not a stable published release",
        ));
    }
    if let (VersionSelector::Exact(wanted), true) = (selector, custom_source) {
        let actual = Version::parse(release.tag_name.trim_start_matches('v')).ok_or_else(|| {
            InstallerError::operational(
                "PLUGIN_VERSION_NOT_FOUND",
                "the staging source does not contain the requested version",
            )
        })?;
        if actual != wanted {
            return Err(InstallerError::operational(
                "PLUGIN_VERSION_NOT_FOUND",
                "the staging source does not contain the requested version",
            ));
        }
    }
    let suffix = plugin_platform_suffix().ok_or_else(|| {
        InstallerError::validation("PLATFORM_UNSUPPORTED", "unsupported platform")
    })?;
    let zip_name = format!(
        "ziva-ai-agent-{}-godot-{PLUGIN_GODOT_VERSION}-{suffix}.zip",
        release.tag_name
    );
    let asset = preferred_plugin_asset(&release.assets, &zip_name).ok_or_else(|| {
        InstallerError::operational(
            "PLUGIN_ASSET_NOT_FOUND",
            "plugin release has no asset for this platform",
        )
    })?;
    let asset_name = asset.name.clone();
    let digest = asset_sha256_digest(asset)?;
    let download_url = if source.download_base_url == DEFAULT_PLUGIN_DOWNLOAD {
        asset.browser_download_url.clone()
    } else {
        format!(
            "{}/{}/{asset_name}",
            source.download_base_url.trim_end_matches('/'),
            release.tag_name
        )
    };
    Ok(ArtifactPlan {
        version: release.tag_name,
        asset: asset_name,
        download_url,
        checksum: digest,
    })
}

fn resolve_godot(
    explicit_path: Option<&str>,
    selector: Option<VersionSelector>,
    download_if_missing: bool,
    project: Option<ProjectEngine>,
) -> Result<GodotPlan> {
    if let Some(path) = explicit_path {
        let found =
            inspect_godot_while(path, &within(SLOW_GODOT_PROBE_TIMEOUT)).ok_or_else(|| {
                InstallerError::validation(
                    "GODOT_PATH_INVALID",
                    "path is not a stable compatible Godot executable",
                )
            })?;
        return Ok(reuse_plan(found));
    }
    if selector.is_none() {
        if let Some(found) = discover_godot(project) {
            return Ok(reuse_plan(found));
        }
        if !download_if_missing {
            let fallback = project.and_then(|_| discover_godot(None));
            return Ok(fallback.map_or(GodotPlan::Missing, reuse_plan));
        }
    }
    let dotnet = project.is_some_and(|engine| engine.dotnet);
    let project_patch = match (selector, project) {
        (None, Some(engine)) => newest_stable_patch(engine)?,
        _ => None,
    };
    let api_url = match project_patch.map(VersionSelector::Exact).or(selector) {
        Some(VersionSelector::Exact(version)) => {
            if version < MIN_GODOT {
                return Err(InstallerError::validation(
                    "GODOT_VERSION_UNSUPPORTED",
                    "Godot 4.2 or later is required",
                ));
            }
            format!(
                "{GODOT_RELEASES_API}/tags/{}-stable",
                godot_release_label(version)
            )
        }
        _ => format!("{GODOT_RELEASES_API}/latest"),
    };
    let release = fetch_release(&api_url, "RELEASE_RESOLUTION_FAILED")?;
    godot_download_plan(&release, dotnet)
}

fn newest_stable_patch(engine: ProjectEngine) -> Result<Option<Version>> {
    #[derive(serde::Deserialize)]
    struct GitRef {
        #[serde(rename = "ref")]
        name: String,
    }
    let url = format!("{GODOT_TAG_REFS_API}/{}.{}", engine.major, engine.minor);
    let body = http::http_get(&url, 1024 * 1024, "RELEASE_RESOLUTION_FAILED")?;
    let refs: Vec<GitRef> = serde_json::from_slice(&body).map_err(|_| {
        InstallerError::operational("RELEASE_RESOLUTION_FAILED", "tag list JSON is invalid")
    })?;
    Ok(refs
        .iter()
        .filter_map(|tag| stable_godot_version(tag.name.strip_prefix("refs/tags/")?))
        .filter(|version| version.major == engine.major && version.minor == engine.minor)
        .max())
}

fn godot_download_plan(release: &GithubRelease, dotnet: bool) -> Result<GodotPlan> {
    let version = stable_godot_version(&release.tag_name).ok_or_else(|| {
        InstallerError::operational("GODOT_RELEASE_INVALID", "release is not stable")
    })?;
    let asset_name = godot_asset_name(
        version,
        std::env::consts::OS,
        std::env::consts::ARCH,
        dotnet,
    )
    .ok_or_else(|| InstallerError::validation("PLATFORM_UNSUPPORTED", "unsupported target"))?;
    let asset = preferred_godot_asset(&release.assets, &asset_name).ok_or_else(|| {
        InstallerError::operational(
            "GODOT_ASSET_NOT_FOUND",
            "Godot release has no asset for this platform",
        )
    })?;
    let sums = find_asset(&release.assets, "SHA512-SUMS.txt").ok_or_else(|| {
        InstallerError::operational("GODOT_CHECKSUM_MISSING", "release has no SHA512-SUMS.txt")
    })?;
    let manifest = http::http_get(
        &sums.browser_download_url,
        4 * 1024 * 1024,
        "GODOT_CHECKSUM_FAILED",
    )?;
    let manifest = String::from_utf8_lossy(&manifest);
    let checksum = checksum_from_manifest(&manifest, &asset.name).ok_or_else(|| {
        InstallerError::operational(
            "GODOT_CHECKSUM_MISSING",
            "checksum manifest has no matching asset",
        )
    })?;
    let directory = if dotnet {
        format!("{version}-mono")
    } else {
        version.to_string()
    };
    let destination = managed_godot_root().join(directory);
    let executable = managed_executable(&destination);
    if let Some(found) = inspect_godot(&path_string(&executable)) {
        if found.version == version && found.dotnet == dotnet {
            return Ok(reuse_plan(found));
        }
    }
    Ok(GodotPlan::Download(GodotDownload {
        version: version.to_string(),
        asset: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        checksum_url: sums.browser_download_url.clone(),
        checksum,
        destination: path_string(&destination),
        executable: path_string(&executable),
        dotnet,
    }))
}

pub fn godot_release_label(version: Version) -> String {
    if version.patch == 0 {
        format!("{}.{}", version.major, version.minor)
    } else {
        version.to_string()
    }
}

pub fn godot_asset_name(version: Version, os: &str, arch: &str, dotnet: bool) -> Option<String> {
    let label = godot_release_label(version);
    if dotnet {
        return Some(format!(
            "Godot_v{label}-stable_mono_{}.zip",
            mono_platform(os, arch)?
        ));
    }
    let ending = match (os, arch) {
        ("macos", "x86_64") => "macos.x86_64.zip",
        ("macos", "aarch64") => "macos.arm64.zip",
        ("windows", "x86_64") => "win64.exe.zip",
        ("windows", "aarch64") => "windows_arm64.exe.zip",
        ("linux", "x86_64") => "linux.x86_64.zip",
        ("linux", "aarch64") => "linux.arm64.zip",
        _ => return None,
    };
    Some(format!("Godot_v{label}-stable_{ending}"))
}

fn mono_platform(os: &str, arch: &str) -> Option<&'static str> {
    Some(match (os, arch) {
        ("macos", "x86_64") => "macos.x86_64",
        ("macos", "aarch64") => "macos.arm64",
        ("windows", "x86_64") => "win64",
        ("windows", "aarch64") => "windows_arm64",
        ("linux", "x86_64") => "linux_x86_64",
        ("linux", "aarch64") => "linux_arm64",
        _ => return None,
    })
}

fn archived_mono_root(version: Version, os: &str, arch: &str) -> Option<String> {
    if os == "macos" {
        return Some("Godot_mono.app".to_string());
    }
    let label = godot_release_label(version);
    Some(format!(
        "Godot_v{label}-stable_mono_{}",
        mono_platform(os, arch)?
    ))
}

pub fn archived_godot_executable(
    version: Version,
    os: &str,
    arch: &str,
    dotnet: bool,
) -> Option<String> {
    let label = godot_release_label(version);
    if dotnet {
        let root = archived_mono_root(version, os, arch)?;
        return Some(match (os, arch) {
            ("macos", _) => format!("{root}/Contents/MacOS/Godot"),
            ("windows", _) => format!("{root}/{root}.exe"),
            ("linux", "x86_64") => format!("{root}/Godot_v{label}-stable_mono_linux.x86_64"),
            ("linux", "aarch64") => format!("{root}/Godot_v{label}-stable_mono_linux.arm64"),
            _ => return None,
        });
    }
    Some(match (os, arch) {
        ("macos", "x86_64") | ("macos", "aarch64") => "Godot.app/Contents/MacOS/Godot".to_string(),
        ("windows", "x86_64") => format!("Godot_v{label}-stable_win64.exe"),
        ("windows", "aarch64") => format!("Godot_v{label}-stable_windows_arm64.exe"),
        ("linux", "x86_64") => format!("Godot_v{label}-stable_linux.x86_64"),
        ("linux", "aarch64") => format!("Godot_v{label}-stable_linux.arm64"),
        _ => return None,
    })
}

fn inspect_godot(path: &str) -> Option<FoundGodot> {
    inspect_godot_while(path, &within(PROCESS_TIMEOUT))
}

fn inspect_godot_while(path: &str, keep_waiting: &dyn Fn() -> bool) -> Option<FoundGodot> {
    let argv: Vec<String> = if let Some(app) = path.strip_prefix("flatpak:") {
        vec![
            "flatpak".into(),
            "run".into(),
            app.into(),
            "--version".into(),
        ]
    } else if let Some(app) = path.strip_prefix("snap:") {
        vec!["snap".into(), "run".into(), app.into(), "--version".into()]
    } else {
        vec![path.into(), "--version".into()]
    };
    let output = run_capture_while(&argv, 4096, keep_waiting)?;
    if !output.success || !output.stdout.contains("stable") {
        return None;
    }
    let trimmed = output.stdout.trim();
    let mut parts = trimmed.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next()?.parse().ok()?;
    let patch_part = parts.next().unwrap_or("0");
    let digits: String = patch_part
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect();
    let patch: u64 = if digits.is_empty() {
        0
    } else {
        digits.parse().ok()?
    };
    let version = Version {
        major,
        minor,
        patch,
    };
    if version < MIN_GODOT {
        return None;
    }
    Some(FoundGodot {
        version,
        path: path.to_string(),
        dotnet: trimmed.contains(".mono."),
    })
}

fn discover_godot(project: Option<ProjectEngine>) -> Option<FoundGodot> {
    let mut candidates: Vec<String> = Vec::new();
    let root = managed_godot_root();
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                candidates.push(path_string(&managed_executable(&entry.path())));
            }
        }
    }
    if let Some(path_env) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path_env) {
            if cfg!(windows) {
                candidates.push(path_string(&directory.join("godot.exe")));
                candidates.push(path_string(&directory.join("Godot.exe")));
            } else {
                candidates.push(path_string(&directory.join("godot")));
                candidates.push(path_string(&directory.join("Godot")));
            }
        }
    }
    append_known_godot_paths(&mut candidates);
    append_steam_godot_paths(&mut candidates);
    if cfg!(target_os = "linux") {
        candidates.push("flatpak:org.godotengine.Godot".to_string());
        candidates.push("snap:godot".to_string());
    }
    find_godot_among(
        &probe_candidates(candidates),
        PROCESS_TIMEOUT,
        SLOW_GODOT_PROBE_TIMEOUT,
        project,
    )
}

fn find_godot_among(
    candidates: &[String],
    quick: Duration,
    patient: Duration,
    project: Option<ProjectEngine>,
) -> Option<FoundGodot> {
    let started = Instant::now();
    let answered = AtomicBool::new(false);
    let keep_waiting = || {
        let waited = started.elapsed();
        waited < quick || (waited < patient && !answered.load(AtomicOrdering::Relaxed))
    };
    let found: Vec<Option<FoundGodot>> = std::thread::scope(|scope| {
        let handles: Vec<_> = candidates
            .iter()
            .map(|candidate| {
                let (answered, keep_waiting) = (&answered, &keep_waiting);
                scope.spawn(move || {
                    let found = inspect_godot_while(candidate, keep_waiting)
                        .filter(|found| project.is_none_or(|engine| engine.runs_on(found)));
                    if found.is_some() {
                        answered.store(true, AtomicOrdering::Relaxed);
                    }
                    found
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().ok().flatten())
            .collect()
    });
    pick_best_godot(found)
}

fn probe_candidates(candidates: Vec<String>) -> Vec<String> {
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    candidates
        .into_iter()
        .filter(|candidate| {
            if candidate.starts_with("flatpak:") || candidate.starts_with("snap:") {
                return seen.insert(PathBuf::from(candidate));
            }
            let path = Path::new(candidate);
            if !path.is_file() {
                return false;
            }
            seen.insert(fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
        })
        .collect()
}

fn pick_best_godot(found: Vec<Option<FoundGodot>>) -> Option<FoundGodot> {
    let mut best: Option<FoundGodot> = None;
    for found in found.into_iter().flatten() {
        if best
            .as_ref()
            .map(|current| found.version > current.version)
            .unwrap_or(true)
        {
            best = Some(found);
        }
    }
    best
}

fn append_known_godot_paths(list: &mut Vec<String>) {
    let home = home_dir();
    #[cfg(target_os = "macos")]
    {
        list.push("/Applications/Godot.app/Contents/MacOS/Godot".to_string());
        if let Some(home) = &home {
            list.push(path_string(
                &home
                    .join("Applications")
                    .join("Godot.app")
                    .join("Contents")
                    .join("MacOS")
                    .join("Godot"),
            ));
        }
    }
    #[cfg(target_os = "windows")]
    {
        list.push("C:\\Program Files\\Godot\\Godot.exe".to_string());
        if let Some(home) = &home {
            list.push(path_string(&home.join("Godot").join("Godot.exe")));
        }
    }
    #[cfg(target_os = "linux")]
    {
        for path in ["/usr/bin/godot", "/usr/local/bin/godot", "/snap/bin/godot"] {
            list.push(path.to_string());
        }
        if let Some(home) = &home {
            list.push(path_string(&home.join(".local").join("bin").join("godot")));
        }
    }
    let _ = home;
}

#[allow(clippy::vec_init_then_push)]
pub(super) fn steam_godot_folders() -> Vec<PathBuf> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    let mut roots: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "macos")]
    roots.push(
        home.join("Library")
            .join("Application Support")
            .join("Steam"),
    );
    #[cfg(target_os = "linux")]
    {
        roots.push(home.join(".steam").join("steam"));
        roots.push(home.join(".local").join("share").join("Steam"));
    }
    #[cfg(target_os = "windows")]
    {
        let _ = &home;
        for key in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Some(value) = std::env::var_os(key) {
                roots.push(PathBuf::from(value).join("Steam"));
            }
        }
    }
    let mut libraries: Vec<PathBuf> = Vec::new();
    for root in &roots {
        libraries.push(root.clone());
        let config = root.join("steamapps").join("libraryfolders.vdf");
        let Ok(body) = fs::read_to_string(&config) else {
            continue;
        };
        for line in body.lines() {
            if !line.contains("\"path\"") {
                continue;
            }
            let mut quoted = line.split('"');
            quoted.next();
            quoted.next();
            quoted.next();
            if let Some(value) = quoted.next() {
                libraries.push(PathBuf::from(value.replace("\\\\", "\\")));
            }
        }
    }
    libraries
        .iter()
        .map(|library| {
            library
                .join("steamapps")
                .join("common")
                .join("Godot Engine")
        })
        .collect()
}

fn append_steam_godot_paths(list: &mut Vec<String>) {
    for directory in steam_godot_folders() {
        if cfg!(target_os = "macos") {
            list.push(path_string(
                &directory
                    .join("Godot.app")
                    .join("Contents")
                    .join("MacOS")
                    .join("Godot"),
            ));
        } else if let Ok(entries) = fs::read_dir(&directory) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if entry
                    .file_type()
                    .map(|kind| kind.is_file())
                    .unwrap_or(false)
                    && name.to_ascii_lowercase().starts_with("godot")
                {
                    list.push(path_string(&directory.join(name)));
                }
            }
        }
    }
}

pub fn launch_godot(executable: &str, project: &str) -> std::io::Result<()> {
    let argv: Vec<String> = if let Some(app) = executable.strip_prefix("flatpak:") {
        vec![
            "flatpak".into(),
            "run".into(),
            app.into(),
            "--editor".into(),
            "--path".into(),
            project.into(),
        ]
    } else if let Some(app) = executable.strip_prefix("snap:") {
        vec![
            "snap".into(),
            "run".into(),
            app.into(),
            "--editor".into(),
            "--path".into(),
            project.into(),
        ]
    } else {
        vec![
            executable.into(),
            "--editor".into(),
            "--path".into(),
            project.into(),
        ]
    };
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    no_window(&mut command);
    command.spawn().map(|_| ())
}

fn read_project_engine(project_path: &str) -> Option<ProjectEngine> {
    project_engine(&fs::read_to_string(Path::new(project_path).join("project.godot")).ok()?)
}

fn project_engine(project_godot: &str) -> Option<ProjectEngine> {
    let value = |key: &str| {
        project_godot
            .lines()
            .find_map(|line| line.trim().strip_prefix(key))
    };
    if value("config_version=").is_some_and(|version| version.parse().is_ok_and(|v: u64| v < 5)) {
        return Some(ProjectEngine {
            major: 3,
            minor: 0,
            dotnet: false,
        });
    }
    let features = value("config/features=PackedStringArray(")?;
    let tags: Vec<&str> = features.split('"').skip(1).step_by(2).collect();
    let (major, minor) = tags.iter().find_map(|tag| {
        let (major, minor) = tag.split_once('.')?;
        Some((major.parse().ok()?, minor.parse().ok()?))
    })?;
    Some(ProjectEngine {
        major,
        minor,
        dotnet: tags.contains(&"C#"),
    })
}

pub(super) fn validate_project(mode: ProjectMode, project_path: &str) -> Result<()> {
    let project = Path::new(project_path);
    match mode {
        ProjectMode::Existing => {
            if !is_file(&project.join("project.godot")) {
                return Err(InstallerError::validation(
                    "PROJECT_NOT_FOUND",
                    "project path does not contain project.godot",
                ));
            }
            if is_project_open(project_path)? {
                return Err(InstallerError::validation(
                    "PROJECT_IN_USE",
                    "the target project is open in Godot; close it before installing Ziva",
                ));
            }
        }
        ProjectMode::New => {
            if path_exists(project) {
                if !is_dir(project) {
                    return Err(InstallerError::validation(
                        "PROJECT_DESTINATION_INVALID",
                        "new project destination is not a directory",
                    ));
                }
                let mut entries = fs::read_dir(project).map_err(|_| {
                    InstallerError::operational(
                        "PROJECT_READ_FAILED",
                        "could not read new project destination",
                    )
                })?;
                if entries.next().is_some() {
                    return Err(InstallerError::validation(
                        "PROJECT_DESTINATION_NOT_EMPTY",
                        "new project destination must be missing or empty",
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn line_reports_godot_project(line: &str, project: &str) -> bool {
    line_reports_editor_project(line, "godot", project)
}

fn line_reports_editor_project(line: &str, process_needle: &str, project: &str) -> bool {
    let is_editor_process = line
        .split_whitespace()
        .next()
        .is_some_and(|name| name.to_ascii_lowercase().contains(process_needle));
    is_editor_process && line_mentions_project_path(line, project)
}

pub(super) fn line_reports_unity_editor(line: &str, project: &str) -> bool {
    let is_editor = line.split_whitespace().next().is_some_and(|name| {
        let name = name.to_ascii_lowercase();
        name == "unity" || name == "unity.exe"
    });
    is_editor && line_mentions_project_path(line, project)
}

fn line_mentions_project_path(line: &str, project: &str) -> bool {
    let comparable = |text: &str| {
        let text = text.replace('/', "\\");
        if cfg!(any(windows, target_os = "macos")) {
            text.to_ascii_lowercase()
        } else {
            text
        }
    };
    let line = comparable(line);
    let project = comparable(project);
    let project = project.trim_end_matches('\\');
    line.char_indices().any(|(start, _)| {
        let Some(rest) = line[start..].strip_prefix(project) else {
            return false;
        };
        let before = line[..start].chars().next_back();
        let quoted = before == Some('"');
        let path_starts =
            before.is_none_or(|edge| edge.is_whitespace() || matches!(edge, '"' | '='));
        let folder_name_ends = rest
            .chars()
            .next()
            .is_none_or(|edge| matches!(edge, '\\' | '"') || (!quoted && edge.is_whitespace()));
        path_starts && folder_name_ends
    })
}

fn is_project_open(project: &str) -> Result<bool> {
    if is_project_open_by_process(project)? {
        return Ok(true);
    }
    #[cfg(windows)]
    {
        return Ok(is_project_locked_on_windows(project));
    }
    #[cfg(not(windows))]
    {
        Ok(false)
    }
}

#[cfg(windows)]
fn is_project_open_by_process(project: &str) -> Result<bool> {
    super::windows_process::is_project_open(project).map_err(|_| {
        InstallerError::operational(
            "PROJECT_STATE_UNAVAILABLE",
            "could not check whether the project is open; close other Godot editors and retry with the same permissions as Godot",
        )
    })
}

#[cfg(not(windows))]
fn is_project_open_by_process(project: &str) -> Result<bool> {
    let argv = vec!["ps".into(), "-axo".into(), "comm=,command=".into()];
    if let Some(output) = run_capture(&argv, PROCESS_TIMEOUT, 16 * 1024 * 1024) {
        for line in output.stdout.lines() {
            if line_reports_godot_project(line, project) {
                return Ok(true);
            }
        }
    }
    let argv: Vec<String> = vec![
        "lsof".into(),
        "-a".into(),
        "-d".into(),
        "cwd".into(),
        "-c".into(),
        "Godot".into(),
        "-Fn".into(),
    ];
    if let Some(output) = run_capture(&argv, PROCESS_TIMEOUT, 4 * 1024 * 1024) {
        for line in output.stdout.lines() {
            if let Some(path) = line.strip_prefix('n') {
                if path == project {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

#[cfg(windows)]
fn is_project_locked_on_windows(project: &str) -> bool {
    let path = Path::new(project).join("project.godot");
    if !path.is_file() {
        return false;
    }
    windows_path_locked(&path)
}

#[cfg(windows)]
pub(super) fn windows_path_locked(path: &Path) -> bool {
    match windows_exclusive_open(path) {
        Ok(handle) => {
            unsafe { CloseHandle(handle) };
            false
        }
        Err(error) => error.raw_os_error() == Some(ERROR_SHARING_VIOLATION),
    }
}

#[cfg(windows)]
fn windows_exclusive_open(path: &Path) -> std::io::Result<*mut std::ffi::c_void> {
    use std::os::windows::ffi::OsStrExt;
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.last() == Some(&0) {
        wide.pop();
    }
    wide.push(0);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            0,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE as *mut std::ffi::c_void {
        return Err(std::io::Error::last_os_error());
    }
    Ok(handle)
}

#[cfg(windows)]
const ERROR_SHARING_VIOLATION: i32 = 32;

#[cfg(windows)]
const GENERIC_READ: u32 = 0x8000_0000;
#[cfg(windows)]
const OPEN_EXISTING: u32 = 3;
#[cfg(windows)]
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
#[cfg(windows)]
const INVALID_HANDLE_VALUE: usize = usize::MAX;

#[cfg(windows)]
extern "system" {
    fn CreateFileW(
        lpFileName: *const u16,
        dwDesiredAccess: u32,
        dwShareMode: u32,
        lpSecurityAttributes: *mut std::ffi::c_void,
        dwCreationDisposition: u32,
        dwFlagsAndAttributes: u32,
        hTemplateFile: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn CloseHandle(hObject: *mut std::ffi::c_void) -> i32;
}

fn create_project(path: &Path, requested_name: Option<&str>) -> Result<()> {
    let failed = |message: &str| InstallerError::operational("PROJECT_CREATE_FAILED", message);
    fs::create_dir_all(path).map_err(|_| failed("could not create project directory"))?;
    if !dir_empty(path) {
        return Err(InstallerError::validation(
            "PROJECT_DESTINATION_NOT_EMPTY",
            "new project destination became non-empty before creation",
        ));
    }
    let fallback = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let name = escape_godot_string(requested_name.unwrap_or(if fallback.is_empty() {
        "Ziva Project"
    } else {
        &fallback
    }));
    let content =
        format!("; Created by Ziva Installer\nconfig_version=5\n\n[application]\n\nconfig/name=\"{name}\"\n");
    let marker = path.join("project.godot");
    let temporary = path.join(unique_name(".project.godot.ziva-", ".tmp"));
    let _guard = FileGuard(temporary.clone());
    fs::write(&temporary, content).map_err(|_| failed("could not write project.godot"))?;
    fs::hard_link(&temporary, &marker)
        .map_err(|_| failed("could not commit project.godot without replacing an existing file"))?;
    Ok(())
}

struct NewProject {
    path: PathBuf,
    remove_root: bool,
    addon_paths: Vec<PathBuf>,
    committed: bool,
}

impl NewProject {
    fn create(
        path: &Path,
        requested_name: Option<&str>,
        addon_names: &[String],
        addon_prefix: &str,
    ) -> Result<Self> {
        let target = path.join("addons").join("ziva_agent");
        let addon_paths = addon_names
            .iter()
            .filter_map(|name| name.strip_prefix(addon_prefix)?.strip_prefix('/'))
            .map(|relative| {
                relative
                    .split('/')
                    .filter(|part| !part.is_empty())
                    .fold(target.clone(), |path, part| path.join(part))
            })
            .collect();
        let project = Self {
            path: path.to_path_buf(),
            remove_root: !path_exists(path),
            addon_paths,
            committed: false,
        };
        create_project(path, requested_name)?;
        Ok(project)
    }

    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for NewProject {
    fn drop(&mut self) {
        if !self.committed {
            rollback_new_project(&self.path, self.remove_root, &self.addon_paths);
        }
    }
}

fn rollback_new_project(path: &Path, remove_root: bool, addon_paths: &[PathBuf]) {
    let marker = path.join("project.godot");
    if let Ok(content) = fs::read_to_string(&marker) {
        if content.starts_with("; Created by Ziva Installer\n") {
            let _ = fs::remove_file(&marker);
        }
    }
    let mut folders = Vec::new();
    for addon_path in addon_paths {
        if fs::symlink_metadata(addon_path).is_ok_and(|metadata| !metadata.is_dir()) {
            let _ = fs::remove_file(addon_path);
        }
        folders.extend(
            addon_path
                .ancestors()
                .take_while(|folder| folder.starts_with(path) && *folder != path)
                .map(Path::to_path_buf),
        );
    }
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.components().count()));
    for folder in folders {
        if is_dir(&folder) && dir_empty(&folder) {
            let _ = fs::remove_dir(&folder);
        }
    }
    if remove_root && is_dir(path) && dir_empty(path) {
        let _ = fs::remove_dir(path);
    }
}

fn validate_addon_archive(
    archive_path: &Path,
) -> Result<(archive::ValidatedArchive<'_>, &'static str)> {
    let validated = archive::validate_archive(archive_path, archive::Limits::default())?;
    let prefix = addon_payload_prefix(validated.names())?;
    Ok((validated, prefix))
}

fn addon_payload_prefix(names: &[String]) -> Result<&'static str> {
    let addons = names
        .iter()
        .any(|name| name == "addons/ziva_agent/ziva_agent.gdextension");
    let root = names
        .iter()
        .any(|name| name == "ziva_agent/ziva_agent.gdextension");
    if addons == root {
        return Err(InstallerError::operational(
            "PLUGIN_ARCHIVE_INVALID",
            "archive has no unique ziva_agent payload root",
        ));
    }
    Ok(if addons {
        "addons/ziva_agent"
    } else {
        "ziva_agent"
    })
}

fn replace_addon_transactionally(
    project: &Path,
    validated_archive: &archive::ValidatedArchive<'_>,
    prefix: &str,
    legacy_addons: &[String],
    warnings: &mut Vec<String>,
) -> Result<()> {
    let failed = |message: &str| InstallerError::operational("ADDON_INSTALL_FAILED", message);
    let addons = project.join("addons");
    if path_exists(&addons) {
        let metadata = fs::symlink_metadata(&addons)
            .map_err(|_| failed("could not inspect addons directory"))?;
        if metadata.file_type().is_symlink() {
            return Err(InstallerError::validation(
                "PROJECT_DESTINATION_INVALID",
                "project addons directory must not be a symbolic link",
            ));
        }
    }
    fs::create_dir_all(&addons).map_err(|_| failed("could not create addons directory"))?;
    let target = addons.join("ziva_agent");
    recover_interrupted_swap(&addons, ".ziva-backup-", &target, "ADDON_RECOVERY_FAILED")?;

    let stage = unique_child(&addons, ".ziva-stage-").map_err(|_| failed("could not stage"))?;
    let _stage_guard = TreeGuard(stage.clone());
    let extracted = stage.join("extracted");
    validated_archive.extract(&extracted)?;
    let staged = stage.join("payload");
    rename_once_unlocked(&extracted.join(prefix), &staged)
        .map_err(|_| failed("could not stage addon payload"))?;
    if !is_file(&staged.join("ziva_agent.gdextension")) {
        return Err(InstallerError::operational(
            "PLUGIN_ARCHIVE_INVALID",
            "staged payload has no ziva_agent.gdextension",
        ));
    }
    if is_project_open(&path_string(project))? {
        return Err(InstallerError::validation(
            "PROJECT_IN_USE",
            "the target project opened in Godot during installation; close it and retry",
        ));
    }

    let backup = unique_child(&addons, ".ziva-backup-").map_err(|_| failed("could not stage"))?;
    let previous = backup.join("previous");
    if path_exists(&target) {
        rename_once_unlocked(&target, &previous).map_err(|_| {
            InstallerError::operational("ADDON_SWAP_FAILED", "could not preserve previous addon")
        })?;
    }
    if rename_once_unlocked(&staged, &target).is_err() {
        if path_exists(&previous) && rename_once_unlocked(&previous, &target).is_err() {
            return Err(InstallerError::operational(
                "ADDON_ROLLBACK_FAILED",
                "addon swap and rollback both failed; backup was retained",
            ));
        }
        let _ = fs::remove_dir_all(&backup);
        return Err(InstallerError::operational(
            "ADDON_SWAP_FAILED",
            "addon swap failed and previous addon was restored",
        ));
    }
    let _ = fs::remove_dir_all(&backup);

    for legacy in legacy_addons {
        let legacy_path = Path::new(legacy);
        if !path_exists(legacy_path) {
            continue;
        }
        if let Err(error) = fs::remove_dir_all(legacy_path) {
            warnings.push(format!(
                "Legacy addon at {legacy} could not be removed: {error}"
            ));
        }
    }
    Ok(())
}

fn godot_prefetch_for(item: &GodotDownload) -> Option<Prefetch> {
    let installed = Version::parse(&item.version).is_some_and(|planned| {
        inspect_godot(&item.executable).is_some_and(|found| found.version == planned)
    });
    (!installed)
        .then(|| Prefetch::start::<Sha512>(&item.download_url, "ziva-installer-godot", false))
}

fn install_managed_godot(
    item: &GodotDownload,
    progress: ProgressSink<'_>,
    prefetch: Option<Prefetch>,
) -> Result<()> {
    let failed = |message: &str| InstallerError::operational("GODOT_INSTALL_FAILED", message);
    let destination = PathBuf::from(&item.destination);
    let parent = destination
        .parent()
        .ok_or_else(|| failed("invalid managed destination"))?
        .to_path_buf();
    fs::create_dir_all(&parent).map_err(|_| failed("could not create managed engine directory"))?;
    recover_interrupted_swap(
        &parent,
        ".godot-backup-",
        &destination,
        "GODOT_RECOVERY_FAILED",
    )?;
    let planned =
        Version::parse(&item.version).ok_or_else(|| failed("planned version is invalid"))?;
    let Some(prefetch) = prefetch else {
        return Ok(());
    };

    let message = format!("Downloading Godot {}", item.version);
    let Download {
        archive: archive_path,
        digest,
        ..
    } = prefetch.finish(&message, progress)?;
    let _archive_guard = FileGuard(archive_path.clone());
    compare_digest(&digest?, &item.checksum, "GODOT_CHECKSUM_MISMATCH")?;

    let stage = unique_child(&parent, ".godot-stage-").map_err(|_| failed("could not stage"))?;
    let _stage_guard = TreeGuard(stage.clone());
    let payload = stage.join("payload");
    archive::extract_zip(&archive_path, &payload)?;
    normalize_godot_layout(&payload, planned, item.dotnet)?;

    let relative = destination
        .file_name()
        .map(|_| PathBuf::from(&item.executable))
        .and_then(|executable| {
            executable
                .strip_prefix(&destination)
                .ok()
                .map(|value| value.to_path_buf())
        })
        .ok_or_else(|| failed("invalid executable destination"))?;
    let staged_executable = payload.join(&relative);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged_executable, fs::Permissions::from_mode(0o755))
            .map_err(|_| failed("could not make staged Godot executable"))?;
    }
    let found = inspect_godot_while(
        &path_string(&staged_executable),
        &within(SLOW_GODOT_PROBE_TIMEOUT),
    )
    .ok_or_else(|| {
        InstallerError::operational(
            "GODOT_STAGED_EXECUTABLE_INVALID",
            "staged executable is not a stable Godot editor",
        )
    })?;
    if found.version != planned || found.dotnet != item.dotnet {
        return Err(InstallerError::operational(
            "GODOT_STAGED_VERSION_MISMATCH",
            "staged Godot version does not match the plan",
        ));
    }

    let backup = unique_child(&parent, ".godot-backup-").map_err(|_| failed("could not stage"))?;
    let previous = backup.join("previous");
    if path_exists(&destination) {
        rename_once_unlocked(&destination, &previous).map_err(|_| {
            InstallerError::operational(
                "GODOT_SWAP_FAILED",
                "could not preserve previous managed Godot",
            )
        })?;
    }
    if rename_once_unlocked(&payload, &destination).is_err() {
        if path_exists(&previous) && rename_once_unlocked(&previous, &destination).is_err() {
            return Err(InstallerError::operational(
                "GODOT_ROLLBACK_FAILED",
                "Godot swap and rollback both failed; backup was retained",
            ));
        }
        let _ = fs::remove_dir_all(&backup);
        return Err(InstallerError::operational(
            "GODOT_SWAP_FAILED",
            "Godot swap failed and previous install was restored",
        ));
    }
    let _ = fs::remove_dir_all(&backup);
    Ok(())
}

fn normalize_godot_layout(payload: &Path, version: Version, dotnet: bool) -> Result<()> {
    let failed = |message: &str| InstallerError::operational("GODOT_INSTALL_FAILED", message);
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let unsupported =
        || InstallerError::operational("PLATFORM_UNSUPPORTED", "unsupported managed Godot layout");
    let relative = archived_godot_executable(version, os, arch, dotnet).ok_or_else(unsupported)?;
    let mut archived = payload.join(&relative);
    if !is_file(&archived) {
        return Err(failed(
            "Godot archive does not contain the expected executable",
        ));
    }
    if dotnet {
        let root = payload.join(archived_mono_root(version, os, arch).ok_or_else(unsupported)?);
        if cfg!(target_os = "macos") {
            return fs::rename(&root, payload.join("Godot.app"))
                .map_err(|_| failed("could not normalize Godot archive layout"));
        }
        hoist_directory(&root, payload)
            .map_err(|_| failed("could not normalize Godot archive layout"))?;
        archived = payload.join(archived.file_name().ok_or_else(unsupported)?);
    }
    if cfg!(target_os = "macos") {
        return Ok(());
    }
    let expected = payload.join(if cfg!(windows) { "Godot.exe" } else { "Godot" });
    fs::rename(&archived, &expected)
        .map_err(|_| failed("could not normalize Godot archive layout"))?;
    Ok(())
}

fn hoist_directory(directory: &Path, parent: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        fs::rename(entry.path(), parent.join(entry.file_name()))?;
    }
    fs::remove_dir(directory)
}

fn rename_once_unlocked(from: &Path, to: &Path) -> std::io::Result<()> {
    let started = Instant::now();
    loop {
        match fs::rename(from, to) {
            Err(error)
                if cfg!(windows)
                    && matches!(error.raw_os_error(), Some(5 | 32 | 33))
                    && started.elapsed() < FILE_LOCK_PATIENCE =>
            {
                std::thread::sleep(Duration::from_millis(250));
            }
            result => return result,
        }
    }
}

fn recover_interrupted_swap(
    parent: &Path,
    prefix: &str,
    target: &Path,
    error_code: &str,
) -> Result<()> {
    let entries = fs::read_dir(parent).map_err(|_| {
        InstallerError::operational(error_code, "could not inspect transaction backups")
    })?;
    let mut backups: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with(prefix) {
            continue;
        }
        let backup = entry.path();
        if path_exists(&backup.join("previous")) {
            backups.push(backup);
        }
    }
    backups.sort_by_key(|backup| path_mtime(backup));
    if !path_exists(target) {
        if let Some(latest) = backups.pop() {
            fs::rename(latest.join("previous"), target).map_err(|_| {
                InstallerError::operational(
                    error_code,
                    "could not restore interrupted installation",
                )
            })?;
            let _ = fs::remove_dir_all(&latest);
        }
    }
    for backup in backups {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(())
}

fn create_launch_entry(executable: &str) -> std::result::Result<(), String> {
    let entry = planned_launch_entry_path().ok_or("unsupported platform")?;
    if let Some(parent) = entry.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        const MARKER: &str = "/Contents/MacOS/Godot";
        let index = executable.rfind(MARKER).ok_or("invalid Godot app path")?;
        let _ = fs::remove_dir_all(&entry);
        let _ = fs::remove_file(&entry);
        std::os::unix::fs::symlink(&executable[..index], &entry)
            .map_err(|error| error.to_string())?;
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let escaped = desktop_exec_path(executable);
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=Godot (Ziva Managed)\nExec=\"{escaped}\" %F\nTerminal=false\nCategories=Development;IDE;\n"
        );
        fs::write(&entry, content).map_err(|error| error.to_string())
    }
    #[cfg(target_os = "windows")]
    {
        let shortcut = path_string(&entry).replace('\'', "''");
        let target = executable.replace('\'', "''");
        let script = format!(
            "$w=New-Object -ComObject WScript.Shell;$s=$w.CreateShortcut('{shortcut}');$s.TargetPath='{target}';$s.Save()"
        );
        let argv = vec![
            "powershell".to_string(),
            "-NoProfile".to_string(),
            "-Command".to_string(),
            script,
        ];
        let output =
            run_capture(&argv, Duration::from_secs(30), 4096).ok_or("shortcut creation failed")?;
        if output.success {
            Ok(())
        } else {
            Err("shortcut creation failed".to_string())
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = executable;
        Err("unsupported platform".to_string())
    }
}

pub(super) fn remove_macos_quarantine(addon: &Path) -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let addon = path_string(addon);
    let query = run_capture(
        &[
            "xattr".into(),
            "-p".into(),
            "com.apple.quarantine".into(),
            addon.clone(),
        ],
        PROCESS_TIMEOUT,
        4096,
    )?;
    if !query.success {
        return if query.stderr.to_ascii_lowercase().contains("no such xattr") {
            None
        } else {
            Some("macOS quarantine could not be inspected".to_string())
        };
    }
    let remove = run_capture(
        &[
            "xattr".into(),
            "-dr".into(),
            "com.apple.quarantine".into(),
            addon,
        ],
        PROCESS_TIMEOUT,
        4096,
    )?;
    if remove.success {
        None
    } else {
        Some("macOS quarantine could not be removed".to_string())
    }
}

pub fn managed_godot_root() -> PathBuf {
    home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ziva")
        .join("engines")
        .join("godot")
}

fn managed_executable(destination: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        destination
            .join("Godot.app")
            .join("Contents")
            .join("MacOS")
            .join("Godot")
    }
    #[cfg(target_os = "windows")]
    {
        destination.join("Godot.exe")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        destination.join("Godot")
    }
}

fn planned_launch_entry_path() -> Option<PathBuf> {
    let home = home_dir().unwrap_or_else(|| PathBuf::from("."));
    #[cfg(target_os = "macos")]
    {
        Some(
            home.join("Applications")
                .join("Godot (Managed by Ziva).app"),
        )
    }
    #[cfg(target_os = "linux")]
    {
        Some(
            home.join(".local")
                .join("share")
                .join("applications")
                .join("ziva-managed-godot.desktop"),
        )
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or(home);
        Some(
            base.join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs")
                .join("Godot (Managed by Ziva).lnk"),
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = home;
        None
    }
}

fn is_managed_godot(godot: &GodotPlan) -> bool {
    matches!(godot, GodotPlan::Download(_))
        || godot
            .executable()
            .is_some_and(|path| path.starts_with(&path_string(&managed_godot_root())))
}

const NEW_PROJECT_NAME: &str = "My New Game";
const NEW_PROJECT_ATTEMPTS: u32 = 100;

fn new_project_base_dir() -> PathBuf {
    let Some(home) = home_dir() else {
        return PathBuf::from(".");
    };
    let documents = home.join("Documents");
    if documents.is_dir() {
        documents
    } else {
        home
    }
}

fn destination_is_free(path: &Path) -> bool {
    !path.exists() || (path.is_dir() && dir_empty(path))
}

pub fn suggest_new_project() -> (String, String) {
    suggest_new_project_in(&new_project_base_dir())
}

fn suggest_new_project_in(base: &Path) -> (String, String) {
    for attempt in 1..=NEW_PROJECT_ATTEMPTS {
        let name = if attempt == 1 {
            NEW_PROJECT_NAME.to_string()
        } else {
            format!("{NEW_PROJECT_NAME} {attempt}")
        };
        let path = base.join(&name);
        if destination_is_free(&path) {
            return (name, path_string(&path));
        }
    }
    (
        NEW_PROJECT_NAME.to_string(),
        path_string(&base.join(NEW_PROJECT_NAME)),
    )
}

pub(super) fn home_dir() -> Option<PathBuf> {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn plugin_platform_suffix() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", _) => Some("macos-universal"),
        ("windows", "x86_64") => Some("windows-x64"),
        ("windows", "aarch64") => Some("windows-arm64"),
        ("linux", "x86_64") => Some("linux-x64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        _ => None,
    }
}

pub(super) fn fetch_release(url: &str, code: &str) -> Result<GithubRelease> {
    let body = http::http_get(url, 16 * 1024 * 1024, code)?;
    serde_json::from_slice(&body)
        .map_err(|_| InstallerError::operational(code, "release JSON is invalid"))
}

pub(super) fn find_asset<'a>(assets: &'a [GithubAsset], name: &str) -> Option<&'a GithubAsset> {
    assets.iter().find(|asset| asset.name == name)
}

fn preferred_godot_asset<'a>(assets: &'a [GithubAsset], name: &str) -> Option<&'a GithubAsset> {
    find_asset(assets, name).or_else(|| {
        let (release, _chip) = name.split_once("_macos.")?;
        find_asset(assets, &format!("{release}_macos.universal.zip"))
    })
}

fn preferred_plugin_asset<'a>(
    assets: &'a [GithubAsset],
    zip_name: &str,
) -> Option<&'a GithubAsset> {
    let zstd_name = format!("{}.tar.zst", zip_name.strip_suffix(".zip")?);
    find_asset(assets, &zstd_name).or_else(|| find_asset(assets, zip_name))
}

pub(super) fn asset_sha256_digest(asset: &GithubAsset) -> Result<String> {
    asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .filter(|digest| is_hex_digest(digest, 64))
        .map(|digest| digest.to_string())
        .ok_or_else(|| {
            InstallerError::operational(
                "PLUGIN_CHECKSUM_MISSING",
                "plugin release asset has no SHA-256 digest",
            )
        })
}

fn reuse_plan(found: FoundGodot) -> GodotPlan {
    GodotPlan::Reuse {
        version: found.version.to_string(),
        path: found.path,
    }
}

pub fn stable_godot_version(tag: &str) -> Option<Version> {
    let value = tag.strip_suffix("-stable")?.trim_start_matches('v');
    if let Some(version) = Version::parse(value) {
        return Some(version);
    }
    let mut pieces = value.split('.');
    let major: u64 = pieces.next()?.parse().ok()?;
    let minor: u64 = pieces.next()?.parse().ok()?;
    if pieces.next().is_some() {
        return None;
    }
    Some(Version {
        major,
        minor,
        patch: 0,
    })
}

pub fn checksum_from_manifest(manifest: &str, asset: &str) -> Option<String> {
    for line in manifest.lines() {
        let mut fields = line.split_whitespace();
        let digest = fields.next()?;
        let Some(name) = fields.next() else {
            continue;
        };
        let name = name.strip_prefix('*').unwrap_or(name);
        if name == asset && is_hex_digest(digest, 128) {
            return Some(digest.to_string());
        }
    }
    None
}

fn is_hex_digest(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn compare_digest(actual: &str, expected: &str, mismatch_code: &str) -> Result<()> {
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(InstallerError::operational(
            mismatch_code,
            "download checksum does not match release metadata",
        ))
    }
}

pub fn escape_godot_string(input: &str) -> String {
    input
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn desktop_exec_path(path: &str) -> String {
    path.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$")
        .replace('%', "%%")
}

pub(super) fn resolve_project_path(path: &str) -> Result<String> {
    let candidate = PathBuf::from(path);
    let resolved = if candidate.is_absolute() {
        candidate
    } else {
        let cwd = std::env::current_dir().map_err(|_| {
            InstallerError::operational(
                "CURRENT_DIRECTORY_FAILED",
                "could not read current directory",
            )
        })?;
        normalize(&cwd.join(candidate))
    };
    Ok(match fs::canonicalize(&resolved) {
        Ok(canonical) => path_string(&canonical),
        Err(_) => path_string(&resolved),
    })
}

fn normalize(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

pub fn path_string(path: &Path) -> String {
    let text = path.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        if let Some(server_path) = text.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{server_path}");
        }
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            return stripped.to_string();
        }
    }
    text
}

pub(super) fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

pub(super) fn is_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|meta| meta.is_file())
        .unwrap_or(false)
}

pub(super) fn is_dir(path: &Path) -> bool {
    fs::metadata(path)
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
}

pub(super) fn dir_empty(path: &Path) -> bool {
    fs::read_dir(path)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(false)
}

fn path_mtime(path: &Path) -> SystemTime {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .unwrap_or(UNIX_EPOCH)
}

pub(super) fn project_mtime(path: &str) -> SystemTime {
    path_mtime(&Path::new(path).join("project.godot"))
}

pub(super) fn temp_path(prefix: &str, suffix: &str) -> PathBuf {
    std::env::temp_dir().join(unique_name(prefix, suffix))
}

pub(super) fn unique_child(parent: &Path, prefix: &str) -> std::io::Result<PathBuf> {
    let path = parent.join(unique_name(prefix, ""));
    fs::create_dir_all(&path)?;
    Ok(path)
}

static UNIQUE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_name(prefix: &str, suffix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos() as u64)
        .unwrap_or(0);
    let counter = UNIQUE_COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
    format!(
        "{prefix}{:08x}{:012x}{:04x}{suffix}",
        std::process::id(),
        nanos & 0xffff_ffff_ffff,
        counter & 0xffff
    )
}

pub(super) struct FileGuard(pub(super) PathBuf);

#[derive(Default)]
struct PrefetchState {
    cancelled: AtomicBool,
    downloaded: AtomicU64,
    total: AtomicU64,
}

pub struct PluginPrefetch {
    source: ReleaseSource,
    plugin: ArtifactPlan,
    download: Prefetch,
}

impl PluginPrefetch {
    pub fn start(source: &ReleaseSource) -> Option<Self> {
        let plugin = resolve_plugin(VersionSelector::Latest, source).ok()?;
        let decode = plugin.asset.ends_with(".tar.zst");
        let download =
            Prefetch::start::<Sha256>(&plugin.download_url, "ziva-installer-plugin", decode);
        Some(Self {
            source: source.clone(),
            plugin,
            download,
        })
    }

    fn plugin_for(
        &self,
        selector: VersionSelector,
        source: &ReleaseSource,
    ) -> Option<&ArtifactPlan> {
        (selector == VersionSelector::Latest && self.source == *source).then_some(&self.plugin)
    }
}

struct Prefetch {
    state: Arc<PrefetchState>,
    handle: Option<std::thread::JoinHandle<(Result<String>, Option<Result<()>>)>>,
    archive_path: PathBuf,
    decoded_path: Option<PathBuf>,
}

struct Download {
    archive: PathBuf,
    digest: Result<String>,
    decoded: Option<(PathBuf, Result<()>)>,
}

impl Prefetch {
    fn start<H: sha2::Digest + 'static>(url: &str, prefix: &str, decode_zstd: bool) -> Self {
        let state = Arc::new(PrefetchState::default());
        let archive_path = temp_path(prefix, ".zip");
        let decoded_path = decode_zstd.then(|| temp_path(prefix, ".tar"));
        let (url, path, thread_state) = (url.to_string(), archive_path.clone(), Arc::clone(&state));
        let decoded = decoded_path.clone();
        let handle = std::thread::spawn(move || {
            let mut record = |update: &ProgressUpdate| -> std::io::Result<()> {
                if thread_state.cancelled.load(AtomicOrdering::Relaxed) {
                    return Err(std::io::Error::other("cancelled"));
                }
                if let Some(bytes) = update.bytes_downloaded {
                    thread_state
                        .downloaded
                        .store(bytes, AtomicOrdering::Relaxed);
                }
                if let Some(bytes) = update.bytes_total {
                    thread_state.total.store(bytes, AtomicOrdering::Relaxed);
                }
                Ok(())
            };
            let mut stream = decoded.as_deref().map(archive::ZstdStream::start);
            let digest = http::download_file::<H>(
                &url,
                &path,
                "",
                2,
                STEP_COUNT,
                &mut record,
                stream
                    .as_mut()
                    .map(|stream| stream as &mut dyn std::io::Write),
            );
            let outcome = stream.map(archive::ZstdStream::finish);
            if thread_state.cancelled.load(AtomicOrdering::Relaxed) {
                let _ = fs::remove_file(&path);
                if let Some(decoded) = &decoded {
                    let _ = fs::remove_file(decoded);
                }
            }
            (digest, outcome)
        });
        Self {
            state,
            handle: Some(handle),
            archive_path,
            decoded_path,
        }
    }

    fn finish(mut self, message: &str, progress: ProgressSink<'_>) -> Result<Download> {
        let mut reported: Option<u64> = None;
        loop {
            let finished = self
                .handle
                .as_ref()
                .is_none_or(|handle| handle.is_finished());
            let downloaded = self.state.downloaded.load(AtomicOrdering::Relaxed);
            if reported != Some(downloaded) || finished {
                let total = self.state.total.load(AtomicOrdering::Relaxed);
                progress(&ProgressUpdate {
                    message: message.to_string(),
                    step: 2,
                    step_count: STEP_COUNT,
                    bytes_downloaded: Some(downloaded),
                    bytes_total: (total > 0).then_some(total),
                })
                .map_err(|_| progress_write_failed())?;
                reported = Some(downloaded);
            }
            if finished {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let (digest, decoded) = self
            .handle
            .take()
            .expect("the prefetch thread is only taken by finish")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        Ok(Download {
            archive: std::mem::take(&mut self.archive_path),
            digest,
            decoded: self.decoded_path.take().zip(decoded),
        })
    }
}

impl Drop for Prefetch {
    fn drop(&mut self) {
        self.state.cancelled.store(true, AtomicOrdering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let deadline = Instant::now() + PREFETCH_CANCEL_GRACE;
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        if !self.archive_path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.archive_path);
        }
        if let Some(decoded) = &self.decoded_path {
            let _ = fs::remove_file(decoded);
        }
    }
}

impl Drop for FileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub(super) struct TreeGuard(pub(super) PathBuf);

impl Drop for TreeGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) struct CapturedOutput {
    success: bool,
    pub(super) stdout: String,
    stderr: String,
}

pub(super) fn no_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = command;
    }
}

pub(super) fn run_capture(
    argv: &[String],
    timeout: Duration,
    limit: usize,
) -> Option<CapturedOutput> {
    run_capture_while(argv, limit, &within(timeout))
}

fn within(timeout: Duration) -> impl Fn() -> bool {
    let deadline = Instant::now() + timeout;
    move || Instant::now() < deadline
}

fn run_capture_while(
    argv: &[String],
    limit: usize,
    keep_waiting: &dyn Fn() -> bool,
) -> Option<CapturedOutput> {
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut command);
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let mut stderr = child.stderr.take()?;
    let stdout_handle = std::thread::spawn(move || read_limited(&mut stdout, limit));
    let stderr_handle = std::thread::spawn(move || read_limited(&mut stderr, 4096));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if !keep_waiting() {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break None,
        }
    };
    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    let status = status?;
    Some(CapturedOutput {
        success: status.success(),
        stdout,
        stderr,
    })
}

fn read_limited(reader: &mut impl Read, limit: usize) -> String {
    let mut buffer = Vec::new();
    let mut chunk = vec![0u8; 8192];
    while buffer.len() < limit {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
        }
    }
    buffer.truncate(limit);
    String::from_utf8_lossy(&buffer).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_archive_selection_prefers_zstd_and_falls_back_to_legacy_zip() {
        let zip_name = "ziva-ai-agent-v3.2.9-godot-v4.2.0-linux-x64.zip";
        let asset = |name: &str| GithubAsset {
            name: name.into(),
            browser_download_url: format!("https://example.test/{name}"),
            digest: Some(format!("sha256:{}", "a".repeat(64))),
        };
        let mut assets = vec![asset(zip_name)];
        assert_eq!(
            preferred_plugin_asset(&assets, zip_name).unwrap().name,
            zip_name
        );
        assets.push(asset("ziva-ai-agent-v3.2.9-godot-v4.2.0-linux-x64.tar.zst"));
        assert!(preferred_plugin_asset(&assets, zip_name)
            .unwrap()
            .name
            .ends_with(".tar.zst"));
        assert!(preferred_plugin_asset(&assets, "missing.zip").is_none());
    }

    fn serve_bytes(body: Vec<u8>, delay: Duration) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/godot.zip", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                line.clear();
            }
            let mut stream = stream;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            for chunk in body.chunks(64 * 1024) {
                std::thread::sleep(delay);
                if stream.write_all(chunk).is_err() {
                    return;
                }
            }
        });
        (url, handle)
    }

    fn godot_download_from(url: &str) -> GodotDownload {
        GodotDownload {
            version: "4.4.1".to_string(),
            asset: "Godot.zip".to_string(),
            download_url: url.to_string(),
            checksum_url: String::new(),
            checksum: String::new(),
            destination: String::new(),
            executable: String::new(),
            dotnet: false,
        }
    }

    #[test]
    fn a_godot_prefetch_hands_over_the_archive_and_its_digest() {
        let body: Vec<u8> = (0..400_000u32).map(|value| (value % 253) as u8).collect();
        let (url, server) = serve_bytes(body.clone(), Duration::ZERO);
        let prefetch = godot_prefetch_for(&godot_download_from(&url)).unwrap();
        let mut updates: Vec<ProgressUpdate> = Vec::new();
        let mut record = |update: &ProgressUpdate| -> std::io::Result<()> {
            updates.push(update.clone());
            Ok(())
        };
        let Download {
            archive: path,
            digest,
            ..
        } = prefetch
            .finish("Downloading Godot 4.4.1", &mut record)
            .unwrap();
        server.join().unwrap();
        let _cleanup = FileGuard(path.clone());
        assert_eq!(fs::read(&path).unwrap(), body);
        let expected: String = <Sha512 as sha2::Digest>::digest(&body)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(digest.unwrap(), expected);
        let last = updates.last().unwrap();
        assert_eq!(last.message, "Downloading Godot 4.4.1");
        assert_eq!(last.bytes_downloaded, Some(body.len() as u64));
    }

    #[test]
    fn a_zstd_plugin_prefetch_hands_over_the_decoded_archive() {
        let content: Vec<u8> = (0..400_000u32).map(|value| (value % 241) as u8).collect();
        let body = archive::tests::zstd_raw(&content);
        let (url, server) = serve_bytes(body.clone(), Duration::ZERO);
        let prefetch = Prefetch::start::<Sha256>(&url, "ziva-installer-plugin", true);
        let mut ignore = |_: &ProgressUpdate| -> std::io::Result<()> { Ok(()) };
        let download = prefetch
            .finish("Downloading Ziva plugin", &mut ignore)
            .unwrap();
        server.join().unwrap();
        let _cleanup = FileGuard(download.archive.clone());
        assert_eq!(fs::read(&download.archive).unwrap(), body);
        assert!(download.digest.is_ok());
        let (decoded, outcome) = download.decoded.unwrap();
        let _decoded_cleanup = FileGuard(decoded.clone());
        outcome.unwrap();
        assert_eq!(fs::read(&decoded).unwrap(), content);
    }

    #[test]
    fn a_plugin_prefetch_serves_only_the_latest_release_from_its_own_source() {
        let body: Vec<u8> = (0..300_000u32).map(|value| (value % 251) as u8).collect();
        let (url, server) = serve_bytes(body.clone(), Duration::ZERO);
        let source = ReleaseSource {
            latest_api_url: "http://127.0.0.1:1/latest".to_string(),
            download_base_url: "http://127.0.0.1:1/dl".to_string(),
        };
        let prefetch = PluginPrefetch {
            source: source.clone(),
            plugin: ArtifactPlan {
                version: "v1.2.3".to_string(),
                asset: "plugin.zip".to_string(),
                download_url: url.clone(),
                checksum: String::new(),
            },
            download: Prefetch::start::<Sha256>(&url, "ziva-installer-plugin", false),
        };

        assert_eq!(
            prefetch.plugin_for(VersionSelector::Latest, &source),
            Some(&prefetch.plugin)
        );
        let exact = VersionSelector::parse("1.2.3").unwrap();
        assert_eq!(prefetch.plugin_for(exact, &source), None);
        let other = ReleaseSource {
            latest_api_url: "http://127.0.0.1:2/latest".to_string(),
            ..source.clone()
        };
        assert_eq!(prefetch.plugin_for(VersionSelector::Latest, &other), None);

        let mut ignore = |_: &ProgressUpdate| -> std::io::Result<()> { Ok(()) };
        let Download {
            archive: path,
            digest,
            ..
        } = prefetch
            .download
            .finish("Downloading Ziva plugin", &mut ignore)
            .unwrap();
        server.join().unwrap();
        let _cleanup = FileGuard(path.clone());
        assert_eq!(fs::read(&path).unwrap(), body);
        let expected: String = <Sha256 as sha2::Digest>::digest(&body)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(digest.unwrap(), expected);
    }

    #[cfg(unix)]
    fn fake_godot(dir: &Path, name: &str, script: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let executable = dir.join(name);
        fs::write(&executable, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        path_string(&executable)
    }

    #[cfg(unix)]
    fn install_staged_godot_fixture(
        script: &str,
        valid_checksum: bool,
    ) -> (tempfile::TempDir, GodotDownload, Result<()>) {
        use sha2::Digest;
        use std::io::Write;

        let tmp = tempfile::tempdir().unwrap();
        let version = Version::parse("4.4.1").unwrap();
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer
            .start_file(
                archived_godot_executable(
                    version,
                    std::env::consts::OS,
                    std::env::consts::ARCH,
                    false,
                )
                .unwrap(),
                zip::write::SimpleFileOptions::default().unix_permissions(0o755),
            )
            .unwrap();
        writer
            .write_all(format!("#!/bin/sh\n{script}\n").as_bytes())
            .unwrap();
        let body = writer.finish().unwrap().into_inner();
        let checksum = format!("{:x}", Sha512::digest(&body));
        let (url, server) = serve_bytes(body, Duration::ZERO);
        let mut download = godot_download_from(&url);
        let destination = tmp.path().join("managed");
        fs::create_dir(&destination).unwrap();
        fs::write(destination.join("previous.txt"), "previous engine").unwrap();
        download.destination = path_string(&destination);
        download.executable = path_string(&managed_executable(&destination));
        download.checksum = if valid_checksum {
            checksum
        } else {
            "0".repeat(128)
        };
        let prefetch = godot_prefetch_for(&download);
        let result = install_managed_godot(&download, &mut |_| Ok(()), prefetch);
        server.join().unwrap();
        (tmp, download, result)
    }

    #[cfg(unix)]
    #[test]
    fn a_staged_godot_slower_than_the_quick_probe_is_installed() {
        let (_tmp, download, result) =
            install_staged_godot_fixture("sleep 6\necho 4.4.1.stable.official.49a5bc7b6", true);
        result.expect("a staged Godot gets the same first-launch budget as an existing editor");
        assert!(Path::new(&download.executable).is_file());
        assert!(!Path::new(&download.destination)
            .join("previous.txt")
            .exists());
    }

    #[cfg(unix)]
    #[test]
    fn rejected_staged_godot_preserves_the_previous_engine() {
        for (script, valid_checksum, expected) in [
            (
                "echo 4.4.1.beta.official.fixture",
                true,
                "GODOT_STAGED_EXECUTABLE_INVALID",
            ),
            (
                "echo 4.1.stable.official.fixture",
                true,
                "GODOT_STAGED_EXECUTABLE_INVALID",
            ),
            (
                "echo startup-failed >&2\nexit 1",
                true,
                "GODOT_STAGED_EXECUTABLE_INVALID",
            ),
            (
                "echo 4.4.2.stable.official.fixture",
                true,
                "GODOT_STAGED_VERSION_MISMATCH",
            ),
            (
                "echo 4.4.1.stable.official.fixture",
                false,
                "GODOT_CHECKSUM_MISMATCH",
            ),
        ] {
            let (_tmp, download, result) = install_staged_godot_fixture(script, valid_checksum);
            assert_eq!(result.unwrap_err().code, expected, "{script}");
            assert_eq!(
                fs::read_to_string(Path::new(&download.destination).join("previous.txt")).unwrap(),
                "previous engine"
            );
            assert!(!Path::new(&download.executable).exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_godot_slower_than_the_quick_probe_is_still_found() {
        let tmp = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let slow = fake_godot(
            tmp.path(),
            "godot",
            "sleep 0.5\necho 4.4.1.stable.official.49a5bc7b6",
        );
        let found = find_godot_among(
            std::slice::from_ref(&slow),
            Duration::from_millis(100),
            Duration::from_secs(10),
            None,
        )
        .expect("a Godot that answers late is still installed");
        assert_eq!(found.path, slow);
        assert_eq!(found.version.to_string(), "4.4.1");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the slow probe is waited on, not relaunched"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_godot_that_answers_in_time_wins_without_waiting_on_a_hung_one() {
        let tmp = tempfile::tempdir().unwrap();
        let fast = fake_godot(tmp.path(), "fast", "echo 4.3.stable.official.77dcf97d8");
        let hung = fake_godot(tmp.path(), "hung", "exec sleep 30");
        let started = Instant::now();
        let found = find_godot_among(
            &[hung, fast.clone()],
            Duration::from_millis(500),
            Duration::from_secs(20),
            None,
        )
        .unwrap();
        assert_eq!(found.path, fast);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn a_godot_that_never_answers_counts_as_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let hung = fake_godot(tmp.path(), "godot", "exec sleep 30");
        let started = Instant::now();
        let found = find_godot_among(
            &[hung],
            Duration::from_millis(100),
            Duration::from_millis(300),
            None,
        );
        assert!(found.is_none());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn no_godot_prefetch_starts_when_the_planned_version_is_installed() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let executable = tmp.path().join("godot");
        fs::write(
            &executable,
            "#!/bin/sh\necho 4.4.1.stable.official.49a5bc7b6\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/godot.zip", listener.local_addr().unwrap());
        let mut download = godot_download_from(&url);
        download.executable = path_string(&executable);
        let deadline = Instant::now() + Duration::from_secs(5);
        while inspect_godot(&download.executable).is_none() {
            assert!(Instant::now() < deadline, "the fake Godot never ran");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(godot_prefetch_for(&download).is_none());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn dropping_a_stalled_godot_prefetch_returns_promptly_and_removes_the_file() {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/godot.zip", listener.local_addr().unwrap());
        let (release, stalled) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                line.clear();
            }
            let mut stream = stream;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                4 * 1024 * 1024
            );
            let _ = stream.write_all(&vec![7u8; 300 * 1024]);
            let _ = stalled.recv();
        });
        let prefetch = Prefetch::start::<Sha512>(&url, "ziva-installer-godot", false);
        let path = prefetch.archive_path.clone();
        while prefetch.state.downloaded.load(AtomicOrdering::Relaxed) == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        let started = Instant::now();
        drop(prefetch);
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(2), "drop took {elapsed:?}");
        assert!(!path.exists());
        release.send(()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn godot_probe_candidates_skip_missing_files_and_duplicate_targets() {
        let dir = std::env::temp_dir().join(format!("ziva-probe-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let real = dir.join("godot");
        fs::write(&real, b"").unwrap();
        let candidates = vec![
            path_string(&dir.join("missing")),
            path_string(&real),
            path_string(&dir.join(".").join("godot")),
            path_string(&dir),
            "flatpak:org.godotengine.Godot".to_string(),
            "flatpak:org.godotengine.Godot".to_string(),
            "snap:godot".to_string(),
        ];
        assert_eq!(
            probe_candidates(candidates),
            vec![
                path_string(&real),
                "flatpak:org.godotengine.Godot".to_string(),
                "snap:godot".to_string(),
            ]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn best_godot_is_the_highest_version_then_the_earliest_candidate() {
        let at = |path: &str, minor: u64| {
            Some(FoundGodot {
                version: Version {
                    major: 4,
                    minor,
                    patch: 0,
                },
                path: path.to_string(),
                dotnet: false,
            })
        };
        let best = pick_best_godot(vec![None, at("/a", 3), at("/b", 4), None, at("/c", 4)]);
        assert_eq!(best.map(|found| found.path), Some("/b".to_string()));
        assert!(pick_best_godot(vec![None, None]).is_none());
    }

    #[test]
    fn open_project_detection_binds_godot_to_the_process_name() {
        let project = "/home/dev/Godot/golfdot";
        assert!(line_reports_godot_project(
            "Godot_v4.2.2-st /opt/Godot_v4.2.2 --editor --path /home/dev/Godot/golfdot",
            project
        ));
        assert!(!line_reports_godot_project(
            "zsh             /bin/zsh -c cd /home/dev/Godot/golfdot/addons",
            project
        ));
        assert!(!line_reports_godot_project(
            "code            /usr/bin/code /home/dev/Godot/golfdot/project.godot",
            project
        ));
        assert!(!line_reports_godot_project(
            "nautilus        nautilus /home/dev/Godot/golfdot",
            project
        ));
        assert!(!line_reports_godot_project(
            "Godot_v4.2.2-st /opt/Godot_v4.2.2 --editor --path /home/dev/Godot/other",
            project
        ));
        assert!(line_reports_godot_project(
            "Godot_v4.2.2-stable_win64.exe \"C:\\Godot\\Godot.exe\" --path C:\\g\\golfdot",
            "C:\\g\\golfdot"
        ));
        assert!(!line_reports_godot_project(
            "Code.exe \"C:\\Program Files\\Code.exe\" C:\\g\\golfdot\\project.godot",
            "C:\\g\\golfdot"
        ));
        assert!(line_reports_godot_project(
            "Godot.exe \"C:\\Godot\\Godot.exe\" --path D:/Downloads/my-project",
            "D:\\Downloads\\my-project"
        ));
    }

    #[test]
    fn open_project_detection_matches_the_whole_project_path() {
        let ignores_case = cfg!(any(windows, target_os = "macos"));
        let godot = |command: &str, project: &str| {
            line_reports_godot_project(&format!("godot {command}"), project)
        };
        let unity = |command: &str, project: &str| {
            line_reports_unity_editor(&format!("Unity {command}"), project)
        };
        for other in ["/x/game2", "/x/game-backup", "/y/x/game", "/x/game's"] {
            assert!(!godot(&format!("/opt/godot --path {other}"), "/x/game"));
            assert!(!unity(
                &format!("/opt/Unity -projectPath {other}"),
                "/x/game"
            ));
        }
        assert!(!godot(
            r#""C:\Godot.exe" --path "C:\g\game 2""#,
            r"C:\g\game"
        ));
        for (command, project) in [
            ("/opt/godot --editor --path /x/Game", "/x/game"),
            (r#""C:\Godot.exe" --path C:/G/Game"#, r"c:\g\game"),
        ] {
            assert_eq!(godot(command, project), ignores_case);
            assert_eq!(unity(command, project), ignores_case);
        }
        for (command, project) in [
            ("/opt/godot --path /x/game/ --editor", "/x/game"),
            ("/opt/godot --path /x/game", "/x/game/"),
            ("/opt/godot --path=/x/game", "/x/game"),
            ("/opt/godot --editor /x/game/project.godot", "/x/game"),
            ("/opt/godot --path /x/my game --editor", "/x/my game"),
            (r#""C:\Godot.exe" --path "C:/g/my game""#, r"C:\g\my game"),
            (
                r#""C:\Godot.exe" "C:\g\my game\project.godot""#,
                "C:/g/my game",
            ),
        ] {
            assert!(godot(command, project), "{command}");
        }
        assert!(unity(
            "/opt/Unity -projectPath /x/my game/ -batchmode",
            "/x/my game"
        ));
    }

    #[cfg(windows)]
    #[test]
    fn running_editor_candidates_block_only_their_project_without_a_file_lock() {
        struct ChildGuard(std::process::Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let system_root = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        for system_dir in ["System32", "SysWOW64"] {
            let source = system_root.join(system_dir).join("cmd.exe");
            if !source.is_file() {
                continue;
            }
            let tmp = tempfile::tempdir().unwrap();
            let executable = tmp.path().join("Godot-process-fixture.exe");
            fs::copy(source, &executable).unwrap();
            let project = tmp.path().join("game with spaces");
            fs::create_dir(&project).unwrap();
            fs::write(project.join("project.godot"), "config_version=5").unwrap();
            let path = path_string(&project);
            let mut command = Command::new(&executable);
            command
                .args(["/d", "/k", "rem", &path])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            no_window(&mut command);
            let mut child = ChildGuard(command.spawn().unwrap());
            assert!(child.0.try_wait().unwrap().is_none());
            assert!(!is_project_locked_on_windows(&path));
            assert!(is_project_open(&path).unwrap());
            assert!(is_project_open(&path.replace('\\', "/").to_ascii_uppercase()).unwrap());
            assert_eq!(
                validate_project(ProjectMode::Existing, &path)
                    .unwrap_err()
                    .code,
                "PROJECT_IN_USE"
            );
            assert!(!is_project_open(&path_string(&tmp.path().join("other"))).unwrap());
            drop(child);
            assert!(!is_project_open(&path).unwrap());
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_moves_once_another_program_closes_a_file_inside_it() {
        let tmp = tempfile::tempdir().unwrap();
        let unpacked = tmp.path().join("unpacked");
        let installed = tmp.path().join("installed");
        fs::create_dir(&unpacked).unwrap();
        fs::write(unpacked.join("ziva.dll"), "library").unwrap();
        let scanned = fs::File::open(unpacked.join("ziva.dll")).unwrap();
        assert!(fs::rename(&unpacked, &installed).is_err());
        let scanner = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(600));
            drop(scanned);
        });

        rename_once_unlocked(&unpacked, &installed).unwrap();

        scanner.join().unwrap();
        assert!(is_file(&installed.join("ziva.dll")));
    }

    #[cfg(windows)]
    #[test]
    fn network_share_paths_keep_their_server_and_share() {
        assert_eq!(
            path_string(Path::new(r"\\?\UNC\server\share\game")),
            r"\\server\share\game"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_lock_probe_says_open_when_project_godot_is_held_exclusively() {
        use std::os::windows::fs::OpenOptionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("game");
        fs::create_dir(&project).unwrap();
        let project_godot = project.join("project.godot");
        fs::write(&project_godot, "config_version=5").unwrap();

        assert!(!is_project_locked_on_windows(&path_string(&project)));

        const FILE_SHARE_READ: u32 = 0x0000_0001;
        const FILE_SHARE_WRITE: u32 = 0x0000_0002;
        let guard = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&project_godot)
            .unwrap();

        assert!(is_project_locked_on_windows(&path_string(&project)));

        drop(guard);
        assert!(!is_project_locked_on_windows(&path_string(&project)));
    }

    #[test]
    fn godot_assets_match_release_targets() {
        let version = Version {
            major: 4,
            minor: 4,
            patch: 1,
        };
        let patch_zero = Version {
            major: 4,
            minor: 4,
            patch: 0,
        };
        assert_eq!(
            godot_asset_name(version, "macos", "aarch64", false).unwrap(),
            "Godot_v4.4.1-stable_macos.arm64.zip"
        );
        assert_eq!(
            godot_asset_name(patch_zero, "linux", "x86_64", false).unwrap(),
            "Godot_v4.4-stable_linux.x86_64.zip"
        );
        assert_eq!(
            godot_asset_name(version, "windows", "x86_64", false).unwrap(),
            "Godot_v4.4.1-stable_win64.exe.zip"
        );
        assert_eq!(
            godot_asset_name(version, "windows", "aarch64", false).unwrap(),
            "Godot_v4.4.1-stable_windows_arm64.exe.zip"
        );
        assert!(godot_asset_name(version, "freebsd", "x86_64", false).is_none());
    }

    #[test]
    fn mac_godot_downloads_match_each_release_layout() {
        let universal = ["universal"].as_slice();
        let per_chip = ["arm64.dSYM", "arm64", "x86_64.dSYM", "x86_64"].as_slice();
        let cases = [
            ("4.7.2", universal, "aarch64", Some("universal")),
            ("4.7.2", universal, "x86_64", Some("universal")),
            ("4.8", per_chip, "aarch64", Some("arm64")),
            ("4.8", per_chip, "x86_64", Some("x86_64")),
            ("4.9", per_chip, "aarch64", Some("arm64")),
            ("4.9", per_chip, "x86_64", Some("x86_64")),
            ("4.9", &per_chip[2..], "aarch64", None),
            ("4.9", &per_chip[..2], "x86_64", None),
        ];
        for (release, chips, arch, expected) in cases {
            let version = stable_godot_version(&format!("{release}-stable")).unwrap();
            let file = |flavor: &str, chip: &str| {
                format!("Godot_v{release}-stable{flavor}_macos.{chip}.zip")
            };
            let assets: Vec<GithubAsset> = chips
                .iter()
                .flat_map(|chip| [file("", chip), file("_mono", chip)])
                .map(|name| GithubAsset {
                    name,
                    browser_download_url: String::new(),
                    digest: None,
                })
                .collect();
            for (dotnet, flavor) in [(false, ""), (true, "_mono")] {
                let name = godot_asset_name(version, "macos", arch, dotnet).unwrap();
                let found = preferred_godot_asset(&assets, &name).map(|asset| asset.name.clone());
                assert_eq!(found, expected.map(|chip| file(flavor, chip)));
            }
        }
    }

    #[test]
    fn project_engine_reads_the_saved_godot_line_and_csharp() {
        let engine = |contents: &str| project_engine(contents);
        assert_eq!(
            engine("[application]\nconfig/name=\"A\"\nconfig/features=PackedStringArray(\"4.3\", \"Forward Plus\")\n"),
            Some(ProjectEngine { major: 4, minor: 3, dotnet: false })
        );
        assert_eq!(
            engine("config/features=PackedStringArray(\"4.4\", \"C#\", \"GL Compatibility\")"),
            Some(ProjectEngine {
                major: 4,
                minor: 4,
                dotnet: true
            })
        );
        assert_eq!(
            engine("config_version=5\n[application]\nconfig/name=\"A\"\n"),
            None
        );
        assert_eq!(
            engine("config_version=4\n\n[application]\nconfig/name=\"A\"\n"),
            Some(ProjectEngine {
                major: 3,
                minor: 0,
                dotnet: false
            })
        );
        assert_eq!(
            engine("config/features=PackedStringArray(\"Forward Plus\")"),
            None
        );
        assert!(!ProjectEngine {
            major: 4,
            minor: 1,
            dotnet: false
        }
        .supported());
        assert!(ProjectEngine {
            major: 4,
            minor: 2,
            dotnet: false
        }
        .supported());
    }

    #[test]
    fn dotnet_assets_and_executables_match_the_mono_archives() {
        let version = Version {
            major: 4,
            minor: 3,
            patch: 0,
        };
        let cases = [
            (
                "linux",
                "x86_64",
                "linux_x86_64",
                "Godot_v4.3-stable_mono_linux_x86_64/Godot_v4.3-stable_mono_linux.x86_64",
            ),
            (
                "linux",
                "aarch64",
                "linux_arm64",
                "Godot_v4.3-stable_mono_linux_arm64/Godot_v4.3-stable_mono_linux.arm64",
            ),
            (
                "windows",
                "x86_64",
                "win64",
                "Godot_v4.3-stable_mono_win64/Godot_v4.3-stable_mono_win64.exe",
            ),
            (
                "windows",
                "aarch64",
                "windows_arm64",
                "Godot_v4.3-stable_mono_windows_arm64/Godot_v4.3-stable_mono_windows_arm64.exe",
            ),
            (
                "macos",
                "aarch64",
                "macos.arm64",
                "Godot_mono.app/Contents/MacOS/Godot",
            ),
        ];
        for (os, arch, platform, executable) in cases {
            assert_eq!(
                godot_asset_name(version, os, arch, true).unwrap(),
                format!("Godot_v4.3-stable_mono_{platform}.zip")
            );
            assert_eq!(
                archived_godot_executable(version, os, arch, true).unwrap(),
                executable
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_dotnet_archive_is_flattened_so_godotsharp_sits_beside_the_editor() {
        let tmp = tempfile::tempdir().unwrap();
        let version = Version {
            major: 4,
            minor: 3,
            patch: 0,
        };
        let executable =
            archived_godot_executable(version, "linux", std::env::consts::ARCH, true).unwrap();
        let archived = tmp.path().join(&executable);
        fs::create_dir_all(archived.parent().unwrap().join("GodotSharp")).unwrap();
        fs::write(&archived, "editor").unwrap();
        normalize_godot_layout(tmp.path(), version, true).unwrap();
        assert_eq!(
            fs::read_to_string(tmp.path().join("Godot")).unwrap(),
            "editor"
        );
        assert!(tmp.path().join("GodotSharp").is_dir());
        assert!(!archived.parent().unwrap().exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_project_engine_only_accepts_its_own_minor_and_flavor() {
        let tmp = tempfile::tempdir().unwrap();
        let newest = fake_godot(tmp.path(), "newest", "echo 4.7.stable.official.5b4e0cb0f");
        let standard = fake_godot(tmp.path(), "standard", "echo 4.3.stable.official.77dcf97d8");
        let mono = fake_godot(
            tmp.path(),
            "mono",
            "echo 4.3.stable.mono.official.77dcf97d8",
        );
        let candidates = [newest.clone(), standard.clone(), mono.clone()];
        let find = |project| {
            find_godot_among(
                &candidates,
                Duration::from_secs(5),
                Duration::from_secs(5),
                project,
            )
            .map(|found| found.path)
        };
        let engine = |minor, dotnet| {
            Some(ProjectEngine {
                major: 4,
                minor,
                dotnet,
            })
        };
        assert_eq!(find(None), Some(newest));
        assert_eq!(find(engine(3, false)), Some(standard));
        assert_eq!(find(engine(3, true)), Some(mono));
        assert_eq!(find(engine(4, false)), None);
    }

    #[test]
    fn archived_executable_matches_the_downloaded_asset() {
        let version = Version {
            major: 4,
            minor: 4,
            patch: 0,
        };
        assert_eq!(
            archived_godot_executable(version, "linux", "x86_64", false).unwrap(),
            "Godot_v4.4-stable_linux.x86_64"
        );
        assert_eq!(
            archived_godot_executable(version, "macos", "aarch64", false).unwrap(),
            "Godot.app/Contents/MacOS/Godot"
        );
    }

    #[test]
    fn stable_godot_versions_only_accept_stable_tags() {
        assert_eq!(
            stable_godot_version("4.4-stable"),
            Some(Version {
                major: 4,
                minor: 4,
                patch: 0
            })
        );
        assert_eq!(
            stable_godot_version("4.4.1-stable"),
            Some(Version {
                major: 4,
                minor: 4,
                patch: 1
            })
        );
        assert_eq!(stable_godot_version("4.5-beta1"), None);
        assert_eq!(stable_godot_version("4.4.1"), None);
    }

    #[test]
    fn checksum_manifest_requires_exact_asset_and_sha512() {
        let digest = "a".repeat(128);
        let other = "b".repeat(128);
        let manifest = format!("{digest}  wanted.zip\n{other} other.zip\ndeadbeef short.zip\n");
        assert_eq!(
            checksum_from_manifest(&manifest, "wanted.zip"),
            Some(digest)
        );
        assert_eq!(checksum_from_manifest(&manifest, "missing.zip"), None);
        assert_eq!(checksum_from_manifest(&manifest, "short.zip"), None);
    }

    #[test]
    fn godot_strings_escape_quotes_and_newlines() {
        assert_eq!(escape_godot_string("say \"hi\"\\n"), "say \\\"hi\\\"\\\\n");
        assert_eq!(escape_godot_string("line\nbreak"), "line\\nbreak");
    }

    #[test]
    fn desktop_exec_paths_escape_shell_and_field_codes() {
        assert_eq!(desktop_exec_path("/opt/g$1/Godot"), "/opt/g\\$1/Godot");
        assert_eq!(desktop_exec_path("/opt/100%/Godot"), "/opt/100%%/Godot");
    }

    #[test]
    fn the_suggested_destination_is_accepted_by_project_creation() {
        let base = tempfile::tempdir().unwrap();
        let (name, path) = suggest_new_project_in(base.path());
        create_project(Path::new(&path), Some(&name)).expect("suggestion must be usable");
        assert!(Path::new(&path).join("project.godot").is_file());
        assert_eq!(suggest_new_project_in(base.path()).0, "My New Game 2");
    }

    #[test]
    fn new_project_creation_is_unicode_safe_and_rejects_non_empty_destinations() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("日本語 project");
        create_project(&project, Some("Création 日本語")).unwrap();
        let content = fs::read_to_string(project.join("project.godot")).unwrap();
        assert!(content.contains("Création 日本語"));
        let error = validate_project(ProjectMode::New, &path_string(&project)).unwrap_err();
        assert_eq!(error.code, "PROJECT_DESTINATION_NOT_EMPTY");
    }

    #[test]
    fn new_project_rollback_only_removes_installer_authored_files() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("game");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("project.godot"), "config_version=5\n").unwrap();
        rollback_new_project(&project, false, &[]);
        assert!(project.join("project.godot").exists());

        let authored = tmp.path().join("authored");
        create_project(&authored, Some("Game")).unwrap();
        rollback_new_project(&authored, true, &[]);
        assert!(!authored.exists());
    }

    #[test]
    fn a_failed_godot_install_leaves_the_new_project_destination_reusable() {
        use sha2::Digest;
        use std::io::Write;

        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        writer
            .start_file("addons/ziva_agent/ziva_agent.gdextension", options)
            .unwrap();
        writer.write_all(b"[configuration]").unwrap();
        writer
            .start_file("addons/ziva_agent/bin/fixture.bin", options)
            .unwrap();
        writer.write_all(b"fixture").unwrap();
        let body = writer.finish().unwrap().into_inner();
        let checksum = format!("{:x}", Sha256::digest(&body));

        for folder_existed in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let engines = tmp.path().join("engines");
            fs::write(&engines, "").unwrap();
            let project = tmp.path().join("MyGame");
            if folder_existed {
                fs::create_dir(&project).unwrap();
            }
            let (url, server) = serve_bytes(body.clone(), Duration::ZERO);
            let plan = InstallationPlan {
                engine: EngineKind::Godot,
                mode: ProjectMode::New,
                project_path: path_string(&project),
                project_name: None,
                plugin: ArtifactPlan {
                    version: "v9.8.7".to_string(),
                    asset: "plugin.zip".to_string(),
                    download_url: url,
                    checksum: checksum.clone(),
                },
                godot: GodotPlan::Download(GodotDownload {
                    destination: path_string(&engines.join("4.4.1")),
                    executable: path_string(&engines.join("4.4.1").join("Godot")),
                    ..godot_download_from("http://127.0.0.1:1/godot.zip")
                }),
                replace_addon: path_string(&project.join("addons").join("ziva_agent")),
                remove_addons: Vec::new(),
                project_file: None,
                create_launch_entry: false,
                launch_entry: None,
                launch: false,
            };
            let mut ignore = |_: &ProgressUpdate| -> std::io::Result<()> { Ok(()) };
            let error = execute(&plan, &mut ignore, None).unwrap_err();
            server.join().unwrap();
            assert_eq!(error.code, "GODOT_INSTALL_FAILED");
            assert_eq!(project.exists(), folder_existed);
            validate_project(ProjectMode::New, &plan.project_path).unwrap();
        }
    }

    #[test]
    fn interrupted_addon_swap_restores_the_previous_payload() {
        let tmp = tempfile::tempdir().unwrap();
        let addons = tmp.path().join("addons");
        let previous = addons.join(".ziva-backup-interrupted").join("previous");
        fs::create_dir_all(&previous).unwrap();
        fs::write(previous.join("ziva_agent.gdextension"), "previous").unwrap();
        let target = addons.join("ziva_agent");
        recover_interrupted_swap(&addons, ".ziva-backup-", &target, "ADDON_RECOVERY_FAILED")
            .unwrap();
        let restored = fs::read_to_string(target.join("ziva_agent.gdextension")).unwrap();
        assert_eq!(restored, "previous");
    }

    #[test]
    fn recovery_prunes_backups_without_clobbering_a_live_target() {
        let tmp = tempfile::tempdir().unwrap();
        let addons = tmp.path().join("addons");
        let target = addons.join("ziva_agent");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("ziva_agent.gdextension"), "current").unwrap();
        let backup = addons.join(".ziva-backup-stale");
        fs::create_dir_all(backup.join("previous")).unwrap();
        recover_interrupted_swap(&addons, ".ziva-backup-", &target, "ADDON_RECOVERY_FAILED")
            .unwrap();
        assert_eq!(
            fs::read_to_string(target.join("ziva_agent.gdextension")).unwrap(),
            "current"
        );
        assert!(!backup.exists());
    }

    #[test]
    fn unity_process_lines_bind_to_the_exact_editor_name() {
        let project = "/home/dev/Unity/game";
        assert!(line_reports_unity_editor(
            "Unity           /opt/unity/Editor/Unity -projectpath /home/dev/Unity/game",
            project
        ));
        assert!(!line_reports_unity_editor(
            "unityhub-bin    /opt/unityhub/unityhub-bin -- --silent -- -projectPath /home/dev/Unity/game",
            project
        ));
        assert!(!line_reports_unity_editor(
            "UnityWebBrowser /pkg/Engine~/UnityWebBrowser.Engine.Cef -cache-path /home/dev/Unity/game/Library",
            project
        ));
        assert!(!line_reports_unity_editor(
            "zsh             /bin/zsh -c cd /home/dev/Unity/game",
            project
        ));
        assert!(!line_reports_unity_editor(
            "Unity           /opt/unity/Editor/Unity -projectpath /home/dev/Unity/other",
            project
        ));
        assert!(line_reports_unity_editor(
            "Unity.exe \"C:\\Editors\\Unity.exe\" -projectPath D:/games/game",
            "D:\\games\\game"
        ));
    }

    #[test]
    fn addon_payload_roots_reuse_validated_names_and_install_both_formats() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        for extension in ["zip", "tar"] {
            for roots in [
                vec!["addons/ziva_agent"],
                vec!["ziva_agent"],
                vec![],
                vec!["addons/ziva_agent", "ziva_agent"],
            ] {
                let path = tmp.path().join(format!("payload.{extension}"));
                let names: Vec<String> = roots
                    .iter()
                    .map(|root| format!("{root}/ziva_agent.gdextension"))
                    .collect();
                if extension == "zip" {
                    let mut writer = zip::ZipWriter::new(fs::File::create(&path).unwrap());
                    for name in &names {
                        writer
                            .start_file(name, zip::write::SimpleFileOptions::default())
                            .unwrap();
                        writer.write_all(b"payload").unwrap();
                    }
                    writer.finish().unwrap();
                } else {
                    let mut writer = tar::Builder::new(fs::File::create(&path).unwrap());
                    for name in &names {
                        let mut header = tar::Header::new_gnu();
                        header.set_mode(0o644);
                        header.set_size(7);
                        header.set_cksum();
                        writer
                            .append_data(&mut header, name, &b"payload"[..])
                            .unwrap();
                    }
                    writer.finish().unwrap();
                }
                if roots.len() != 1 {
                    assert_eq!(
                        validate_addon_archive(&path).err().unwrap().code,
                        "PLUGIN_ARCHIVE_INVALID"
                    );
                    continue;
                }
                let (validated, prefix) = validate_addon_archive(&path).unwrap();
                assert_eq!(prefix, roots[0]);
                let project = tmp.path().join(format!(
                    "project-{extension}-{}",
                    roots[0].replace('/', "-")
                ));
                fs::create_dir_all(project.join("addons/ziva_agent")).unwrap();
                fs::write(project.join("addons/ziva_agent/old.txt"), b"old").unwrap();
                replace_addon_transactionally(&project, &validated, prefix, &[], &mut Vec::new())
                    .unwrap();
                assert_eq!(
                    fs::read(project.join("addons/ziva_agent/ziva_agent.gdextension")).unwrap(),
                    b"payload"
                );
                assert!(!project.join("addons/ziva_agent/old.txt").exists());
                fs::remove_file(&path).unwrap();
                assert_eq!(addon_payload_prefix(validated.names()).unwrap(), roots[0]);
            }
        }
    }
}
