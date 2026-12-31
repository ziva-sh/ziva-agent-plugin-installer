use std::io::{BufRead, Write};

use super::core;
use super::report;
use super::types::*;
use super::unity;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Install,
    InstallPrefetch,
    Launch,
    ListPluginVersions,
}

impl Command {
    pub fn parse(value: &str) -> Option<Command> {
        match value {
            "install" => Some(Command::Install),
            "install-prefetch" => Some(Command::InstallPrefetch),
            "launch" => Some(Command::Launch),
            "list-plugin-versions" => Some(Command::ListPluginVersions),
            _ => None,
        }
    }
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WireInstallRequest {
    #[serde(rename = "schemaVersion")]
    schema_version: u8,
    #[serde(default)]
    engine: Option<String>,
    mode: ProjectMode,
    #[serde(rename = "projectPath")]
    project_path: String,
    #[serde(rename = "projectName", default)]
    project_name: Option<String>,
    #[serde(rename = "pluginVersion", default = "default_plugin_version")]
    plugin_version: String,
    #[serde(rename = "godotVersion", default)]
    godot_version: Option<String>,
    #[serde(rename = "godotPath", default)]
    godot_path: Option<String>,
    #[serde(default)]
    launch: bool,
    #[serde(rename = "createLaunchEntry", default)]
    create_launch_entry: bool,
    #[serde(rename = "downloadGodot", default)]
    download_godot: Option<bool>,
    #[serde(rename = "dryRun", default)]
    dry_run: bool,
    #[serde(rename = "pluginReleaseApiUrl", default)]
    plugin_release_api_url: Option<String>,
    #[serde(rename = "pluginDownloadBaseUrl", default)]
    plugin_download_base_url: Option<String>,
}

fn default_plugin_version() -> String {
    "latest".to_string()
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WireLaunchRequest {
    #[serde(rename = "schemaVersion")]
    schema_version: u8,
    #[serde(default)]
    engine: Option<String>,
    #[serde(rename = "godotPath")]
    godot_path: String,
    #[serde(rename = "projectPath")]
    project_path: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WireVersionListRequest {
    #[serde(rename = "schemaVersion")]
    schema_version: u8,
    #[serde(default)]
    engine: Option<String>,
    #[serde(rename = "releaseApiUrl", default)]
    release_api_url: Option<String>,
}

#[derive(serde::Serialize)]
struct WireArtifactPlan<'a> {
    version: &'a str,
    asset: &'a str,
    download_url: &'a str,
    checksum: &'a str,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum WireGodotPlan<'a> {
    Reuse {
        action: &'static str,
        version: &'a str,
        path: &'a str,
    },
    Download {
        action: &'static str,
        version: &'a str,
        asset: &'a str,
        download_url: &'a str,
        checksum_url: &'a str,
        checksum: &'a str,
        destination: &'a str,
        executable: &'a str,
    },
    Missing {
        action: &'static str,
    },
}

#[derive(serde::Serialize)]
struct WirePlan<'a> {
    engine: &'static str,
    mode: &'static str,
    project_path: &'a str,
    project_name: Option<&'a str>,
    plugin: WireArtifactPlan<'a>,
    godot: WireGodotPlan<'a>,
    replace_addon: &'a str,
    remove_addons: &'a [String],
    project_file: Option<&'a str>,
    create_launch_entry: bool,
    launch_entry: Option<&'a str>,
    launch: bool,
}

pub fn wire_plan(plan: &InstallationPlan) -> serde_json::Value {
    let godot = match &plan.godot {
        GodotPlan::Reuse { version, path } => WireGodotPlan::Reuse {
            action: "reuse",
            version,
            path,
        },
        GodotPlan::Download(download) => WireGodotPlan::Download {
            action: "download",
            version: &download.version,
            asset: &download.asset,
            download_url: &download.download_url,
            checksum_url: &download.checksum_url,
            checksum: &download.checksum,
            destination: &download.destination,
            executable: &download.executable,
        },
        GodotPlan::Missing => WireGodotPlan::Missing { action: "missing" },
    };
    let wire = WirePlan {
        engine: plan.engine.as_str(),
        mode: plan.mode.as_str(),
        project_path: &plan.project_path,
        project_name: plan.project_name.as_deref(),
        plugin: WireArtifactPlan {
            version: &plan.plugin.version,
            asset: &plan.plugin.asset,
            download_url: &plan.plugin.download_url,
            checksum: &plan.plugin.checksum,
        },
        godot,
        replace_addon: &plan.replace_addon,
        remove_addons: &plan.remove_addons,
        project_file: plan.project_file.as_deref(),
        create_launch_entry: plan.create_launch_entry,
        launch_entry: plan.launch_entry.as_deref(),
        launch: plan.launch,
    };
    serde_json::to_value(wire).unwrap_or(serde_json::Value::Null)
}

pub fn wire_execution_result(result: &ExecutionResult) -> serde_json::Value {
    serde_json::json!({
        "status": result.status.as_str(),
        "code": result.code,
        "installationCompleted": result.installation_completed,
        "plan": wire_plan(&result.plan),
        "warnings": result.warnings,
    })
}

pub fn wire_unity_plan(plan: &UnityInstallationPlan) -> serde_json::Value {
    serde_json::json!({
        "engine": "unity",
        "mode": plan.mode.as_str(),
        "project_path": plan.project_path,
        "plugin": {
            "version": plan.plugin.version,
            "asset": plan.plugin.asset,
            "download_url": plan.plugin.download_url,
            "checksum": plan.plugin.checksum,
        },
        "packages_dir": plan.packages_dir,
        "editor_version": plan.editor_version,
        "editor_executable": plan.editor_executable,
        "hub_executable": plan.hub_executable,
    })
}

pub fn wire_unity_execution_result(result: &UnityExecutionResult) -> serde_json::Value {
    serde_json::json!({
        "status": result.status.as_str(),
        "installationCompleted": result.installation_completed,
        "plan": wire_unity_plan(&result.plan),
        "warnings": result.warnings,
    })
}

pub fn run(command: Command) -> u8 {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    run_with_streams(command, &mut input, &mut output)
}

pub fn run_args(args: &[String]) -> u8 {
    if args == ["report"] {
        return report::run(&mut std::io::stdin().lock());
    }
    let Some(command) = args.first().and_then(|value| Command::parse(value)) else {
        return 2;
    };
    if args.len() > 1 {
        return 2;
    }
    run(command)
}

pub fn run_with_streams(command: Command, input: &mut dyn BufRead, output: &mut dyn Write) -> u8 {
    let prefetch = match command {
        Command::InstallPrefetch => core::PluginPrefetch::start(&ReleaseSource::from_env()),
        _ => None,
    };
    let mut line = String::new();
    if input.read_line(&mut line).is_err() {
        return write_error(
            output,
            &InstallerError::validation("REQUEST_READ_FAILED", "could not read JSON request"),
        );
    }
    let line = line.trim_end_matches(['\n', '\r']);
    if line.is_empty() {
        return write_error(
            output,
            &InstallerError::validation("REQUEST_INVALID", "expected one JSON request line"),
        );
    }
    match command {
        Command::Install | Command::InstallPrefetch => run_install(line, output, prefetch),
        Command::Launch => run_launch(line, output),
        Command::ListPluginVersions => run_list_versions(line, output),
    }
}

fn run_install(line: &str, output: &mut dyn Write, prefetch: Option<core::PluginPrefetch>) -> u8 {
    let request: WireInstallRequest = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(_) => {
            return write_error(
                output,
                &InstallerError::validation(
                    "REQUEST_INVALID",
                    "request JSON does not match the install schema",
                ),
            )
        }
    };
    if request.schema_version != SCHEMA_VERSION {
        return write_error(
            output,
            &InstallerError::validation("SCHEMA_VERSION_UNSUPPORTED", "expected schemaVersion 1"),
        );
    }
    match request.engine.as_deref() {
        None | Some("godot") => {}
        Some("unity") => {
            drop(prefetch);
            return run_install_unity(&request, output);
        }
        Some(_) => {
            return write_error(
                output,
                &InstallerError::validation(
                    "REQUEST_INVALID",
                    "engine accepts only 'godot' or 'unity'",
                ),
            )
        }
    }
    if request.godot_path.is_some() && request.godot_version.is_some() {
        return write_error(
            output,
            &InstallerError::validation(
                "REQUEST_INVALID",
                "godotPath and godotVersion are mutually exclusive",
            ),
        );
    }
    if request.mode == ProjectMode::Existing && request.project_name.is_some() {
        return write_error(
            output,
            &InstallerError::validation(
                "REQUEST_INVALID",
                "projectName is only valid when mode is new",
            ),
        );
    }
    let plugin_version = match VersionSelector::parse(&request.plugin_version) {
        Ok(value) => value,
        Err(failure) => return write_error(output, &failure),
    };
    let godot_version = match request.godot_version.as_deref().map(VersionSelector::parse) {
        Some(Ok(value)) => Some(value),
        Some(Err(failure)) => return write_error(output, &failure),
        None => None,
    };
    let mut source = ReleaseSource::from_env();
    if let Some(value) = request.plugin_release_api_url {
        source.latest_api_url = value;
    }
    if let Some(value) = request.plugin_download_base_url {
        source.download_base_url = value;
    }

    let mut sequence: u32 = 0;
    if write_progress(
        output,
        &mut sequence,
        &ProgressUpdate::step("Resolving installation plan", 1),
    )
    .is_err()
    {
        return 1;
    }

    let plan = match core::plan(
        &InstallRequest {
            engine: EngineKind::Godot,
            mode: request.mode,
            project_path: request.project_path,
            project_name: request.project_name,
            plugin_version,
            godot_version,
            godot_path: request.godot_path,
            download_godot: request.download_godot.unwrap_or(true),
            launch: request.launch,
            create_launch_entry: request.create_launch_entry,
        },
        &source,
        prefetch.as_ref(),
    ) {
        Ok(plan) => plan,
        Err(failure) => return write_error(output, &failure),
    };

    if request.dry_run {
        let document = serde_json::json!({
            "schemaVersion": SCHEMA_VERSION,
            "type": "result",
            "ok": true,
            "status": "dry_run",
            "result": { "status": "dry_run", "plan": wire_plan(&plan) },
        });
        return if write_line(output, &document).is_ok() {
            0
        } else {
            1
        };
    }

    let mut progress_error = false;
    let result = {
        let mut sink = |update: &ProgressUpdate| -> std::io::Result<()> {
            let outcome = write_progress(output, &mut sequence, update);
            if outcome.is_err() {
                progress_error = true;
            }
            outcome
        };
        core::execute(&plan, &mut sink, prefetch)
    };
    let _ = progress_error;

    match result {
        Ok(value) => {
            let document = serde_json::json!({
                "schemaVersion": SCHEMA_VERSION,
                "type": "result",
                "ok": true,
                "status": value.status.as_str(),
                "result": wire_execution_result(&value),
            });
            if write_line(output, &document).is_err() {
                return 1;
            }
            if value.status == ExecutionStatus::PartialSuccess {
                1
            } else {
                0
            }
        }
        Err(failure) => write_error(output, &failure),
    }
}

fn run_install_unity(request: &WireInstallRequest, output: &mut dyn Write) -> u8 {
    let godot_only = [
        ("projectName", request.project_name.is_some()),
        ("godotVersion", request.godot_version.is_some()),
        ("godotPath", request.godot_path.is_some()),
        ("launch", request.launch),
        ("createLaunchEntry", request.create_launch_entry),
        ("downloadGodot", request.download_godot.is_some()),
        (
            "pluginReleaseApiUrl",
            request.plugin_release_api_url.is_some(),
        ),
        (
            "pluginDownloadBaseUrl",
            request.plugin_download_base_url.is_some(),
        ),
    ];
    for (field, supplied) in godot_only {
        if supplied {
            return write_error(
                output,
                &InstallerError::validation(
                    "REQUEST_INVALID",
                    format!("{field} is only valid for the godot engine"),
                ),
            );
        }
    }
    let plugin_version = match VersionSelector::parse(&request.plugin_version) {
        Ok(value) => value,
        Err(failure) => return write_error(output, &failure),
    };

    let mut sequence: u32 = 0;
    if write_progress(
        output,
        &mut sequence,
        &ProgressUpdate::of("Resolving installation plan", 1, UNITY_STEP_COUNT),
    )
    .is_err()
    {
        return 1;
    }

    let plan = match unity::plan_unity(&request.project_path, request.mode, plugin_version) {
        Ok(plan) => plan,
        Err(failure) => return write_error(output, &failure),
    };

    if request.dry_run {
        let document = serde_json::json!({
            "schemaVersion": SCHEMA_VERSION,
            "type": "result",
            "ok": true,
            "status": "dry_run",
            "result": { "status": "dry_run", "plan": wire_unity_plan(&plan) },
        });
        return if write_line(output, &document).is_ok() {
            0
        } else {
            1
        };
    }

    let result = {
        let mut sink = |update: &ProgressUpdate| -> std::io::Result<()> {
            write_progress(output, &mut sequence, update)
        };
        unity::execute_unity(&plan, &mut sink)
    };
    match result {
        Ok(value) => {
            let document = serde_json::json!({
                "schemaVersion": SCHEMA_VERSION,
                "type": "result",
                "ok": true,
                "status": value.status.as_str(),
                "result": wire_unity_execution_result(&value),
            });
            if write_line(output, &document).is_ok() {
                0
            } else {
                1
            }
        }
        Err(failure) => write_error(output, &failure),
    }
}

fn run_launch(line: &str, output: &mut dyn Write) -> u8 {
    let request: WireLaunchRequest = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(_) => {
            return write_error(
                output,
                &InstallerError::validation(
                    "REQUEST_INVALID",
                    "request JSON does not match the launch schema",
                ),
            )
        }
    };
    if request.schema_version != SCHEMA_VERSION {
        return write_error(
            output,
            &InstallerError::validation("SCHEMA_VERSION_UNSUPPORTED", "expected schemaVersion 1"),
        );
    }
    let launched = match request.engine.as_deref() {
        None | Some("godot") => core::launch_godot(&request.godot_path, &request.project_path),
        Some("unity") => unity::launch_unity(&request.godot_path, &request.project_path),
        Some("unity-hub") => unity::launch_unity_hub(&request.godot_path, &request.project_path),
        Some(_) => {
            return write_error(
                output,
                &InstallerError::validation(
                    "REQUEST_INVALID",
                    "engine accepts only 'godot', 'unity', or 'unity-hub'",
                ),
            )
        }
    };
    if launched.is_err() {
        let editor = match request.engine.as_deref() {
            Some("unity") => "Unity",
            Some("unity-hub") => "Unity Hub",
            _ => "Godot",
        };
        return write_error(
            output,
            &InstallerError::operational(
                "LAUNCH_FAILED",
                format!("{editor} could not be launched"),
            ),
        );
    }
    let document = serde_json::json!({
        "schemaVersion": SCHEMA_VERSION,
        "type": "result",
        "ok": true,
        "status": "success",
        "result": { "godotPath": request.godot_path, "projectPath": request.project_path },
    });
    if write_line(output, &document).is_ok() {
        0
    } else {
        1
    }
}

