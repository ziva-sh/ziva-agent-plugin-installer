use std::cmp::Ordering;
use std::fmt;

pub const SCHEMA_VERSION: u8 = 1;
pub const STEP_COUNT: u8 = 6;
pub const UNITY_STEP_COUNT: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ErrorKind {
    Validation,
    Operational,
}

impl ErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorKind::Validation => "validation",
            ErrorKind::Operational => "operational",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct InstallerError {
    pub code: String,
    pub message: String,
    pub kind: ErrorKind,
}

impl InstallerError {
    pub fn validation(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            kind: ErrorKind::Validation,
        }
    }

    pub fn operational(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            kind: ErrorKind::Operational,
        }
    }
}

impl fmt::Display for InstallerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

pub type Result<T> = std::result::Result<T, InstallerError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    pub fn parse(value: &str) -> Option<Version> {
        let mut parts = value.split('.');
        let major = parts.next()?;
        let minor = parts.next()?;
        let patch = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        if !valid_numeric_identifier(major)
            || !valid_numeric_identifier(minor)
            || !valid_numeric_identifier(patch)
        {
            return None;
        }
        Some(Version {
            major: major.parse().ok()?,
            minor: minor.parse().ok()?,
            patch: patch.parse().ok()?,
        })
    }
}

fn valid_numeric_identifier(value: &str) -> bool {
    if value.is_empty() || (value.len() > 1 && value.starts_with('0')) {
        return false;
    }
    value.bytes().all(|byte| byte.is_ascii_digit())
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionSelector {
    Latest,
    Exact(Version),
}

impl VersionSelector {
    pub fn parse(value: &str) -> Result<VersionSelector> {
        if value == "latest" {
            return Ok(VersionSelector::Latest);
        }
        let normalized = value.strip_prefix('v').unwrap_or(value);
        Version::parse(normalized)
            .map(VersionSelector::Exact)
            .ok_or_else(|| {
                InstallerError::validation(
                    "INVALID_VERSION",
                    "version is not 'latest' or an exact stable version",
                )
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectMode {
    Existing,
    New,
}

impl ProjectMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ProjectMode::Existing => "existing",
            ProjectMode::New => "new",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineKind {
    Godot,
    Unity,
}

impl EngineKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EngineKind::Godot => "godot",
            EngineKind::Unity => "unity",
        }
    }
}

#[derive(Debug, Clone)]
pub struct InstallRequest {
    pub engine: EngineKind,
    pub mode: ProjectMode,
    pub project_path: String,
    pub project_name: Option<String>,
    pub plugin_version: VersionSelector,
    pub godot_version: Option<VersionSelector>,
    pub godot_path: Option<String>,
    pub download_godot: bool,
    pub launch: bool,
    pub create_launch_entry: bool,
}

pub const DEFAULT_PLUGIN_API: &str = "https://ziva.sh/api/releases/plugin/latest";
const INSTALL_SCRIPT_PLUGIN_API: &str =
    "https://api.github.com/repos/ziva-sh/ziva-agent-plugin-godot/releases/latest";
pub const DEFAULT_PLUGIN_DOWNLOAD: &str =
    "https://github.com/ziva-sh/ziva-agent-plugin-godot/releases/download";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseSource {
    pub latest_api_url: String,
    pub download_base_url: String,
}

impl Default for ReleaseSource {
    fn default() -> Self {
        Self {
            latest_api_url: DEFAULT_PLUGIN_API.to_string(),
            download_base_url: DEFAULT_PLUGIN_DOWNLOAD.to_string(),
        }
    }
}

impl ReleaseSource {
    pub fn from_env() -> Self {
        let mut source = ReleaseSource::default();
        if let Ok(value) = std::env::var("ZIVA_PLUGIN_RELEASE_API_URL") {
            if !value.is_empty() && value != INSTALL_SCRIPT_PLUGIN_API {
                source.latest_api_url = value;
            }
        }
        if let Ok(value) = std::env::var("ZIVA_PLUGIN_DOWNLOAD_BASE_URL") {
            if !value.is_empty() {
                source.download_base_url = value;
            }
        }
        source
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactPlan {
    pub version: String,
    pub asset: String,
    pub download_url: String,
    pub checksum: String,
}

#[derive(Debug, Clone)]
pub struct GodotDownload {
    pub version: String,
    pub asset: String,
    pub download_url: String,
    pub checksum_url: String,
    pub checksum: String,
    pub destination: String,
    pub executable: String,
    pub dotnet: bool,
}

#[derive(Debug, Clone)]
pub enum GodotPlan {
    Reuse { version: String, path: String },
    Download(GodotDownload),
    Missing,
}

impl GodotPlan {
    pub fn executable(&self) -> Option<&str> {
        match self {
            GodotPlan::Reuse { path, .. } => Some(path),
            GodotPlan::Download(download) => Some(&download.executable),
            GodotPlan::Missing => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct InstallationPlan {
    pub engine: EngineKind,
    pub mode: ProjectMode,
    pub project_path: String,
    pub project_name: Option<String>,
    pub plugin: ArtifactPlan,
    pub godot: GodotPlan,
    pub replace_addon: String,
    pub remove_addons: Vec<String>,
    pub project_file: Option<String>,
    pub create_launch_entry: bool,
    pub launch_entry: Option<String>,
    pub launch: bool,
}

#[derive(Debug, Clone)]
pub struct UnityInstallationPlan {
    pub mode: ProjectMode,
    pub project_path: String,
    pub plugin: ArtifactPlan,
    pub packages_dir: String,
    pub editor_version: String,
    pub editor_executable: Option<String>,
    pub hub_executable: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UnityExecutionResult {
    pub status: ExecutionStatus,
    pub installation_completed: bool,
    pub plan: UnityInstallationPlan,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ProgressUpdate {
    pub message: String,
    pub step: u8,
    pub step_count: u8,
    pub bytes_downloaded: Option<u64>,
    pub bytes_total: Option<u64>,
}

impl ProgressUpdate {
    pub fn step(message: impl Into<String>, step: u8) -> Self {
        Self::of(message, step, STEP_COUNT)
    }

    pub fn of(message: impl Into<String>, step: u8, step_count: u8) -> Self {
        Self {
            message: message.into(),
            step,
            step_count,
            bytes_downloaded: None,
            bytes_total: None,
        }
    }
}

pub type ProgressSink<'a> = &'a mut dyn FnMut(&ProgressUpdate) -> std::io::Result<()>;

pub fn progress_write_failed() -> InstallerError {
    InstallerError::operational("PROGRESS_WRITE_FAILED", "progress callback failed")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionStatus {
    Success,
    PartialSuccess,
}

impl ExecutionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ExecutionStatus::Success => "success",
            ExecutionStatus::PartialSuccess => "partial_success",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExecutionResult {
    pub status: ExecutionStatus,
    pub code: Option<String>,
    pub installation_completed: bool,
    pub plan: InstallationPlan,
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_selectors_require_exact_stable_semver() {
        assert_eq!(
            VersionSelector::parse("latest"),
            Ok(VersionSelector::Latest)
        );
        assert_eq!(
            VersionSelector::parse("v4.3.1"),
            Ok(VersionSelector::Exact(Version {
                major: 4,
                minor: 3,
                patch: 1
            }))
        );
        for invalid in [
            "4.4",
            "4",
            "4.4.1-rc1",
            "4.4.1+build",
            "04.4.1",
            "4.4.x",
            "",
            "v",
        ] {
            assert!(
                VersionSelector::parse(invalid).is_err(),
                "expected {invalid:?} to be rejected"
            );
        }
    }
}
