use super::fuzzy;
use crate::installer::types::{EngineKind, SCHEMA_VERSION};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const MAX_RECENT_PROJECTS: usize = 12;
pub const MAX_PLUGIN_RELEASES: usize = 100;
const LAUNCH_COOLDOWN: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectMode {
    Existing,
    New,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallState {
    Idle,
    Installing,
    Success,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectValidation {
    Empty,
    Checking,
    Valid,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionLoadState {
    Idle,
    Loading,
    Loaded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentProject {
    pub name: String,
    pub path: String,
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / (1024.0 * 1024.0))
}

pub const NOT_A_GODOT_PROJECT: &str =
    "This folder is not a Godot project. Pick a folder containing project.godot.";
pub const NOT_A_UNITY_PROJECT: &str =
    "This folder is not a Unity 6000.4+ project. Pick a folder containing Packages/manifest.json.";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormErrors {
    pub project: Option<&'static str>,
    pub project_name: Option<&'static str>,
    pub project_location: Option<&'static str>,
    pub plugin_version: Option<&'static str>,
}

impl FormErrors {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedProject {
    pub project: RecentProject,
    pub score: i32,
    pub name_positions: Vec<usize>,
    pub path_positions: Vec<usize>,
}

const NAME_WEIGHT: i32 = 24;

fn rank(project: &RecentProject, needle: &str) -> RankedProject {
    let name = fuzzy::match_score(&project.name, needle);
    let path = fuzzy::match_score(&project.path, needle);
    let score = match (&name, &path) {
        (None, None) => i32::MIN,
        _ => {
            let name_score = name.as_ref().map_or(i32::MIN, |m| m.score + NAME_WEIGHT);
            let path_score = path.as_ref().map_or(i32::MIN, |m| m.score);
            name_score.max(path_score)
        }
    };
    RankedProject {
        project: project.clone(),
        score,
        name_positions: name.map(|m| m.positions).unwrap_or_default(),
        path_positions: path.map(|m| m.positions).unwrap_or_default(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Install,
    Launch,
    PluginVersions,
}

#[derive(Debug, Clone)]
pub enum WorkerPayload {
    Line(String),
    Exit {
        spawn_failed: bool,
        stderr_tail: String,
    },
}

#[derive(Debug, Clone)]
pub struct WorkerEvent {
    pub job: JobKind,
    pub key: u64,
    pub payload: WorkerPayload,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRequest {
    pub job: JobKind,
    pub key: u64,
    pub subcommand: &'static str,
    pub stdin: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationRequest {
    pub key: u64,
    pub project_path: String,
    pub engine: EngineKind,
}

#[derive(Debug, Clone)]
pub struct InstallerState {
    pub beta_enabled: bool,
    pub engine: EngineKind,
    pub mode: ProjectMode,
    pub advanced_open: bool,
    pub launch_godot: bool,
    pub create_launch_entry: bool,
    pub download_godot: bool,
    pub specific_plugin_version: bool,

    pub project: String,
    pub project_name: String,
    pub project_location: String,
    new_project_parent: Option<PathBuf>,
    pub project_validation: ProjectValidation,
    pub form_errors: FormErrors,
    install_when_validated: bool,
    active_validation_key: u64,

    pub plugin_version_load_state: VersionLoadState,
    pub selected_plugin_version: String,
    pub plugin_version_error: String,
    pub plugin_releases: Vec<String>,

    pub install_state: InstallState,
    install_message: String,
    pub install_error: String,
    pub install_error_code: Option<String>,
    pub installed_project_path: String,
    pub installed_godot_path: String,
    pub installed_editor_version: String,
    pub installed_hub_path: String,
    pub install_step: String,
    launching_hub: bool,

    pub download_active: bool,
    pub download_bytes: u64,
    pub download_total_bytes: u64,

    pub recent_projects: Vec<RecentProject>,
    pub unity_recent_projects: Vec<RecentProject>,

    next_process_key: u64,
    prefetch_install_key: u64,
    active_install_key: u64,
    active_launch_key: u64,
    active_plugin_versions_key: u64,
    launch_had_terminal_event: bool,
    launch_cooldown_until: Option<Instant>,
}

impl Default for InstallerState {
    fn default() -> Self {
        Self {
            beta_enabled: false,
            engine: EngineKind::Godot,
            mode: ProjectMode::Existing,
            advanced_open: false,
            launch_godot: true,
            create_launch_entry: true,
            download_godot: true,
            specific_plugin_version: false,

            project: String::new(),
            project_name: String::new(),
            project_location: String::new(),
            new_project_parent: None,
            project_validation: ProjectValidation::Empty,
            form_errors: FormErrors::default(),
            install_when_validated: false,
            active_validation_key: 0,

            plugin_version_load_state: VersionLoadState::Idle,
            selected_plugin_version: String::new(),
            plugin_version_error: String::new(),
            plugin_releases: Vec::new(),

            install_state: InstallState::Idle,
            install_message: String::new(),
            install_error: String::new(),
            install_error_code: None,
            installed_project_path: String::new(),
            installed_godot_path: String::new(),
            installed_editor_version: String::new(),
            installed_hub_path: String::new(),
            install_step: String::new(),
            launching_hub: false,

            download_active: false,
            download_bytes: 0,
            download_total_bytes: 0,

            recent_projects: Vec::new(),
            unity_recent_projects: Vec::new(),

            next_process_key: 1000,
            prefetch_install_key: 0,
            active_install_key: 0,
            active_launch_key: 0,
            active_plugin_versions_key: 0,
            launch_had_terminal_event: false,
            launch_cooldown_until: None,
        }
    }
}

#[derive(Debug, Default, serde::Deserialize)]
struct WireError {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Debug, Default, serde::Deserialize)]
struct WireGodotPlan {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    executable: Option<String>,
}

#[derive(Debug, Default, serde::Deserialize)]
struct WirePlan {
    #[serde(default)]
    project_path: String,
    #[serde(default)]
    godot: WireGodotPlan,
    #[serde(default)]
    editor_executable: Option<String>,
    #[serde(default)]
    editor_version: Option<String>,
    #[serde(default)]
    hub_executable: Option<String>,
    #[serde(default)]
    launch: bool,
}

#[derive(Debug, Default, serde::Deserialize)]
struct WireInstallResult {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    plan: WirePlan,
    #[serde(default)]
    warnings: Vec<String>,
}

#[derive(Debug, serde::Deserialize)]
struct WireInstallEvent {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    error: Option<WireError>,
    #[serde(default)]
    result: Option<WireInstallResult>,
    #[serde(default)]
    step: Option<u8>,
    #[serde(rename = "stepCount", default)]
    step_count: Option<u8>,
    #[serde(rename = "bytesDownloaded", default)]
    bytes_downloaded: Option<u64>,
    #[serde(rename = "bytesTotal", default)]
    bytes_total: Option<u64>,
}

#[derive(Debug, Default, serde::Deserialize)]
struct WireVersionsResult {
    #[serde(default)]
    versions: Vec<String>,
}

#[derive(Debug, serde::Deserialize)]
struct WireVersionsEvent {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    result: Option<WireVersionsResult>,
    #[serde(default)]
    error: Option<WireError>,
}

#[derive(Debug, serde::Deserialize)]
struct WireLaunchEvent {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    error: Option<WireError>,
}

#[derive(serde::Serialize)]
struct InstallWireRequest<'a> {
    #[serde(rename = "schemaVersion")]
    schema_version: u8,
    engine: &'static str,
    mode: &'static str,
    #[serde(rename = "projectPath")]
    project_path: &'a str,
    #[serde(rename = "projectName", skip_serializing_if = "Option::is_none")]
    project_name: Option<&'a str>,
    #[serde(rename = "pluginVersion")]
    plugin_version: &'a str,
    launch: bool,
    #[serde(rename = "createLaunchEntry")]
    create_launch_entry: bool,
    #[serde(rename = "downloadGodot")]
    download_godot: bool,
}

#[derive(serde::Serialize)]
struct UnityInstallWireRequest<'a> {
    #[serde(rename = "schemaVersion")]
    schema_version: u8,
    engine: &'static str,
    mode: &'static str,
    #[serde(rename = "projectPath")]
    project_path: &'a str,
    #[serde(rename = "pluginVersion")]
    plugin_version: &'a str,
}

#[derive(serde::Serialize)]
struct LaunchWireRequest<'a> {
    #[serde(rename = "schemaVersion")]
    schema_version: u8,
    engine: &'static str,
    #[serde(rename = "godotPath")]
    godot_path: &'a str,
    #[serde(rename = "projectPath")]
    project_path: &'a str,
}

impl InstallerState {
    pub fn is_existing(&self) -> bool {
        self.mode == ProjectMode::Existing
    }

    pub fn is_unity(&self) -> bool {
        self.engine == EngineKind::Unity
    }

    fn not_a_project_error(&self) -> &'static str {
        match self.engine {
            EngineKind::Godot => NOT_A_GODOT_PROJECT,
            EngineKind::Unity => NOT_A_UNITY_PROJECT,
        }
    }

    pub fn is_installing(&self) -> bool {
        self.install_state == InstallState::Installing
    }

    pub fn is_success(&self) -> bool {
        self.install_state == InstallState::Success
    }

    pub fn is_failed(&self) -> bool {
        self.install_state == InstallState::Failed
    }

    pub fn is_project_checking(&self) -> bool {
        self.mode == ProjectMode::Existing && self.project_validation == ProjectValidation::Checking
    }

    pub fn is_loading_plugin_versions(&self) -> bool {
        self.specific_plugin_version && self.plugin_version_load_state == VersionLoadState::Loading
    }

    pub fn has_plugin_versions(&self) -> bool {
        self.specific_plugin_version
            && self.plugin_version_load_state == VersionLoadState::Loaded
            && !self.plugin_releases.is_empty()
    }

    pub fn plugin_versions_failed(&self) -> bool {
        self.specific_plugin_version && self.plugin_version_load_state == VersionLoadState::Failed
    }

    pub fn has_download_progress(&self) -> bool {
        self.download_active
    }

    pub fn has_download_total(&self) -> bool {
        self.download_active && self.download_total_bytes > 0
    }

    pub fn download_progress_fraction(&self) -> f32 {
        if self.download_total_bytes == 0 {
            return 0.0;
        }
        (self.download_bytes as f32 / self.download_total_bytes as f32).min(1.0)
    }

    pub fn download_size_label(&self) -> String {
        if !self.download_active {
            return String::new();
        }
        if self.download_total_bytes > 0 {
            format!(
                "{} / {} MB",
                megabytes(self.download_bytes),
                megabytes(self.download_total_bytes)
            )
        } else if self.download_bytes > 0 {
            format!("{} MB", megabytes(self.download_bytes))
        } else {
            String::new()
        }
    }

    pub fn download_percent_label(&self) -> String {
        if self.download_total_bytes == 0 {
            return String::new();
        }
        let percent =
            ((self.download_bytes as u128 * 100) / self.download_total_bytes as u128).min(100);
        format!("{percent}%")
    }

    pub fn install_step_label(&self) -> &str {
        &self.install_step
    }

    pub fn reached(&self) -> String {
        let project_chosen = match self.mode {
            ProjectMode::Existing => self.project_validation == ProjectValidation::Valid,
            ProjectMode::New => !self.project_location.trim().is_empty(),
        };
        match self.install_state {
            InstallState::Idle if project_chosen => "project".to_string(),
            InstallState::Idle => "window".to_string(),
            _ => format!(
                "install_{}",
                self.install_step.split('/').next().unwrap_or_default()
            ),
        }
    }

    pub fn install_message(&self) -> &str {
        if self.install_message.is_empty() {
            "Preparing installation"
        } else {
            &self.install_message
        }
    }

    pub fn install_button_label(&self) -> &'static str {
        match self.install_state {
            InstallState::Installing => "Installing Ziva...",
            InstallState::Success => "Installation complete",
            _ => {
                if self.mode == ProjectMode::New {
                    "Create project and install"
                } else if self.is_unity() {
                    "Install Ziva for Unity"
                } else {
                    "Install Ziva"
                }
            }
        }
    }

    pub fn can_submit(&self) -> bool {
        self.install_state == InstallState::Idle
    }

    fn check_form(&self) -> FormErrors {
        let mut errors = FormErrors::default();
        if self.mode == ProjectMode::Existing {
            errors.project = match self.project_validation {
                ProjectValidation::Valid => None,
                ProjectValidation::Invalid => Some(self.not_a_project_error()),
                ProjectValidation::Checking => Some(""),
                ProjectValidation::Empty => Some(if self.is_unity() {
                    "Choose the Unity project to install into."
                } else {
                    "Choose the Godot project to install into."
                }),
            };
        } else {
            if !self.is_unity() && self.project_name.trim().is_empty() {
                errors.project_name = Some("Give the new project a name.");
            }
            if self.project_location.trim().is_empty() {
                errors.project_location = Some("Choose where to create the project.");
            }
        }
        if self.specific_plugin_version && self.selected_plugin_version.is_empty() {
            errors.plugin_version = Some("Choose a plugin version to install.");
        }
        errors
    }

    pub fn ranked_recent_projects(&self) -> Vec<RankedProject> {
        let needle = self.project.trim();
        let source = if self.is_unity() {
            &self.unity_recent_projects
        } else {
            &self.recent_projects
        };
        let mut ranked: Vec<RankedProject> =
            source.iter().map(|project| rank(project, needle)).collect();
        ranked.sort_by_key(|b| std::cmp::Reverse(b.score));
        ranked
    }

    pub fn can_open_project(&self) -> bool {
        self.can_open_project_at(Instant::now())
    }

    fn can_open_project_at(&self, now: Instant) -> bool {
        self.active_launch_key == 0
            && self.launch_cooldown_until.is_none_or(|until| now >= until)
            && !self.installed_godot_path.is_empty()
            && !self.installed_project_path.is_empty()
    }

    pub fn launch_cooldown_remaining(&self) -> Option<Duration> {
        self.launch_cooldown_until
            .and_then(|until| until.checked_duration_since(Instant::now()))
    }
}

impl InstallerState {
    fn take_process_key(&mut self) -> u64 {
        self.next_process_key = self.next_process_key.wrapping_add(1);
        if self.next_process_key == 0 {
            self.next_process_key = 1;
        }
        self.next_process_key
    }

    pub fn set_unity_recent_projects(&mut self, projects: Vec<RecentProject>) {
        self.unity_recent_projects = projects;
        self.unity_recent_projects.truncate(MAX_RECENT_PROJECTS);
    }

    pub fn show_new_project(&mut self) {
        self.mode = ProjectMode::New;
    }

    pub fn is_new_project(&self) -> bool {
        self.mode == ProjectMode::New
    }

    pub fn new_project_form_is_empty(&self) -> bool {
        self.project_name.trim().is_empty() && self.project_location.trim().is_empty()
    }

    pub fn set_new_project_suggestion(&mut self, name: String, location: String) {
        self.new_project_parent = PathBuf::from(&location).parent().map(PathBuf::from);
        self.project_name = name;
        self.project_location = location;
        self.form_errors.project_name = None;
        self.form_errors.project_location = None;
    }

    pub fn project_name_changed(&mut self) {
        self.form_errors.project_name = None;
        let Some(parent) = &self.new_project_parent else {
            return;
        };
        if Path::new(&self.project_name).file_name() != Some(self.project_name.as_ref()) {
            return;
        }
        self.project_location = parent.join(&self.project_name).display().to_string();
    }

    pub fn project_location_changed(&mut self) {
        self.new_project_parent = None;
        self.form_errors.project_location = None;
    }

    pub fn show_existing_project(&mut self) {
        self.mode = ProjectMode::Existing;
    }

    pub fn toggle_beta(&mut self) -> Option<ValidationRequest> {
        self.beta_enabled = !self.beta_enabled;
        if !self.beta_enabled && self.is_unity() {
            return self.select_engine(EngineKind::Godot);
        }
        None
    }

    pub fn select_engine(&mut self, engine: EngineKind) -> Option<ValidationRequest> {
        if self.engine == engine {
            return None;
        }
        self.engine = engine;
        self.specific_plugin_version = false;
        self.plugin_version_load_state = VersionLoadState::Idle;
        self.plugin_releases.clear();
        self.selected_plugin_version.clear();
        self.active_plugin_versions_key = 0;
        self.form_errors = FormErrors::default();
        self.request_project_validation()
    }

    pub fn request_project_validation(&mut self) -> Option<ValidationRequest> {
        self.form_errors.project = None;
        let path = self.project.trim().to_string();
        if path.is_empty() {
            self.install_when_validated = false;
            self.project_validation = ProjectValidation::Empty;
            self.active_validation_key = 0;
            return None;
        }
        let key = self.take_process_key();
        self.active_validation_key = key;
        self.project_validation = ProjectValidation::Checking;
        Some(ValidationRequest {
            key,
            project_path: path,
            engine: self.engine,
        })
    }

    pub fn apply_project_validation(&mut self, key: u64, valid: bool) -> Option<JobRequest> {
        if key != self.active_validation_key {
            return None;
        }
        self.active_validation_key = 0;
        self.project_validation = if valid {
            ProjectValidation::Valid
        } else {
            ProjectValidation::Invalid
        };
        self.form_errors.project = (!valid).then_some(self.not_a_project_error());
        if self.install_when_validated {
            self.install_when_validated = false;
            return self.start_installation();
        }
        None
    }

    pub fn select_recent_project(&mut self, path: String) -> Option<ValidationRequest> {
        self.mode = ProjectMode::Existing;
        self.project = path;
        self.request_project_validation()
    }

    pub fn toggle_specific_plugin_version(&mut self) -> Option<JobRequest> {
        self.specific_plugin_version = !self.specific_plugin_version;
        if self.specific_plugin_version {
            return self.load_plugin_versions();
        }
        if self.active_plugin_versions_key != 0 {
            self.active_plugin_versions_key = 0;
            self.plugin_version_load_state = VersionLoadState::Idle;
        }
        None
    }

    pub fn load_plugin_versions(&mut self) -> Option<JobRequest> {
        if self.plugin_version_load_state == VersionLoadState::Loaded
            || self.active_plugin_versions_key != 0
        {
            return None;
        }
        let key = self.take_process_key();
        self.active_plugin_versions_key = key;
        self.plugin_version_load_state = VersionLoadState::Loading;
        self.plugin_version_error.clear();
        let stdin = format!(
            "{{\"schemaVersion\":{SCHEMA_VERSION},\"engine\":\"{}\"}}\n",
            self.engine.as_str()
        );
        Some(JobRequest {
            job: JobKind::PluginVersions,
            key,
            subcommand: "list-plugin-versions",
            stdin,
        })
    }

    pub fn retry_plugin_versions(&mut self) -> Option<JobRequest> {
        self.load_plugin_versions()
    }

    pub fn start_prefetch(&mut self) -> JobRequest {
        let key = self.take_process_key();
        self.prefetch_install_key = key;
        JobRequest {
            job: JobKind::Install,
            key,
            subcommand: "install-prefetch",
            stdin: String::new(),
        }
    }

    pub fn cancel_prefetch(&mut self) {
        self.prefetch_install_key = 0;
    }

    pub fn start_installation(&mut self) -> Option<JobRequest> {
        if !self.can_submit() {
            return None;
        }
        let errors = self.check_form();
        if !errors.is_empty() {
            if self.project_validation == ProjectValidation::Checking
                && self.mode == ProjectMode::Existing
            {
                self.install_when_validated = true;
                return None;
            }
            if errors.plugin_version.is_some() {
                self.advanced_open = true;
            }
            self.form_errors = errors;
            return None;
        }
        self.form_errors = FormErrors::default();
        let is_new = self.mode == ProjectMode::New;
        let plugin_version = if self.specific_plugin_version {
            self.selected_plugin_version.as_str()
        } else {
            "latest"
        };
        let encoded = if self.is_unity() {
            serde_json::to_string(&UnityInstallWireRequest {
                schema_version: SCHEMA_VERSION,
                engine: "unity",
                mode: if is_new { "new" } else { "existing" },
                project_path: if is_new {
                    &self.project_location
                } else {
                    &self.project
                },
                plugin_version,
            })
        } else {
            serde_json::to_string(&InstallWireRequest {
                schema_version: SCHEMA_VERSION,
                engine: "godot",
                mode: if is_new { "new" } else { "existing" },
                project_path: if is_new {
                    &self.project_location
                } else {
                    &self.project
                },
                project_name: if is_new {
                    Some(self.project_name.as_str())
                } else {
                    None
                },
                plugin_version,
                launch: self.launch_godot,
                create_launch_entry: self.create_launch_entry,
                download_godot: self.download_godot,
            })
        };
        let Ok(stdin) = encoded else {
            self.install_state = InstallState::Failed;
            self.install_error = "Could not encode the installation request.".to_string();
            self.install_error_code = Some("REQUEST_ENCODE_FAILED".to_string());
            return None;
        };
        self.advanced_open = false;
        self.install_state = InstallState::Installing;
        self.install_message = "Resolving installation plan".to_string();
        self.install_error.clear();
        self.install_error_code = None;
        self.download_active = false;
        self.install_step = if self.is_unity() { "1/4" } else { "1/6" }.to_string();
        let key = match std::mem::take(&mut self.prefetch_install_key) {
            0 => self.take_process_key(),
            key => key,
        };
        self.active_install_key = key;
        Some(JobRequest {
            job: JobKind::Install,
            key,
            subcommand: "install",
            stdin: format!("{stdin}\n"),
        })
    }

    fn editor_name(&self) -> &'static str {
        match self.engine {
            EngineKind::Godot => "Godot",
            EngineKind::Unity => "Unity",
        }
    }

    fn launch_target_name(&self) -> &'static str {
        if self.launching_hub {
            "Unity Hub"
        } else {
            self.editor_name()
        }
    }

    pub fn has_editor_to_open(&self) -> bool {
        !self.installed_godot_path.is_empty() && !self.installed_project_path.is_empty()
    }

    pub fn has_hub_to_open(&self) -> bool {
        !self.installed_hub_path.is_empty() && !self.installed_project_path.is_empty()
    }

    pub fn can_open_hub(&self) -> bool {
        self.active_launch_key == 0
            && self
                .launch_cooldown_until
                .is_none_or(|until| Instant::now() >= until)
            && self.has_hub_to_open()
    }

    pub fn missing_editor_label(&self) -> String {
        if self.installed_editor_version.is_empty() {
            "Unity editor not installed".to_string()
        } else {
            format!("Unity {} not installed", self.installed_editor_version)
        }
    }

    pub fn open_installed_project(&mut self) -> Option<JobRequest> {
        self.start_launch(false)
    }

    pub fn open_unity_hub(&mut self) -> Option<JobRequest> {
        self.start_launch(true)
    }

    fn start_launch(&mut self, via_hub: bool) -> Option<JobRequest> {
        if self.active_launch_key != 0
            || self
                .launch_cooldown_until
                .is_some_and(|until| Instant::now() < until)
        {
            return None;
        }
        let executable = if via_hub {
            &self.installed_hub_path
        } else {
            &self.installed_godot_path
        };
        if executable.is_empty() || self.installed_project_path.is_empty() {
            let target = if via_hub {
                "Unity Hub"
            } else {
                self.editor_name()
            };
            self.install_message = format!("The {target} or project path is unavailable.");
            return None;
        }
        let request = LaunchWireRequest {
            schema_version: SCHEMA_VERSION,
            engine: if via_hub {
                "unity-hub"
            } else {
                self.engine.as_str()
            },
            godot_path: executable,
            project_path: &self.installed_project_path,
        };
        let stdin = serde_json::to_string(&request).ok()?;
        self.launching_hub = via_hub;
        let key = self.take_process_key();
        self.active_launch_key = key;
        self.launch_had_terminal_event = false;
        self.install_message = if via_hub {
            "Opening Unity Hub...".to_string()
        } else {
            format!("Opening project in {}...", self.editor_name())
        };
        Some(JobRequest {
            job: JobKind::Launch,
            key,
            subcommand: "launch",
            stdin: format!("{stdin}\n"),
        })
    }

    pub fn reset(&mut self) -> Vec<u64> {
        let mut cancelled = Vec::new();
        for key in [self.active_install_key, self.active_launch_key] {
            if key != 0 {
                cancelled.push(key);
            }
        }
        self.active_install_key = 0;
        self.active_launch_key = 0;
        self.launch_cooldown_until = None;
        self.install_state = InstallState::Idle;
        self.download_active = false;
        self.install_message.clear();
        self.install_error.clear();
        self.install_error_code = None;
        self.installed_project_path.clear();
        self.installed_godot_path.clear();
        self.installed_editor_version.clear();
        self.installed_hub_path.clear();
        self.launching_hub = false;
        cancelled
    }

    pub fn apply(&mut self, event: WorkerEvent) {
        let active = match event.job {
            JobKind::Install => self.active_install_key,
            JobKind::Launch => self.active_launch_key,
            JobKind::PluginVersions => self.active_plugin_versions_key,
        };
        if event.key != active {
            return;
        }
        match (event.job, event.payload) {
            (JobKind::Install, WorkerPayload::Line(line)) => self.handle_install_line(&line),
            (
                JobKind::Install,
                WorkerPayload::Exit {
                    spawn_failed,
                    stderr_tail,
                },
            ) => self.handle_install_exit(spawn_failed, &stderr_tail),
            (JobKind::PluginVersions, WorkerPayload::Line(line)) => {
                self.handle_plugin_versions_line(&line)
            }
            (JobKind::PluginVersions, WorkerPayload::Exit { stderr_tail, .. }) => {
                self.handle_plugin_versions_exit(&stderr_tail)
            }
            (JobKind::Launch, WorkerPayload::Line(line)) => self.handle_launch_line(&line),
            (JobKind::Launch, WorkerPayload::Exit { spawn_failed, .. }) => {
                self.handle_launch_exit(spawn_failed)
            }
        }
    }

    fn handle_install_line(&mut self, line: &str) {
        let Ok(event) = serde_json::from_str::<WireInstallEvent>(line) else {
            return;
        };
        match event.kind.as_str() {
            "progress" => {
                if let Some(message) = &event.message {
                    self.install_message = message.clone();
                }
                if let Some(step) = event.step {
                    self.install_step = format!("{step}/{}", event.step_count.unwrap_or(6));
                }
                let is_download_stage = event
                    .message
                    .as_deref()
                    .map(|message| {
                        message.starts_with("Downloading Godot")
                            || message.starts_with("Downloading Ziva plugin")
                    })
                    .unwrap_or(false);
                self.download_active = event.bytes_downloaded.is_some() || is_download_stage;
                self.download_bytes = event.bytes_downloaded.unwrap_or(0);
                self.download_total_bytes = event.bytes_total.unwrap_or(0);
            }
            "result" => {
                self.install_state = InstallState::Success;
                self.download_active = false;
                if let Some(result) = &event.result {
                    self.install_error_code = result.code.clone();
                    self.installed_project_path = result.plan.project_path.clone();
                    self.installed_godot_path = result
                        .plan
                        .godot
                        .path
                        .clone()
                        .or_else(|| result.plan.godot.executable.clone())
                        .or_else(|| result.plan.editor_executable.clone())
                        .unwrap_or_default();
                    self.installed_editor_version =
                        result.plan.editor_version.clone().unwrap_or_default();
                    self.installed_hub_path =
                        result.plan.hub_executable.clone().unwrap_or_default();
                    if result.plan.launch && event.status.as_deref() == Some("success") {
                        self.launch_cooldown_until = Some(Instant::now() + LAUNCH_COOLDOWN);
                    }
                    if let Some(warning) = result.warnings.first() {
                        self.install_message = format!("Installed with warning: {warning}");
                        return;
                    }
                }
                if let Some(status) = &event.status {
                    self.install_message = if status == "partial_success" {
                        "Ziva was installed, but Godot could not be launched.".to_string()
                    } else if self.is_unity() {
                        "Ziva is installed. Open the project and pick Window > Ziva.".to_string()
                    } else {
                        "Ziva installation complete.".to_string()
                    };
                }
            }
            "error" => {
                self.install_state = InstallState::Failed;
                self.download_active = false;
                if let Some(error) = &event.error {
                    let code = error.code.as_deref().unwrap_or("INSTALL_FAILED");
                    let message = error.message.as_deref().unwrap_or("Installation failed");
                    self.install_error = format!("{code}: {message}");
                    self.install_error_code = Some(code.to_string());
                }
            }
            _ => {}
        }
    }

    fn handle_install_exit(&mut self, spawn_failed: bool, stderr_tail: &str) {
        self.active_install_key = 0;
        if self.install_state != InstallState::Installing {
            return;
        }
        self.install_state = InstallState::Failed;
        self.download_active = false;
        self.install_error_code = Some(if spawn_failed {
            "WORKER_NOT_STARTED".to_string()
        } else {
            "WORKER_EXITED".to_string()
        });
        self.install_error = if spawn_failed {
            "Could not start the installer core. Reinstall Ziva Installer.".to_string()
        } else if !stderr_tail.trim().is_empty() {
            stderr_tail.trim().to_string()
        } else {
            "The installer core exited without returning a result.".to_string()
        };
    }

    fn handle_plugin_versions_line(&mut self, line: &str) {
        let Ok(event) = serde_json::from_str::<WireVersionsEvent>(line) else {
            self.active_plugin_versions_key = 0;
            self.plugin_version_load_state = VersionLoadState::Failed;
            self.plugin_version_error = "GitHub returned an invalid release list.".to_string();
            return;
        };
        match event.kind.as_str() {
            "error" => {
                self.active_plugin_versions_key = 0;
                self.plugin_version_load_state = VersionLoadState::Failed;
                self.plugin_version_error = event
                    .error
                    .and_then(|error| error.message)
                    .unwrap_or_else(|| "Could not load plugin releases from GitHub.".to_string());
            }
            "result" => {
                let Some(result) = event.result else {
                    return;
                };
                self.active_plugin_versions_key = 0;
                self.plugin_releases = result.versions;
                self.plugin_releases.truncate(MAX_PLUGIN_RELEASES);
                if self.plugin_releases.is_empty() {
                    self.plugin_version_load_state = VersionLoadState::Failed;
                    self.plugin_version_error =
                        "GitHub returned no stable plugin releases.".to_string();
                    return;
                }
                self.plugin_version_load_state = VersionLoadState::Loaded;
                self.selected_plugin_version = self.plugin_releases[0].clone();
            }
            _ => {}
        }
    }

    fn handle_plugin_versions_exit(&mut self, stderr_tail: &str) {
        self.active_plugin_versions_key = 0;
        self.plugin_version_load_state = VersionLoadState::Failed;
        self.plugin_version_error = if !stderr_tail.trim().is_empty() {
            stderr_tail.trim().to_string()
        } else {
            "Could not load plugin releases from GitHub.".to_string()
        };
    }

    fn handle_launch_line(&mut self, line: &str) {
        let target = self.launch_target_name();
        let Ok(event) = serde_json::from_str::<WireLaunchEvent>(line) else {
            self.install_message =
                format!("Could not open {target}: installer core returned an invalid response.");
            return;
        };
        match event.kind.as_str() {
            "error" => {
                self.launch_had_terminal_event = true;
                if let Some(error) = event.error {
                    let message = error.message.unwrap_or_else(|| "unknown error".to_string());
                    self.install_message = format!("Could not open {target}: {message}");
                }
            }
            "result" => {
                self.launch_had_terminal_event = true;
                self.launch_cooldown_until = Some(Instant::now() + LAUNCH_COOLDOWN);
                self.install_message = if self.launching_hub {
                    "Unity Hub opened.".to_string()
                } else {
                    format!("Project opened in {target}.")
                };
            }
            _ => {}
        }
    }

    fn handle_launch_exit(&mut self, spawn_failed: bool) {
        self.active_launch_key = 0;
        let target = self.launch_target_name();
        if spawn_failed {
            self.install_message = format!("Could not start the installer core to open {target}.");
        } else if !self.launch_had_terminal_event {
            self.install_message = format!(
                "Could not open {target}: installer core exited without a complete response."
            );
        }
    }
}