fn run_list_versions(line: &str, output: &mut dyn Write) -> u8 {
    let request: WireVersionListRequest = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(_) => {
            return write_error(
                output,
                &InstallerError::validation(
                    "REQUEST_INVALID",
                    "request JSON does not match the version-list schema",
                ),
            )
        }
    };
    if request.schema_version != SCHEMA_VERSION {
        return write_error(
            output,
            &InstallerError::validation("SCHEMA_VERSION_UNSUPPORTED", "expected schemaVersion 1"),
        );
    }
    let api_url = match request.engine.as_deref() {
        None | Some("godot") => request.release_api_url.as_deref(),
        Some("unity") => Some(
            request
                .release_api_url
                .as_deref()
                .unwrap_or(unity::UNITY_PLUGIN_RELEASES_API),
        ),
        Some(_) => {
            return write_error(
                output,
                &InstallerError::validation(
                    "REQUEST_INVALID",
                    "engine accepts only 'godot' or 'unity'",
                ),
            )
        }
    };
    let versions = match core::list_plugin_versions(api_url) {
        Ok(versions) => versions,
        Err(failure) => return write_error(output, &failure),
    };
    let document = serde_json::json!({
        "schemaVersion": SCHEMA_VERSION,
        "type": "result",
        "ok": true,
        "status": "success",
        "result": { "versions": versions },
    });
    if write_line(output, &document).is_ok() {
        0
    } else {
        1
    }
}

