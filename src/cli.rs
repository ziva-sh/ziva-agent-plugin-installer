use std::io::Write;

use crate::installer::core;
use crate::installer::protocol;
use crate::installer::types::{
    EngineKind, ErrorKind, ExecutionStatus, InstallRequest, InstallerError, ProgressUpdate,
    ProjectMode, ReleaseSource, VersionSelector, STEP_COUNT, UNITY_STEP_COUNT,
};
use crate::installer::unity;

pub const PROGRAM_NAME: &str = "ziva-agent-installer";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const SCHEMA_VERSION: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    Human,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Godot,
    Unity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitCode {
    Success = 0,
    OperationalFailure = 1,
    ValidationFailure = 2,
}

impl ExitCode {
    pub fn code(self) -> u8 {
        self as u8
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseFailure {
    MissingCommand,
    MissingProjectPath,
    MissingOptionValue,
    UnexpectedArgument,
    UnknownCommand,
    UnknownOption,
    InvalidEngine,
    InvalidOutput,
    InvalidVersion,
    ArgumentConflict,
    DuplicateOption,
}

pub fn parse_failure_message(failure: ParseFailure) -> &'static str {
    match failure {
        ParseFailure::MissingCommand => {
            "a command is required unless only installer source overrides are supplied"
        }
        ParseFailure::MissingProjectPath => {
            "PROJECT_PATH is required; use '.' explicitly for the current directory"
        }
        ParseFailure::MissingOptionValue => "an option is missing its value",
        ParseFailure::UnexpectedArgument => "an unexpected argument was supplied",
        ParseFailure::UnknownCommand => "unknown command",
        ParseFailure::UnknownOption => "unknown option",
        ParseFailure::InvalidEngine => "--engine accepts only 'godot' or 'unity'",
        ParseFailure::InvalidOutput => "--output accepts only 'human' or 'json'",
        ParseFailure::InvalidVersion => {
            "version must be 'latest' or an exact stable MAJOR.MINOR.PATCH version"
        }
        ParseFailure::ArgumentConflict => "--godot-path and --godot-version are mutually exclusive",
        ParseFailure::DuplicateOption => "an option may not be supplied more than once",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlobalOptions {
    pub engine: Option<Engine>,
    pub output: Output,
    pub dry_run: bool,
}

impl Default for GlobalOptions {
    fn default() -> Self {
        Self {
            engine: None,
            output: Output::Human,
            dry_run: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectOptions {
    pub project_path: String,
    pub name: Option<String>,
    pub plugin_version: VersionSelector,
    pub godot_version: Option<VersionSelector>,
    pub godot_path: Option<String>,
    pub download_godot: bool,
    pub launch: bool,
    pub create_launch_entry: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpTopic {
    Root,
    Help,
    Version,
    Install,
    New,
}

impl HelpTopic {
    fn as_str(self) -> &'static str {
        match self {
            HelpTopic::Root => "root",
            HelpTopic::Help => "help",
            HelpTopic::Version => "version",
            HelpTopic::Install => "install",
            HelpTopic::New => "new",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help(HelpTopic),
    Version,
    Install(ProjectOptions),
    New(ProjectOptions),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cli {
    pub globals: GlobalOptions,
    pub command: Command,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invocation {
    Gui,
    Cli(Cli),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreRequest {
    pub engine: Engine,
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

pub fn core_request(cli: &Cli, engine: Engine) -> Option<CoreRequest> {
    let (mode, options) = match &cli.command {
        Command::Install(options) => (ProjectMode::Existing, options),
        Command::New(options) => (ProjectMode::New, options),
        _ => return None,
    };
    Some(CoreRequest {
        engine,
        mode,
        project_path: options.project_path.clone(),
        project_name: match mode {
            ProjectMode::New => options.name.clone(),
            ProjectMode::Existing => None,
        },
        plugin_version: options.plugin_version,
        godot_version: options.godot_version,
        godot_path: options.godot_path.clone(),
        download_godot: options.download_godot,
        launch: options.launch,
        create_launch_entry: options.create_launch_entry,
    })
}

type ParseResult<T> = Result<T, ParseFailure>;

struct LongOption<'a> {
    name: &'a str,
    inline_value: Option<&'a str>,
}

fn long_option(arg: &str) -> Option<LongOption<'_>> {
    if !arg.starts_with("--") || arg.len() == 2 {
        return None;
    }
    let body = &arg[2..];
    match body.split_once('=') {
        Some((name, value)) => Some(LongOption {
            name,
            inline_value: Some(value),
        }),
        None => Some(LongOption {
            name: body,
            inline_value: None,
        }),
    }
}

fn option_value<'a>(
    args: &'a [String],
    index: &mut usize,
    inline_value: Option<&'a str>,
) -> ParseResult<&'a str> {
    if let Some(value) = inline_value {
        if value.is_empty() {
            return Err(ParseFailure::MissingOptionValue);
        }
        return Ok(value);
    }
    if *index + 1 >= args.len() {
        return Err(ParseFailure::MissingOptionValue);
    }
    *index += 1;
    Ok(&args[*index])
}

fn reject_inline_value(option: &LongOption<'_>) -> ParseResult<()> {
    if option.inline_value.is_some() {
        return Err(ParseFailure::UnexpectedArgument);
    }
    Ok(())
}

#[derive(Default)]
struct GlobalSeen {
    engine: bool,
    output: bool,
    dry_run: bool,
    public: bool,
}

fn once(seen: &mut bool) -> ParseResult<()> {
    if *seen {
        return Err(ParseFailure::DuplicateOption);
    }
    *seen = true;
    Ok(())
}

fn parse_global(
    args: &[String],
    index: &mut usize,
    globals: &mut GlobalOptions,
    seen: &mut GlobalSeen,
) -> ParseResult<bool> {
    let Some(option) = long_option(&args[*index]) else {
        return Ok(false);
    };
    let name = option.name.to_string();
    let inline = option.inline_value.map(|value| value.to_string());
    match name.as_str() {
        "engine" => {
            once(&mut seen.engine)?;
            let value = option_value(args, index, inline.as_deref())?;
            globals.engine = match value {
                "godot" => Some(Engine::Godot),
                "unity" => Some(Engine::Unity),
                _ => return Err(ParseFailure::InvalidEngine),
            };
            seen.public = true;
            Ok(true)
        }
        "output" => {
            once(&mut seen.output)?;
            let value = option_value(args, index, inline.as_deref())?;
            globals.output = match value {
                "human" => Output::Human,
                "json" => Output::Json,
                _ => return Err(ParseFailure::InvalidOutput),
            };
            seen.public = true;
            Ok(true)
        }
        "dry-run" => {
            once(&mut seen.dry_run)?;
            reject_inline_value(&option)?;
            globals.dry_run = true;
            seen.public = true;
            Ok(true)
        }
        _ => Ok(false),
    }
}

pub fn parse_version_selector(value: &str) -> ParseResult<VersionSelector> {
    VersionSelector::parse(value).map_err(|_| ParseFailure::InvalidVersion)
}

#[derive(Default)]
struct SharedSeen {
    plugin_version: bool,
    godot_version: bool,
    godot_path: bool,
    launch: bool,
    launch_entry: bool,
    download_godot: bool,
    name: bool,
}

fn parse_project_command(
    args: &[String],
    start: usize,
    globals: &mut GlobalOptions,
    global_seen: &mut GlobalSeen,
    is_new: bool,
) -> ParseResult<Command> {
    let mut project_path: Option<String> = None;
    let mut name: Option<String> = None;
    let mut plugin_version = VersionSelector::Latest;
    let mut godot_version: Option<VersionSelector> = None;
    let mut godot_path: Option<String> = None;
    let mut launch = false;
    let mut create_launch_entry = false;
    let mut download_godot = true;
    let mut seen = SharedSeen::default();
    let mut positional_only = false;
    let mut index = start;

    while index < args.len() {
        let arg = args[index].clone();
        if !positional_only && arg == "--" {
            positional_only = true;
            index += 1;
            continue;
        }
        if !positional_only && (arg == "-h" || arg == "--help") {
            if index + 1 != args.len() {
                return Err(ParseFailure::UnexpectedArgument);
            }
            return Ok(Command::Help(if is_new {
                HelpTopic::New
            } else {
                HelpTopic::Install
            }));
        }
        if !positional_only && parse_global(args, &mut index, globals, global_seen)? {
            index += 1;
            continue;
        }
        if !positional_only {
            if let Some(option) = long_option(&arg) {
                let option_name = option.name.to_string();
                let inline = option.inline_value.map(|value| value.to_string());
                match option_name.as_str() {
                    "plugin-version" => {
                        once(&mut seen.plugin_version)?;
                        plugin_version = parse_version_selector(option_value(
                            args,
                            &mut index,
                            inline.as_deref(),
                        )?)?;
                    }
                    "godot-version" => {
                        once(&mut seen.godot_version)?;
                        godot_version = Some(parse_version_selector(option_value(
                            args,
                            &mut index,
                            inline.as_deref(),
                        )?)?);
                    }
                    "godot-path" => {
                        once(&mut seen.godot_path)?;
                        godot_path =
                            Some(option_value(args, &mut index, inline.as_deref())?.to_string());
                    }
                    "launch" => {
                        once(&mut seen.launch)?;
                        reject_inline_value(&option)?;
                        launch = true;
                    }
                    "create-launch-entry" => {
                        once(&mut seen.launch_entry)?;
                        reject_inline_value(&option)?;
                        create_launch_entry = true;
                    }
                    "no-download-godot" => {
                        once(&mut seen.download_godot)?;
                        reject_inline_value(&option)?;
                        download_godot = false;
                    }
                    "name" if is_new => {
                        once(&mut seen.name)?;
                        name = Some(option_value(args, &mut index, inline.as_deref())?.to_string());
                    }
                    _ => return Err(ParseFailure::UnknownOption),
                }
                index += 1;
                continue;
            }
            if arg.starts_with('-') {
                return Err(ParseFailure::UnknownOption);
            }
        }
        if project_path.is_some() {
            return Err(ParseFailure::UnexpectedArgument);
        }
        project_path = Some(arg);
        index += 1;
    }

    if godot_path.is_some() && godot_version.is_some() {
        return Err(ParseFailure::ArgumentConflict);
    }
    let project_path = project_path.ok_or(ParseFailure::MissingProjectPath)?;
    let options = ProjectOptions {
        project_path,
        name,
        plugin_version,
        godot_version,
        godot_path,
        download_godot,
        launch,
        create_launch_entry,
    };
    Ok(if is_new {
        Command::New(options)
    } else {
        Command::Install(options)
    })
}

fn help_topic(value: &str) -> Option<HelpTopic> {
    match value {
        "help" => Some(HelpTopic::Help),
        "version" => Some(HelpTopic::Version),
        "install" => Some(HelpTopic::Install),
        "new" => Some(HelpTopic::New),
        _ => None,
    }
}

fn parse_help(
    args: &[String],
    start: usize,
    globals: &mut GlobalOptions,
    global_seen: &mut GlobalSeen,
) -> ParseResult<Command> {
    let mut topic = HelpTopic::Root;
    let mut has_topic = false;
    let mut index = start;
    while index < args.len() {
        if parse_global(args, &mut index, globals, global_seen)? {
            index += 1;
            continue;
        }
        if args[index].starts_with('-') {
            return Err(ParseFailure::UnknownOption);
        }
        if has_topic {
            return Err(ParseFailure::UnexpectedArgument);
        }
        topic = help_topic(&args[index]).ok_or(ParseFailure::UnknownCommand)?;
        has_topic = true;
        index += 1;
    }
    Ok(Command::Help(topic))
}

fn parse_version_command(
    args: &[String],
    start: usize,
    globals: &mut GlobalOptions,
    global_seen: &mut GlobalSeen,
) -> ParseResult<Command> {
    let mut help_requested = false;
    let mut index = start;
    while index < args.len() {
        if args[index] == "-h" || args[index] == "--help" {
            if help_requested {
                return Err(ParseFailure::DuplicateOption);
            }
            help_requested = true;
            index += 1;
            continue;
        }
        if parse_global(args, &mut index, globals, global_seen)? {
            index += 1;
            continue;
        }
        return Err(if args[index].starts_with('-') {
            ParseFailure::UnknownOption
        } else {
            ParseFailure::UnexpectedArgument
        });
    }
    Ok(if help_requested {
        Command::Help(HelpTopic::Version)
    } else {
        Command::Version
    })
}

pub fn parse(args: &[String]) -> ParseResult<Invocation> {
    let mut globals = GlobalOptions::default();
    let mut seen = GlobalSeen::default();
    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].clone();
        if arg == "-h" || arg == "--help" {
            let command = parse_help(args, index + 1, &mut globals, &mut seen)?;
            return Ok(Invocation::Cli(Cli { globals, command }));
        }
        if arg == "-V" || arg == "--version" {
            let command = parse_version_command(args, index + 1, &mut globals, &mut seen)?;
            return Ok(Invocation::Cli(Cli { globals, command }));
        }
        if parse_global(args, &mut index, &mut globals, &mut seen)? {
            index += 1;
            continue;
        }
        if arg.starts_with('-') {
            return Err(ParseFailure::UnknownOption);
        }
        let command = match arg.as_str() {
            "help" => parse_help(args, index + 1, &mut globals, &mut seen)?,
            "version" => parse_version_command(args, index + 1, &mut globals, &mut seen)?,
            "install" => parse_project_command(args, index + 1, &mut globals, &mut seen, false)?,
            "new" => parse_project_command(args, index + 1, &mut globals, &mut seen, true)?,
            _ => return Err(ParseFailure::UnknownCommand),
        };
        return Ok(Invocation::Cli(Cli { globals, command }));
    }
    if seen.public {
        return Err(ParseFailure::MissingCommand);
    }
    Ok(Invocation::Gui)
}

pub fn requested_output(args: &[String]) -> Output {
    for (index, arg) in args.iter().enumerate() {
        if arg == "--output=json" {
            return Output::Json;
        }
        if arg == "--output" && args.get(index + 1).map(String::as_str) == Some("json") {
            return Output::Json;
        }
    }
    Output::Human
}

pub type ErrorReport = InstallerError;

pub fn exit_for_error(report: &ErrorReport) -> ExitCode {
    if report.kind == ErrorKind::Validation {
        ExitCode::ValidationFailure
    } else {
        ExitCode::OperationalFailure
    }
}

pub fn exit_for_status(status: &str) -> ExitCode {
    if status == "partial_success" {
        ExitCode::OperationalFailure
    } else {
        ExitCode::Success
    }
}

pub fn write_json_success(
    writer: &mut dyn Write,
    status: &str,
    result: serde_json::Value,
) -> std::io::Result<()> {
    let document = serde_json::json!({
        "schemaVersion": SCHEMA_VERSION,
        "ok": true,
        "status": status,
        "result": result,
    });
    serde_json::to_writer(&mut *writer, &document)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

pub fn write_error(
    writer: &mut dyn Write,
    output: Output,
    report: &ErrorReport,
) -> std::io::Result<()> {
    if output == Output::Json {
        let document = serde_json::json!({
            "schemaVersion": SCHEMA_VERSION,
            "ok": false,
            "status": "error",
            "error": {
                "code": report.code,
                "message": report.message,
                "kind": report.kind.as_str(),
            },
        });
        serde_json::to_writer(&mut *writer, &document)?;
        writer.write_all(b"\n")?;
    } else {
        writeln!(writer, "{}: {}", report.code, report.message)?;
    }
    writer.flush()
}

pub fn write_parse_error(
    writer: &mut dyn Write,
    output: Output,
    failure: ParseFailure,
) -> std::io::Result<()> {
    write_error(
        writer,
        output,
        &InstallerError::validation("ARGUMENT_ERROR", parse_failure_message(failure)),
    )?;
    if output == Output::Human {
        write_usage(writer)?;
    }
    Ok(())
}

#[derive(Default)]
pub struct ProgressWriter {
    last_percent: Option<u64>,
}

impl ProgressWriter {
    pub fn new() -> Self {
        Self::default()
    }

    fn should_emit(&mut self, percent: u64) -> bool {
        let Some(previous) = self.last_percent else {
            self.last_percent = Some(percent);
            return true;
        };
        if percent == 100 {
            self.last_percent = Some(percent);
            return true;
        }
        if previous < 1 && percent >= 1 {
            self.last_percent = Some(percent);
            return true;
        }
        if percent < 10 {
            return false;
        }
        if percent / 10 > previous / 10 {
            self.last_percent = Some(percent);
            return true;
        }
        false
    }

    pub fn write(
        &mut self,
        writer: &mut dyn Write,
        progress: &ProgressUpdate,
    ) -> std::io::Result<()> {
        if let Some(total) = progress.bytes_total {
            let downloaded = progress.bytes_downloaded.unwrap_or(0);
            if !self.should_emit(percent_of(downloaded, total)) {
                return Ok(());
            }
        }
        if progress.step > 0 && progress.step_count > 0 {
            write!(writer, "[{}/{}] ", progress.step, progress.step_count)?;
        }
        write!(writer, "{}", progress.message)?;
        if let Some(downloaded) = progress.bytes_downloaded {
            match progress.bytes_total {
                Some(total) => write!(
                    writer,
                    " ({} / {}, {}%)",
                    format_byte_size(downloaded),
                    format_byte_size(total),
                    percent_of(downloaded, total)
                )?,
                None => write!(writer, " ({})", format_byte_size(downloaded))?,
            }
        }
        writer.write_all(b"\n")?;
        writer.flush()
    }
}

fn percent_of(downloaded: u64, total: u64) -> u64 {
    if total == 0 {
        0
    } else {
        ((downloaded as u128 * 100) / total as u128).min(100) as u64
    }
}

fn format_byte_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while unit + 1 < UNITS.len() && value >= 1024.0 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

pub fn write_version(writer: &mut dyn Write, output: Output) -> std::io::Result<()> {
    if output == Output::Json {
        write_json_success(writer, "success", serde_json::json!({ "version": VERSION }))
    } else {
        writeln!(writer, "{PROGRAM_NAME} {VERSION}")?;
        writer.flush()
    }
}

pub fn write_usage(writer: &mut dyn Write) -> std::io::Result<()> {
    writer.write_all(USAGE.as_bytes())?;
    writer.flush()
}

const USAGE: &str = "\
Usage: ziva-agent-installer [GLOBAL OPTIONS] <COMMAND>

Commands:
  help [COMMAND]                 Print top-level or command-specific help
  version                        Print the installer version
  install [OPTIONS] <PROJECT_PATH>
                                 Install Ziva in an existing project
  new [OPTIONS] <PROJECT_PATH>   Create a minimal project and install Ziva
                                 (Godot unless --engine unity is given)

Global options:
  --engine <godot|unity>         Engine to target; detected from the project's
                                 own files when omitted. unity is in beta
  --output <human|json>          Output contract [default: human]
  --dry-run                      Resolve the plan without engine/project mutations
  -h, --help                     Print help
  -V, --version                  Print version
";

const HELP_INSTALL: &str = "\
Usage: ziva-agent-installer install [OPTIONS] <PROJECT_PATH>

Options:
  --plugin-version <latest|EXACT>  [default: latest]
  --godot-version <latest|EXACT>
  --godot-path <PATH>
  --launch
  --create-launch-entry
  --no-download-godot              Skip fetching Godot when none is installed

With --engine unity only --plugin-version applies; the plugin installs as
embedded packages under the project's Packages/ directory.
";

const HELP_NEW: &str = "\
Usage: ziva-agent-installer new [OPTIONS] <PROJECT_PATH>

Options:
  --name <PROJECT_NAME>
  --plugin-version <latest|EXACT>  [default: latest]
  --godot-version <latest|EXACT>
  --godot-path <PATH>
  --launch
  --create-launch-entry
  --no-download-godot              Skip fetching Godot when none is installed

With --engine unity only --plugin-version applies; the project is pinned to
the newest installed Unity 6000.4+ editor and the folder names the project.
";

pub fn help_text(topic: HelpTopic) -> &'static str {
    match topic {
        HelpTopic::Root => USAGE,
        HelpTopic::Help => "Usage: ziva-agent-installer help [COMMAND]\n",
        HelpTopic::Version => "Usage: ziva-agent-installer version\n",
        HelpTopic::Install => HELP_INSTALL,
        HelpTopic::New => HELP_NEW,
    }
}

pub fn write_help(writer: &mut dyn Write, topic: HelpTopic) -> std::io::Result<()> {
    writer.write_all(help_text(topic).as_bytes())?;
    writer.flush()
}

fn write_help_for_output(
    writer: &mut dyn Write,
    output: Output,
    topic: HelpTopic,
) -> std::io::Result<()> {
    if output == Output::Human {
        return write_help(writer, topic);
    }
    write_json_success(
        writer,
        "success",
        serde_json::json!({ "topic": topic.as_str(), "help": help_text(topic) }),
    )
}

#[derive(Debug, Clone)]
pub enum BackendOutcome {
    Success {
        status: String,
        result: serde_json::Value,
        warnings: Vec<String>,
    },
    Failure(ErrorReport),
}

pub trait InstallerBackend {
    fn run(
        &mut self,
        request: &CoreRequest,
        dry_run: bool,
        progress: &mut dyn FnMut(&ProgressUpdate) -> std::io::Result<()>,
    ) -> BackendOutcome;
}

pub struct ProductionBackend {
    pub source: ReleaseSource,
}

impl Default for ProductionBackend {
    fn default() -> Self {
        Self {
            source: ReleaseSource::from_env(),
        }
    }
}

impl InstallerBackend for ProductionBackend {
    fn run(
        &mut self,
        request: &CoreRequest,
        dry_run: bool,
        progress: &mut dyn FnMut(&ProgressUpdate) -> std::io::Result<()>,
    ) -> BackendOutcome {
        if request.engine == Engine::Unity {
            return run_unity(request, dry_run, progress);
        }
        let install_request = InstallRequest {
            engine: EngineKind::Godot,
            mode: request.mode,
            project_path: request.project_path.clone(),
            project_name: request.project_name.clone(),
            plugin_version: request.plugin_version,
            godot_version: request.godot_version,
            godot_path: request.godot_path.clone(),
            download_godot: request.download_godot,
            launch: request.launch,
            create_launch_entry: request.create_launch_entry,
        };
        let plan = match core::plan(&install_request, &self.source, None) {
            Ok(plan) => plan,
            Err(failure) => return BackendOutcome::Failure(failure),
        };
        if dry_run {
            return BackendOutcome::Success {
                status: "dry_run".to_string(),
                result: serde_json::json!({
                    "status": "dry_run",
                    "plan": protocol::wire_plan(&plan),
                }),
                warnings: Vec::new(),
            };
        }
        match core::execute(&plan, progress, None) {
            Ok(result) => BackendOutcome::Success {
                status: result.status.as_str().to_string(),
                result: protocol::wire_execution_result(&result),
                warnings: result.warnings.clone(),
            },
            Err(failure) => BackendOutcome::Failure(failure),
        }
    }
}

fn run_unity(
    request: &CoreRequest,
    dry_run: bool,
    progress: &mut dyn FnMut(&ProgressUpdate) -> std::io::Result<()>,
) -> BackendOutcome {
    let plan = match unity::plan_unity(&request.project_path, request.mode, request.plugin_version)
    {
        Ok(plan) => plan,
        Err(failure) => return BackendOutcome::Failure(failure),
    };
    if dry_run {
        return BackendOutcome::Success {
            status: "dry_run".to_string(),
            result: serde_json::json!({
                "status": "dry_run",
                "plan": protocol::wire_unity_plan(&plan),
            }),
            warnings: Vec::new(),
        };
    }
    match unity::execute_unity(&plan, progress) {
        Ok(result) => BackendOutcome::Success {
            status: result.status.as_str().to_string(),
            result: protocol::wire_unity_execution_result(&result),
            warnings: result.warnings.clone(),
        },
        Err(failure) => BackendOutcome::Failure(failure),
    }
}

fn resolve_engine(cli: &Cli) -> Result<Engine, InstallerError> {
    if let Some(engine) = cli.globals.engine {
        return Ok(engine);
    }
    match &cli.command {
        Command::Install(options) => match unity::detect_project_engine(&options.project_path)? {
            EngineKind::Godot => Ok(Engine::Godot),
            EngineKind::Unity => Ok(Engine::Unity),
        },
        _ => Ok(Engine::Godot),
    }
}

fn engine_option_conflict(cli: &Cli, engine: Engine) -> Option<InstallerError> {
    if engine != Engine::Unity {
        return None;
    }
    let options = match &cli.command {
        Command::Install(options) | Command::New(options) => options,
        _ => return None,
    };
    let conflict = |flag: &str| {
        InstallerError::validation(
            "REQUEST_INVALID",
            format!("{flag} is only valid for --engine godot"),
        )
    };
    if options.name.is_some() {
        return Some(conflict("--name"));
    }
    if options.godot_version.is_some() {
        return Some(conflict("--godot-version"));
    }
    if options.godot_path.is_some() {
        return Some(conflict("--godot-path"));
    }
    if options.launch {
        return Some(conflict("--launch"));
    }
    if options.create_launch_entry {
        return Some(conflict("--create-launch-entry"));
    }
    if !options.download_godot {
        return Some(conflict("--no-download-godot"));
    }
    None
}

pub fn execute_with_backend(
    backend: &mut dyn InstallerBackend,
    cli: &Cli,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> std::io::Result<ExitCode> {
    match &cli.command {
        Command::Help(topic) => {
            write_help_for_output(stdout, cli.globals.output, *topic)?;
            return Ok(ExitCode::Success);
        }
        Command::Version => {
            write_version(stdout, cli.globals.output)?;
            return Ok(ExitCode::Success);
        }
        Command::Install(_) | Command::New(_) => {}
    }
    let engine = match resolve_engine(cli) {
        Ok(engine) => engine,
        Err(failure) => {
            write_error(stdout, cli.globals.output, &failure)?;
            return Ok(exit_for_error(&failure));
        }
    };
    if let Some(failure) = engine_option_conflict(cli, engine) {
        write_error(stdout, cli.globals.output, &failure)?;
        return Ok(exit_for_error(&failure));
    }

    let request = core_request(cli, engine).expect("install/new always produce a core request");
    let mut progress_writer = ProgressWriter::new();
    let outcome = {
        let mut sink = |update: &ProgressUpdate| -> std::io::Result<()> {
            progress_writer.write(stderr, update)
        };
        let step_count = match request.engine {
            Engine::Godot => STEP_COUNT,
            Engine::Unity => UNITY_STEP_COUNT,
        };
        sink(&ProgressUpdate::of(
            "Resolving installation plan",
            1,
            step_count,
        ))?;
        backend.run(&request, cli.globals.dry_run, &mut sink)
    };

    match outcome {
        BackendOutcome::Failure(failure) => {
            write_error(stdout, cli.globals.output, &failure)?;
            Ok(exit_for_error(&failure))
        }
        BackendOutcome::Success {
            status,
            result,
            warnings,
        } => {
            if cli.globals.output == Output::Json {
                write_json_success(stdout, &status, result)?;
            } else if status == "dry_run" {
                stdout.write_all(b"Installation plan (no changes made):\n")?;
                serde_json::to_writer_pretty(&mut *stdout, &result["plan"])?;
                stdout.write_all(b"\n")?;
                stdout.flush()?;
            } else if status == ExecutionStatus::PartialSuccess.as_str() {
                stdout.write_all(
                    b"LAUNCH_FAILED: Installation completed, but requested Godot launch failed.\n",
                )?;
                stdout.flush()?;
            } else {
                stdout.write_all(b"Installation success.\n")?;
                stdout.flush()?;
            }
            for warning in &warnings {
                writeln!(stderr, "Warning: {warning}")?;
            }
            stderr.flush()?;
            Ok(exit_for_status(&status))
        }
    }
}

pub fn run(cli: &Cli) -> u8 {
    let stdout = std::io::stdout();
    let mut stdout = stdout.lock();
    let stderr = std::io::stderr();
    let mut stderr = stderr.lock();
    let mut backend = ProductionBackend::default();
    match execute_with_backend(&mut backend, cli, &mut stdout, &mut stderr) {
        Ok(code) => code.code(),
        Err(_) => 1,
    }
}

pub fn report_parse_failure(args: &[String], failure: ParseFailure) -> u8 {
    let output = requested_output(args);
    let result = if output == Output::Json {
        let stdout = std::io::stdout();
        let mut writer = stdout.lock();
        write_parse_error(&mut writer, output, failure)
    } else {
        let stderr = std::io::stderr();
        let mut writer = stderr.lock();
        write_parse_error(&mut writer, output, failure)
    };
    if result.is_err() {
        return 1;
    }
    ExitCode::ValidationFailure.code()
}