fn write_progress(
    output: &mut dyn Write,
    sequence: &mut u32,
    update: &ProgressUpdate,
) -> std::io::Result<()> {
    *sequence += 1;
    let mut document = serde_json::Map::new();
    document.insert("schemaVersion".into(), SCHEMA_VERSION.into());
    document.insert("type".into(), "progress".into());
    document.insert("sequence".into(), (*sequence).into());
    document.insert("message".into(), update.message.clone().into());
    document.insert("step".into(), update.step.into());
    document.insert("stepCount".into(), update.step_count.into());
    if let Some(value) = update.bytes_downloaded {
        document.insert("bytesDownloaded".into(), value.into());
    }
    if let Some(value) = update.bytes_total {
        document.insert("bytesTotal".into(), value.into());
    }
    write_line(output, &serde_json::Value::Object(document))
}

fn write_error(output: &mut dyn Write, failure: &InstallerError) -> u8 {
    let document = serde_json::json!({
        "schemaVersion": SCHEMA_VERSION,
        "type": "error",
        "ok": false,
        "status": "error",
        "error": {
            "code": failure.code,
            "message": failure.message,
            "kind": failure.kind.as_str(),
        },
    });
    if write_line(output, &document).is_err() {
        return 1;
    }
    if failure.kind == ErrorKind::Validation {
        2
    } else {
        1
    }
}

fn write_line(output: &mut dyn Write, document: &serde_json::Value) -> std::io::Result<()> {
    serde_json::to_writer(&mut *output, document)?;
    output.write_all(b"\n")?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn run_worker(command: Command, request: &str) -> (u8, String) {
        let mut input = Cursor::new(request.as_bytes().to_vec());
        let mut output: Vec<u8> = Vec::new();
        let code = run_with_streams(command, &mut input, &mut output);
        (code, String::from_utf8(output).unwrap())
    }

    #[test]
    fn malformed_request_emits_one_terminal_validation_error() {
        let (code, output) = run_worker(Command::Install, "not json\n");
        assert_eq!(code, 2);
        assert!(output.contains("\"code\":\"REQUEST_INVALID\""));
        assert_eq!(output.lines().count(), 1);
    }

    #[test]
    fn conflicting_godot_selectors_are_rejected_before_any_progress() {
        let (code, output) = run_worker(
            Command::Install,
            "{\"schemaVersion\":1,\"mode\":\"new\",\"projectPath\":\"/tmp/ziva\",\"godotPath\":\"/godot\",\"godotVersion\":\"4.4.1\"}\n",
        );
        assert_eq!(code, 2);
        assert!(output.contains("REQUEST_INVALID"));
        assert!(!output.contains("progress"));
    }

    #[test]
    fn project_name_is_rejected_for_existing_projects() {
        let (code, output) = run_worker(
            Command::Install,
            "{\"schemaVersion\":1,\"mode\":\"existing\",\"projectPath\":\"/tmp/ziva\",\"projectName\":\"Game\"}\n",
        );
        assert_eq!(code, 2);
        assert!(output.contains("projectName is only valid when mode is new"));
    }

    #[test]
    fn missing_project_emits_progress_then_one_terminal_error() {
        let (code, output) = run_worker(
            Command::Install,
            "{\"schemaVersion\":1,\"mode\":\"existing\",\"projectPath\":\"/definitely/missing/ziva-project\"}\n",
        );
        assert_eq!(code, 2);
        let lines: Vec<&str> = output.trim_end().lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("\"type\":\"progress\""));
        assert!(lines[1].contains("PROJECT_NOT_FOUND"));
    }

    #[test]
    fn unknown_engines_are_rejected_before_any_progress() {
        let (code, output) = run_worker(
            Command::Install,
            "{\"schemaVersion\":1,\"engine\":\"unreal\",\"mode\":\"existing\",\"projectPath\":\"/game\"}\n",
        );
        assert_eq!(code, 2);
        assert!(output.contains("engine accepts only 'godot' or 'unity'"));
        assert!(!output.contains("progress"));
    }

    #[test]
    #[cfg(unix)]
    fn unity_new_projects_validate_the_destination_before_any_network() {
        let (code, output) = run_worker(
            Command::Install,
            "{\"schemaVersion\":1,\"engine\":\"unity\",\"mode\":\"new\",\"projectPath\":\"/etc\"}\n",
        );
        assert_eq!(code, 2);
        assert!(output.contains("PROJECT_DESTINATION_NOT_EMPTY"), "{output}");
    }

    #[test]
    fn unity_installs_reject_godot_only_options_by_name() {
        for (field, request) in [
            ("launch", "{\"schemaVersion\":1,\"engine\":\"unity\",\"mode\":\"existing\",\"projectPath\":\"/game\",\"launch\":true}"),
            ("downloadGodot", "{\"schemaVersion\":1,\"engine\":\"unity\",\"mode\":\"existing\",\"projectPath\":\"/game\",\"downloadGodot\":false}"),
            ("godotVersion", "{\"schemaVersion\":1,\"engine\":\"unity\",\"mode\":\"existing\",\"projectPath\":\"/game\",\"godotVersion\":\"4.4.1\"}"),
        ] {
            let (code, output) = run_worker(Command::Install, &format!("{request}\n"));
            assert_eq!(code, 2, "{field} must be rejected");
            assert!(
                output.contains(&format!("{field} is only valid for the godot engine")),
                "{field}: {output}"
            );
        }
    }

    #[test]
    fn a_missing_unity_project_fails_before_any_network_resolution() {
        let (code, output) = run_worker(
            Command::Install,
            "{\"schemaVersion\":1,\"engine\":\"unity\",\"mode\":\"existing\",\"projectPath\":\"/definitely/missing/unity-project\"}\n",
        );
        assert_eq!(code, 2);
        let lines: Vec<&str> = output.trim_end().lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("\"type\":\"progress\""));
        assert!(lines[0].contains("\"stepCount\":4"));
        assert!(lines[1].contains("PROJECT_NOT_FOUND"));
    }

    #[test]
    fn unity_launch_failures_name_unity_not_godot() {
        let (code, output) = run_worker(
            Command::Launch,
            "{\"schemaVersion\":1,\"engine\":\"unity\",\"godotPath\":\"/definitely/missing/Unity\",\"projectPath\":\"/game\"}\n",
        );
        assert_eq!(code, 1);
        assert!(output.contains("Unity could not be launched"), "{output}");

        let (code, output) = run_worker(
            Command::Launch,
            "{\"schemaVersion\":1,\"engine\":\"unreal\",\"godotPath\":\"/x\",\"projectPath\":\"/game\"}\n",
        );
        assert_eq!(code, 2);
        assert!(output.contains("engine accepts only 'godot', 'unity', or 'unity-hub'"));

        let (code, output) = run_worker(
            Command::Launch,
            "{\"schemaVersion\":1,\"engine\":\"unity-hub\",\"godotPath\":\"/definitely/missing/unityhub\",\"projectPath\":\"/game\"}\n",
        );
        assert_eq!(code, 1);
        assert!(
            output.contains("Unity Hub could not be launched"),
            "{output}"
        );
    }

    #[test]
    fn a_skipped_godot_serializes_with_its_own_action_tag() {
        let plan = InstallationPlan {
            engine: EngineKind::Godot,
            mode: ProjectMode::Existing,
            project_path: "/game".into(),
            project_name: None,
            plugin: ArtifactPlan {
                version: "v1.0.0".into(),
                asset: "asset.zip".into(),
                download_url: "https://example.test/asset.zip".into(),
                checksum: "ab".into(),
            },
            godot: GodotPlan::Missing,
            replace_addon: "/game/addons/ziva_agent".into(),
            remove_addons: Vec::new(),
            project_file: None,
            create_launch_entry: false,
            launch_entry: None,
            launch: false,
        };
        let value = wire_plan(&plan);
        assert_eq!(value["godot"]["action"], "missing");
        assert_eq!(value["godot"]["path"], serde_json::Value::Null);
    }

    #[test]
    fn plan_serialization_keeps_snake_case_fields_and_the_godot_action_tag() {
        let plan = InstallationPlan {
            engine: EngineKind::Godot,
            mode: ProjectMode::Existing,
            project_path: "/game".into(),
            project_name: None,
            plugin: ArtifactPlan {
                version: "v1.0.0".into(),
                asset: "asset.zip".into(),
                download_url: "https://example.test/asset.zip".into(),
                checksum: "ab".into(),
            },
            godot: GodotPlan::Reuse {
                version: "4.4.1".into(),
                path: "/Applications/Godot.app/Contents/MacOS/Godot".into(),
            },
            replace_addon: "/game/addons/ziva_agent".into(),
            remove_addons: vec!["/game/addons/ziva-agent".into()],
            project_file: None,
            create_launch_entry: false,
            launch_entry: None,
            launch: true,
        };
        let value = wire_plan(&plan);
        assert_eq!(value["project_path"], "/game");
        assert_eq!(value["godot"]["action"], "reuse");
        assert_eq!(
            value["godot"]["path"],
            "/Applications/Godot.app/Contents/MacOS/Godot"
        );
        assert_eq!(value["project_name"], serde_json::Value::Null);
        assert_eq!(value["replace_addon"], "/game/addons/ziva_agent");
        assert_eq!(value["launch"], true);
    }
}
