use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use eframe::egui;

use super::state::{
    InstallState, InstallerState, JobKind, JobRequest, RankedProject, RecentProject,
    ValidationRequest, WorkerEvent, WorkerPayload, MAX_RECENT_PROJECTS,
};
use super::theme;
use super::theme::{CONTROL_HEIGHT, FORM_CONTROL_HEIGHT};
use super::widgets::{self, Button, ButtonStyle, Field};
use crate::cli::VERSION;
use crate::installer::core;
use crate::installer::godot_projects;
use crate::installer::report;
use crate::installer::types::EngineKind;
use crate::installer::unity;

const PRIVACY_URL: &str = "https://ziva.sh/privacy";
const TERMS_URL: &str = "https://ziva.sh/terms";
const HELP_URL: &str = "https://ziva.sh/discord";

pub const LOGO_PNG: &[u8] = include_bytes!("../../resources/ziva-mark.png");

#[cfg(target_os = "macos")]
const APP_ICON_PNG: &[u8] = include_bytes!("../../resources/icon-macos.png");
#[cfg(not(target_os = "macos"))]
const APP_ICON_PNG: &[u8] = include_bytes!("../../resources/icon.png");

const ROW_GAP: f32 = 12.0;

pub fn recent_projects_popup() -> egui::Id {
    egui::Id::new("ziva-recent-projects")
}

pub fn plugin_version_popup() -> egui::Id {
    egui::Id::new("ziva-plugin-version")
}

struct RunningJob {
    job: JobKind,
    key: u64,
    child: Child,
    stderr: Arc<Mutex<String>>,
}

struct PrefetchWorker {
    key: u64,
    stdin: ChildStdin,
}

pub struct InstallerApp {
    state: InstallerState,
    prefetch: Option<PrefetchWorker>,
    executable: PathBuf,
    events_tx: Sender<WorkerEvent>,
    events_rx: Receiver<WorkerEvent>,
    validation_tx: Sender<(u64, bool)>,
    validation_rx: Receiver<(u64, bool)>,
    recent_rx: Option<Receiver<Vec<RecentProject>>>,
    unity_recent_rx: Option<Receiver<Vec<RecentProject>>>,
    jobs: Vec<RunningJob>,
    logo: Option<egui::TextureHandle>,
    startup_error: Option<String>,
    reporter: Option<(Sender<String>, JoinHandle<()>)>,
    run_id: String,
    reported_state: InstallState,
    install_ended: bool,
    #[cfg(debug_assertions)]
    capture: Option<super::capture::Capture>,
}

impl InstallerApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&cc.egui_ctx);
        #[cfg(debug_assertions)]
        if let Ok(scale) = std::env::var("ZIVA_SHOT_SCALE") {
            if let Ok(scale) = scale.parse::<f32>() {
                if scale.is_finite() && (1.0..=2.0).contains(&scale) {
                    cc.egui_ctx.set_zoom_factor(scale);
                }
            }
        }
        let (events_tx, events_rx) = channel();
        let (validation_tx, validation_rx) = channel();
        let (executable, startup_error) = match std::env::current_exe() {
            Ok(path) => (path, None),
            Err(_) => (
                PathBuf::new(),
                Some("The installer core is missing. Reinstall Ziva Installer.".to_string()),
            ),
        };
        let mut app = Self {
            state: InstallerState::default(),
            prefetch: None,
            executable,
            events_tx,
            events_rx,
            validation_tx,
            validation_rx,
            recent_rx: Some(spawn_recent_projects_load()),
            unity_recent_rx: Some(spawn_unity_recent_projects_load()),
            jobs: Vec::new(),
            logo: load_logo(&cc.egui_ctx),
            startup_error,
            reporter: None,
            run_id: uuid::Uuid::new_v4().to_string(),
            reported_state: InstallState::Idle,
            install_ended: false,
            #[cfg(debug_assertions)]
            capture: super::capture::Capture::from_env(),
        };
        #[cfg(debug_assertions)]
        let capture_mode = app.capture.is_some();
        #[cfg(not(debug_assertions))]
        let capture_mode = false;
        if let Some(message) = app.startup_error.clone() {
            app.state.install_error = message;
        } else if !capture_mode {
            let request = app.state.start_prefetch();
            app.prefetch = app.spawn_worker(&request).map(|stdin| PrefetchWorker {
                key: request.key,
                stdin,
            });
        }
        #[cfg(debug_assertions)]
        if let Some(capture) = &app.capture {
            capture.apply_scene(&mut app.state);
            app.recent_rx = None;
            app.unity_recent_rx = None;
        }
        app.reporter = report::server_url().map(|_| start_reporter(&app.executable));
        app.send_report("installer_opened");
        app
    }

    fn send_report(&self, step: &str) {
        let Some((reports, _)) = &self.reporter else {
            return;
        };
        let reached = self.state.reached();
        let mode = if self.state.is_new_project() {
            "new"
        } else {
            "existing"
        };
        let report = serde_json::json!({
            "runId": self.run_id,
            "step": step,
            "installerVersion": VERSION,
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "engine": self.state.engine.as_str(),
            "mode": (reached != "window").then_some(mode),
            "reached": reached,
            "errorCode": self.state.install_error_code,
        })
        .to_string();
        let _ = reports.send(report);
    }

    fn report_install_end(&mut self) {
        let state = self.state.install_state;
        if state == self.reported_state {
            return;
        }
        self.reported_state = state;
        let step = match state {
            InstallState::Success => "installer_finished",
            InstallState::Failed => "installer_failed",
            InstallState::Idle | InstallState::Installing => return,
        };
        self.install_ended = true;
        self.send_report(step);
    }

    fn spawn_job(&mut self, request: JobRequest) {
        match self.spawn_worker(&request) {
            Some(mut stdin) => {
                let _ = stdin.write_all(request.stdin.as_bytes());
                let _ = stdin.flush();
            }
            None => self.apply_spawn_failure(request),
        }
    }

    fn spawn_worker(&mut self, request: &JobRequest) -> Option<ChildStdin> {
        if self.executable.as_os_str().is_empty() {
            return None;
        }
        let mut child = worker_command(&self.executable, request.subcommand)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        let stdin = child.stdin.take();
        if let Some(stdout) = child.stdout.take() {
            let tx = self.events_tx.clone();
            let job = request.job;
            let key = request.key;
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if line.trim().is_empty() {
                        continue;
                    }
                    if tx
                        .send(WorkerEvent {
                            job,
                            key,
                            payload: WorkerPayload::Line(line),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        if let Some(mut stderr) = child.stderr.take() {
            let sink = Arc::clone(&stderr_tail);
            std::thread::spawn(move || {
                let mut buffer = String::new();
                let _ = stderr.read_to_string(&mut buffer);
                if let Ok(mut guard) = sink.lock() {
                    let tail: String = buffer.chars().rev().take(2048).collect();
                    *guard = tail.chars().rev().collect();
                }
            });
        }
        self.jobs.push(RunningJob {
            job: request.job,
            key: request.key,
            child,
            stderr: stderr_tail,
        });
        stdin
    }

    fn apply_spawn_failure(&mut self, request: JobRequest) {
        self.state.apply(WorkerEvent {
            job: request.job,
            key: request.key,
            payload: WorkerPayload::Exit {
                spawn_failed: true,
                stderr_tail: String::new(),
            },
        });
    }

    fn dispatch(&mut self, request: Option<JobRequest>) {
        let Some(request) = request else {
            return;
        };
        if request.job == JobKind::Install {
            if let Some(mut worker) = self.prefetch.take() {
                let running = self
                    .jobs
                    .iter_mut()
                    .any(|job| job.key == worker.key && matches!(job.child.try_wait(), Ok(None)));
                if worker.key == request.key
                    && running
                    && worker.stdin.write_all(request.stdin.as_bytes()).is_ok()
                    && worker.stdin.flush().is_ok()
                {
                    return;
                }
                self.kill_jobs(&[worker.key]);
            }
        }
        self.spawn_job(request);
    }

    fn cancel_prefetch(&mut self) {
        if self.prefetch.take().is_some() {
            self.state.cancel_prefetch();
        }
    }

    fn dispatch_validation(&mut self, request: Option<ValidationRequest>) {
        let Some(request) = request else {
            return;
        };
        let tx = self.validation_tx.clone();
        std::thread::spawn(move || {
            let valid = match request.engine {
                EngineKind::Godot => std::path::Path::new(&request.project_path)
                    .join("project.godot")
                    .is_file(),
                EngineKind::Unity => unity::unity_project_valid(&request.project_path),
            };
            let _ = tx.send((request.key, valid));
        });
    }

    fn kill_jobs(&mut self, keys: &[u64]) {
        self.jobs.retain_mut(|job| {
            if !keys.contains(&job.key) {
                return true;
            }
            let _ = job.child.kill();
            let _ = job.child.wait();
            false
        });
    }

    fn pump(&mut self) {
        while let Ok(event) = self.events_rx.try_recv() {
            self.state.apply(event);
        }
        let mut queued: Vec<JobRequest> = Vec::new();
        while let Ok((key, valid)) = self.validation_rx.try_recv() {
            queued.extend(self.state.apply_project_validation(key, valid));
        }
        for request in queued {
            self.spawn_job(request);
        }
        if let Some(receiver) = &self.recent_rx {
            if let Ok(projects) = receiver.try_recv() {
                self.recent_rx = None;
                if projects.is_empty() && self.state.project.is_empty() && !self.state.is_unity() {
                    self.open_new_project();
                }
                self.state.recent_projects = projects;
            }
        }
        if let Some(receiver) = &self.unity_recent_rx {
            if let Ok(projects) = receiver.try_recv() {
                self.state.set_unity_recent_projects(projects);
                self.unity_recent_rx = None;
            }
        }

        let mut finished: Vec<(JobKind, u64, String)> = Vec::new();
        self.jobs.retain_mut(|job| match job.child.try_wait() {
            Ok(Some(_)) => {
                let tail = job
                    .stderr
                    .lock()
                    .map(|guard| guard.clone())
                    .unwrap_or_default();
                finished.push((job.job, job.key, tail));
                false
            }
            Ok(None) => true,
            Err(_) => {
                finished.push((job.job, job.key, String::new()));
                false
            }
        });
        for (job, key, stderr_tail) in finished {
            std::thread::sleep(Duration::from_millis(10));
            while let Ok(event) = self.events_rx.try_recv() {
                self.state.apply(event);
            }
            self.state.apply(WorkerEvent {
                job,
                key,
                payload: WorkerPayload::Exit {
                    spawn_failed: false,
                    stderr_tail,
                },
            });
        }
    }

    fn header(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            if let Some(texture) = &self.logo {
                ui.add(
                    egui::Image::new(texture)
                        .fit_to_exact_size(egui::vec2(40.0, 40.0))
                        .tint(theme::TEXT_SUBTLE),
                );
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.label(egui::RichText::new("Install Ziva").size(theme::SIZE_TITLE));
                ui.label(
                    egui::RichText::new(if self.state.is_unity() {
                        "Your AI assistant, inside Unity."
                    } else {
                        "Your AI assistant, inside Godot."
                    })
                    .color(theme::TEXT_MUTED),
                );
            });
        });
    }

    fn project_mode(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none()
            .fill(theme::SURFACE)
            .rounding(egui::Rounding::same(theme::RADIUS))
            .inner_margin(egui::Margin::same(4.0))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let enabled = self.state.can_submit();
                    if widgets::segment(ui, "Existing project", self.state.is_existing(), enabled)
                        .clicked()
                    {
                        self.state.show_existing_project();
                    }
                    if widgets::segment(ui, "New project", self.state.is_new_project(), enabled)
                        .clicked()
                    {
                        self.open_new_project();
                    }
                });
            });
    }

    fn engine_section(&mut self, ui: &mut egui::Ui) {
        if !self.state.beta_enabled {
            return;
        }
        ui.label(
            theme::bold("Engine")
                .size(theme::SIZE_LABEL)
                .color(theme::TEXT_MUTED),
        );
        ui.add_space(theme::LABEL_GAP);
        let unity_supported = unity::unity_platform_suffix();
        let mut validation: Option<ValidationRequest> = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = ROW_GAP;
            let switchable = self.state.can_submit();
            if widgets::segment(ui, "Godot", !self.state.is_unity(), switchable).clicked() {
                validation = self.state.select_engine(EngineKind::Godot);
            }
            let mut unity = widgets::segment(
                ui,
                "Unity - beta",
                self.state.is_unity(),
                switchable && unity_supported.is_ok(),
            );
            if let Err(failure) = &unity_supported {
                unity = unity.on_hover_text(failure.message.clone());
            }
            if unity.clicked() {
                validation = self.state.select_engine(EngineKind::Unity);
            }
        });
        if self.state.is_unity() {
            self.cancel_prefetch();
        }
        if let Err(failure) = &unity_supported {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(&failure.message)
                    .size(theme::SIZE_LABEL)
                    .color(theme::TEXT_MUTED),
            );
        }
        self.dispatch_validation(validation);
        ui.add_space(theme::SECTION_GAP);
    }

    fn project_section(&mut self, ui: &mut egui::Ui) {
        ui.label(
            theme::bold(if self.state.is_unity() {
                "Unity project"
            } else {
                "Godot project"
            })
            .size(theme::SIZE_UI)
            .color(theme::TEXT),
        );
        ui.add_space(theme::LABEL_GAP);
        if self.state.is_existing() {
            self.existing_project_controls(ui);
        } else {
            self.new_project_controls(ui);
        }
    }

    fn existing_project_controls(&mut self, ui: &mut egui::Ui) {
        let is_unity = self.state.is_unity();
        let mut validation: Option<ValidationRequest> = None;
        let mut selected: Option<String> = None;
        let popup_id = recent_projects_popup();

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = ROW_GAP;
            let width = (ui.available_width() - CONTROL_HEIGHT - ROW_GAP).max(1.0);
            let field = Field {
                height: CONTROL_HEIGHT,
                leading: 40.0,
                trailing: 40.0,
                invalid: self.state.form_errors.project.is_some(),
                ..Field::default()
            }
            .show(
                ui,
                width,
                &mut self.state.project,
                "Search recent projects or paste a path",
            );
            widgets::search_icon(
                ui,
                field.rect.left_center() + egui::vec2(21.0, 0.0),
                theme::TEXT_MUTED,
            );
            let mut open_list = field.text.gained_focus() || field.text.clicked();
            if field.text.changed() {
                validation = self.state.request_project_validation();
                open_list = true;
            }

            let anchor = ui.interact(
                field.rect,
                ui.make_persistent_id("project-field-anchor"),
                egui::Sense::hover(),
            );
            let chevron_rect = egui::Rect::from_center_size(
                field.rect.right_center() - egui::vec2(22.0, 0.0),
                egui::vec2(40.0, field.rect.height()),
            );
            let toggle = ui.interact(
                chevron_rect,
                ui.make_persistent_id("project-dropdown"),
                egui::Sense::click(),
            );
            let was_open = ui.memory(|memory| memory.is_popup_open(popup_id));
            if toggle.clicked() {
                ui.memory_mut(|memory| memory.toggle_popup(popup_id));
            } else if open_list && !was_open {
                ui.memory_mut(|memory| memory.open_popup(popup_id));
            }
            let is_open = ui.memory(|memory| memory.is_popup_open(popup_id));
            widgets::chevron(
                ui,
                chevron_rect.center(),
                is_open,
                if toggle.hovered() {
                    theme::TEXT
                } else {
                    theme::TEXT_MUTED
                },
            );

            let ranked = self.state.ranked_recent_projects();
            egui::popup_above_or_below_widget(
                ui,
                popup_id,
                &anchor,
                side_with_room(ui, &anchor),
                egui::PopupCloseBehavior::CloseOnClickOutside,
                |ui| {
                    if ranked.is_empty() {
                        ui.set_min_width(field.rect.width());
                        ui.label(
                            egui::RichText::new(if is_unity {
                                "No Unity projects found"
                            } else {
                                "No Godot projects found"
                            })
                            .color(theme::TEXT_MUTED),
                        );
                        return;
                    }
                    popup_list(ui, field.rect.width(), !was_open, |ui| {
                        for project in ranked {
                            if recent_project_row(ui, &project).clicked() {
                                selected = Some(project.project.path.clone());
                            }
                        }
                    });
                },
            );

            if widgets::icon_button(ui, CONTROL_HEIGHT, widgets::folder_icon)
                .on_hover_text("Browse for a project folder")
                .clicked()
            {
                if let Some(folder) = rfd::FileDialog::new()
                    .set_title(if is_unity {
                        "Select an existing Unity project"
                    } else {
                        "Select an existing Godot project"
                    })
                    .pick_folder()
                {
                    self.state.project = folder.display().to_string();
                    validation = self.state.request_project_validation();
                }
            }
        });

        if let Some(path) = selected {
            ui.memory_mut(|memory| memory.close_popup());
            validation = self.state.select_recent_project(path);
        }
        self.dispatch_validation(validation);
        self.project_status(ui);
    }

    fn open_new_project(&mut self) {
        self.state.show_new_project();
        if self.state.new_project_form_is_empty() {
            self.suggest_new_project();
        }
    }

    fn suggest_new_project(&mut self) {
        let (name, location) = core::suggest_new_project();
        self.state.set_new_project_suggestion(name, location);
    }

    fn project_status(&self, ui: &mut egui::Ui) {
        if self.state.is_project_checking() {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(if self.state.is_unity() {
                    "Checking for Packages/manifest.json..."
                } else {
                    "Checking for project.godot..."
                })
                .color(theme::TEXT_MUTED),
            );
        }
        widgets::field_error(ui, self.state.form_errors.project);
        if self.state.project_validation == super::state::ProjectValidation::Valid {
            ui.add_space(8.0);
            card(ui, theme::card(theme::BORDER), |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&self.state.project)
                            .monospace()
                            .color(theme::TEXT_MUTED),
                    )
                    .wrap(),
                );
                ui.label(
                    egui::RichText::new("Project found")
                        .size(theme::SIZE_LABEL)
                        .color(theme::SUCCESS),
                );
            });
        }
    }

    fn new_project_controls(&mut self, ui: &mut egui::Ui) {
        card(ui, theme::card(theme::BORDER), |ui| {
            let width = ui.available_width();
            if !self.state.is_unity() {
                ui.label(theme::bold("Project name").size(theme::SIZE_UI));
                let name = Field {
                    invalid: self.state.form_errors.project_name.is_some(),
                    ..Field::default()
                }
                .show(ui, width, &mut self.state.project_name, "Project name");
                if name.text.changed() {
                    self.state.project_name_changed();
                }
                widgets::field_error(ui, self.state.form_errors.project_name);
                ui.add_space(4.0);
            }
            ui.label(theme::bold("Create in").size(theme::SIZE_UI));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = ROW_GAP;
                let browse = 100.0;
                let field_width = (ui.available_width() - browse - ROW_GAP).max(1.0);
                let location = Field {
                    invalid: self.state.form_errors.project_location.is_some(),
                    ..Field::default()
                }
                .show(
                    ui,
                    field_width,
                    &mut self.state.project_location,
                    "Choose where to create the project",
                );
                if location.text.changed() {
                    self.state.project_location_changed();
                }
                if Button::new("Browse", ButtonStyle::Surface)
                    .icon(widgets::folder_icon)
                    .min_size(egui::vec2(browse, FORM_CONTROL_HEIGHT))
                    .show(ui)
                    .clicked()
                {
                    if let Some(folder) = rfd::FileDialog::new()
                        .set_title("Select an empty project destination")
                        .pick_folder()
                    {
                        self.state.project_location = folder.display().to_string();
                        self.state.project_location_changed();
                    }
                }
            });
            widgets::field_error(ui, self.state.form_errors.project_location);
        });
    }

    fn installation_section(&mut self, ui: &mut egui::Ui) {
        ui.label(theme::bold("Installation").size(theme::SIZE_UI));
        ui.add_space(theme::LABEL_GAP);
        let mut job = None;
        card(ui, theme::settings_card(), |ui| {
            if !self.state.is_unity() {
                widgets::checkbox(
                    ui,
                    &mut self.state.launch_godot,
                    "Launch Godot when complete",
                    None,
                );
                ui.separator();
            }
            let mut specific = self.state.specific_plugin_version;
            let description = (!specific).then_some("Latest stable release (default)");
            if widgets::checkbox(
                ui,
                &mut specific,
                "Choose a specific Ziva version",
                description,
            )
            .changed()
            {
                job = self.state.toggle_specific_plugin_version();
                self.state.form_errors.plugin_version = None;
            }
            self.plugin_version_picker(ui, &mut job);
            widgets::field_error(ui, self.state.form_errors.plugin_version);
        });
        self.dispatch(job);
    }

    fn advanced_section(&mut self, ui: &mut egui::Ui) {
        if self.state.is_unity() {
            return;
        }
        widgets::disclosure(ui, &mut self.state.advanced_open, "Advanced options");
        if !self.state.advanced_open {
            return;
        }
        ui.add_space(12.0);
        card(ui, theme::settings_card(), |ui| {
            widgets::checkbox(
                ui,
                &mut self.state.create_launch_entry,
                "Create a launch entry for managed Godot",
                None,
            );
            ui.separator();
            widgets::checkbox(
                ui,
                &mut self.state.download_godot,
                "Download Godot if not found",
                None,
            );
        });
    }

    fn plugin_version_picker(&mut self, ui: &mut egui::Ui, job: &mut Option<JobRequest>) {
        if self.state.is_loading_plugin_versions() {
            ui.horizontal(|ui| {
                widgets::spinner(ui, 16.0);
                ui.label(
                    egui::RichText::new("Loading releases from GitHub...").color(theme::TEXT_MUTED),
                );
            });
        }
        if self.state.has_plugin_versions() {
            let width = ui.available_width();
            let selected = self.state.selected_plugin_version.clone();
            let popup_id = plugin_version_popup();
            let (rect, response) = ui
                .allocate_exact_size(egui::vec2(width, FORM_CONTROL_HEIGHT), egui::Sense::click());
            let was_open = ui.memory(|memory| memory.is_popup_open(popup_id));
            if response.clicked() {
                ui.memory_mut(|memory| memory.toggle_popup(popup_id));
            }
            let open = ui.memory(|memory| memory.is_popup_open(popup_id));
            ui.painter().rect(
                rect,
                egui::Rounding::same(theme::RADIUS),
                if response.hovered() {
                    theme::SURFACE_SUBTLE
                } else {
                    theme::SURFACE
                },
                egui::Stroke::new(1.0_f32, theme::BORDER),
            );
            let text_rect = egui::Rect::from_min_max(
                rect.min + egui::vec2(14.0, 0.0),
                rect.max - egui::vec2(38.0, 0.0),
            );
            ui.painter()
                .with_clip_rect(text_rect.intersect(ui.clip_rect()))
                .text(
                    rect.left_center() + egui::vec2(14.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    &selected,
                    theme::body_font(theme::SIZE_BODY),
                    theme::TEXT,
                );
            response.clone().on_hover_text(&selected);
            widgets::chevron(
                ui,
                rect.right_center() - egui::vec2(20.0, 0.0),
                open,
                theme::TEXT_MUTED,
            );
            egui::popup_above_or_below_widget(
                ui,
                popup_id,
                &response,
                side_with_room(ui, &response),
                egui::PopupCloseBehavior::CloseOnClick,
                |ui| {
                    popup_list(ui, width, !was_open, |ui| {
                        for release in self.state.plugin_releases.clone() {
                            let checked = release == self.state.selected_plugin_version;
                            if picker_row(ui, &release, checked).clicked() {
                                self.state.selected_plugin_version = release;
                                self.state.form_errors.plugin_version = None;
                            }
                        }
                    });
                },
            );
        }
        if self.state.plugin_versions_failed() {
            ui.label(
                egui::RichText::new(&self.state.plugin_version_error).color(theme::DESTRUCTIVE),
            );
            if Button::new("Retry", ButtonStyle::Secondary)
                .show(ui)
                .clicked()
            {
                *job = self.state.retry_plugin_versions();
            }
        }
    }

    fn install_button(&mut self, ui: &mut egui::Ui) {
        let label = self.state.install_button_label();
        if Button::new(label, ButtonStyle::Primary)
            .enabled(self.state.can_submit())
            .min_size(egui::vec2(160.0, CONTROL_HEIGHT))
            .show(ui)
            .clicked()
        {
            let request = self.state.start_installation();
            self.dispatch(request);
        }
    }

    fn progress_panel(&mut self, ui: &mut egui::Ui) {
        if !self.state.is_installing() {
            return;
        }
        ui.label(egui::RichText::new("Installing Ziva").font(theme::bold_font(16.0)));
        ui.add(
            egui::Label::new(
                egui::RichText::new(if self.state.is_existing() {
                    &self.state.project
                } else {
                    &self.state.project_location
                })
                .monospace()
                .color(theme::TEXT_MUTED),
            )
            .wrap(),
        );
        ui.add_space(16.0);
        card(ui, theme::card(theme::BORDER), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                ui.add_sized(
                    egui::vec2(34.0, 20.0),
                    egui::Label::new(
                        egui::RichText::new(self.state.install_step_label())
                            .color(theme::TEXT_MUTED),
                    ),
                );
                widgets::spinner(ui, 12.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(self.state.install_message()).color(theme::TEXT),
                    )
                    .wrap(),
                );
            });
            if !self.state.has_download_progress() {
                return;
            }
            ui.add_space(12.0);
            let has_total = self.state.has_download_total();
            widgets::progress_bar(
                ui,
                ui.available_width(),
                has_total.then(|| self.state.download_progress_fraction()),
            );

            let size = self.state.download_size_label();
            if size.is_empty() && !has_total {
                return;
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(size)
                        .size(theme::SIZE_LABEL)
                        .color(theme::TEXT_MUTED),
                );
                if has_total {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(theme::bold(self.state.download_percent_label()));
                    });
                }
            });
        });
    }

    fn result_panels(&mut self, ui: &mut egui::Ui) {
        if self.state.is_failed() {
            card(ui, theme::card(theme::DESTRUCTIVE), |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    widgets::info_icon(ui, rect.center(), theme::DESTRUCTIVE);
                    ui.label(
                        egui::RichText::new("Installation failed").font(theme::bold_font(16.0)),
                    );
                });
                ui.add_space(8.0);
                ui.add(egui::Label::new(&self.state.install_error).wrap());
                ui.label(
                    egui::RichText::new("Resolve the problem above, then try again.")
                        .color(theme::TEXT_MUTED),
                );
            });
        }
        if self.state.is_success() {
            card(ui, theme::card(theme::SUCCESS), |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    widgets::check_icon(ui, rect.center(), theme::SUCCESS);
                    ui.label(egui::RichText::new("Ziva is installed").font(theme::bold_font(16.0)));
                });
                ui.add_space(8.0);
                ui.add(egui::Label::new(self.state.install_message()).wrap());
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&self.state.installed_project_path)
                            .monospace()
                            .color(theme::TEXT_MUTED),
                    )
                    .wrap(),
                );
            });
        }
    }

    fn action_bar(&mut self, ui: &mut egui::Ui) {
        let mut reset = false;
        let mut request = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
            if self.state.is_installing() {
                ui.label(egui::RichText::new("Installing Ziva...").color(theme::TEXT_MUTED));
            } else if self.state.is_failed() {
                if Button::new("Try again", ButtonStyle::Primary)
                    .show(ui)
                    .clicked()
                {
                    reset = true;
                }
            } else if self.state.is_success() {
                let missing = self.state.missing_editor_label();
                let label = if self.state.is_unity() && !self.state.has_editor_to_open() {
                    missing.as_str()
                } else {
                    "Open project"
                };
                if Button::new(label, ButtonStyle::Primary)
                    .enabled(self.state.can_open_project())
                    .show(ui)
                    .on_hover_text(if self.state.has_editor_to_open() { "Open the installed project in its compatible editor." } else { "This project requires an editor that is not installed. Use Unity Hub to install it." })
                    .clicked()
                {
                    request = self.state.open_installed_project();
                }
                if self.state.is_unity()
                    && Button::new("Open Unity Hub", ButtonStyle::Secondary)
                        .enabled(self.state.has_hub_to_open() && self.state.can_open_hub())
                        .show(ui)
                        .on_hover_text(
                            if self.state.has_hub_to_open() { "Unity Hub can install the editor version this project requires." } else { "Unity Hub was not found on this machine." },
                        )
                        .clicked()
                {
                    request = self.state.open_unity_hub();
                }
                if Button::new("Install another", ButtonStyle::Secondary)
                    .show(ui)
                    .clicked()
                {
                    reset = true;
                }
            } else {
                self.install_button(ui);
            }
        });
        self.dispatch(request);
        if reset {
            let was_success = self.state.is_success();
            let cancelled = self.state.reset();
            self.kill_jobs(&cancelled);
            if was_success && self.state.is_new_project() {
                self.suggest_new_project();
            }
        }
    }

    fn footer(&mut self, ui: &mut egui::Ui) {
        theme::use_small_text(ui);
        let mut validation: Option<ValidationRequest> = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.label(egui::RichText::new(format!("v{VERSION}")).color(theme::TEXT_MUTED));
            if self.state.is_installing() {
                ui.label(
                    egui::RichText::new(if self.state.beta_enabled {
                        "Beta on"
                    } else {
                        "Beta"
                    })
                    .color(theme::TEXT_MUTED),
                );
            } else if widgets::link(
                ui,
                if self.state.beta_enabled {
                    "Beta on"
                } else {
                    "Beta"
                },
            )
            .on_hover_text("Beta features: Ziva for Unity")
            .clicked()
            {
                validation = self.state.toggle_beta();
            }
            let links = [
                ("Help", HELP_URL),
                ("Terms", TERMS_URL),
                ("Privacy", PRIVACY_URL),
            ];
            let links_width = ui.fonts(|fonts| {
                links
                    .iter()
                    .map(|(label, _)| {
                        fonts
                            .layout_no_wrap(
                                (*label).into(),
                                theme::body_font(theme::SIZE_LABEL),
                                theme::INFO,
                            )
                            .size()
                            .x
                    })
                    .sum::<f32>()
            }) + ui.spacing().item_spacing.x * (links.len() - 1) as f32;
            let remaining = ui.max_rect().right() - ui.cursor().min.x;
            ui.add_space((remaining - links_width).max(0.0));
            for (label, url) in links {
                if widgets::link(ui, label).clicked() {
                    let _ = open::that_detached(url);
                }
            }
        });
        self.dispatch_validation(validation);
    }
}

fn worker_command(executable: &Path, subcommand: &str) -> Command {
    let mut command = Command::new(executable);
    command.arg("__worker").arg(subcommand);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn start_reporter(executable: &Path) -> (Sender<String>, JoinHandle<()>) {
    let mut command = worker_command(executable, "report");
    let (reports, queued) = channel::<String>();
    let thread = std::thread::spawn(move || {
        let mut worker = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .and_then(|child| child.stdin.ok_or_else(|| std::io::Error::other("no input")));
        for report in queued {
            let handed_over = match &mut worker {
                Ok(input) => writeln!(input, "{report}").map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            if handed_over.is_err() {
                report::log(&report, &handed_over);
            }
        }
    });
    (reports, thread)
}

fn card(ui: &mut egui::Ui, frame: egui::Frame, contents: impl FnOnce(&mut egui::Ui)) {
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        contents(ui);
    });
}

const POPUP_MAX_HEIGHT: f32 = 260.0;

fn side_with_room(ui: &egui::Ui, anchor: &egui::Response) -> egui::AboveOrBelow {
    let below = ui.ctx().screen_rect().bottom() - anchor.rect.bottom();
    if below < POPUP_MAX_HEIGHT && anchor.rect.top() > below {
        egui::AboveOrBelow::Above
    } else {
        egui::AboveOrBelow::Below
    }
}

fn popup_list(
    ui: &mut egui::Ui,
    width: f32,
    scroll_to_top: bool,
    contents: impl FnOnce(&mut egui::Ui),
) {
    ui.set_min_width(width);
    ui.set_max_width(width);
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut scroll = egui::ScrollArea::vertical().max_height(POPUP_MAX_HEIGHT);
    if scroll_to_top {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    scroll.show(ui, contents);
}

fn recent_project_row(ui: &mut egui::Ui, ranked: &RankedProject) -> egui::Response {
    let width = ui.available_width();
    let mut name = highlighted(
        &ranked.project.name,
        &ranked.name_positions,
        theme::medium_font(theme::SIZE_UI),
        theme::TEXT,
    );
    let mut path = highlighted(
        &ranked.project.path,
        &ranked.path_positions,
        egui::FontId::monospace(theme::SIZE_LABEL),
        theme::TEXT_MUTED,
    );
    name.wrap.max_width = (width - 24.0).max(1.0);
    path.wrap.max_width = name.wrap.max_width;
    let name = ui.painter().layout_job(name);
    let path = ui.painter().layout_job(path);
    let height = name.size().y + path.size().y + 20.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            rect,
            egui::Rounding::same(theme::RADIUS_SMALL),
            theme::SURFACE_SUBTLE,
        );
    }
    let top = rect.left_top() + egui::vec2(12.0, 8.0);
    let path_top = top + egui::vec2(0.0, name.size().y + 4.0);
    ui.painter().galley(top, name, theme::TEXT);
    ui.painter().galley(path_top, path, theme::TEXT_MUTED);
    response
}

fn highlighted(
    text: &str,
    positions: &[usize],
    font: egui::FontId,
    base: egui::Color32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let mut push = |slice: &str, color: egui::Color32| {
        if slice.is_empty() {
            return;
        }
        job.append(
            slice,
            0.0,
            egui::TextFormat {
                font_id: font.clone(),
                color,
                ..Default::default()
            },
        );
    };
    let mut cursor = 0;
    for &start in positions {
        if start < cursor || !text.is_char_boundary(start) {
            continue;
        }
        let Some(character) = text[start..].chars().next() else {
            break;
        };
        let end = start + character.len_utf8();
        push(&text[cursor..start], base);
        push(&text[start..end], theme::INFO);
        cursor = end;
    }
    push(&text[cursor..], base);
    job
}

fn picker_row(ui: &mut egui::Ui, label: &str, checked: bool) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 34.0), egui::Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, egui::Rounding::same(6.0), theme::SURFACE_PRESSED);
    }
    let text_rect = egui::Rect::from_min_max(
        rect.min + egui::vec2(10.0, 0.0),
        rect.max - egui::vec2(30.0, 0.0),
    );
    ui.painter()
        .with_clip_rect(text_rect.intersect(ui.clip_rect()))
        .text(
            rect.left_center() + egui::vec2(10.0, 0.0),
            egui::Align2::LEFT_CENTER,
            label,
            theme::body_font(theme::SIZE_BODY),
            theme::TEXT,
        );
    if checked {
        widgets::check_icon(ui, rect.right_center() - egui::vec2(14.0, 0.0), theme::TEXT);
    }
    response.on_hover_text(label)
}

impl eframe::App for InstallerApp {
    #[cfg(debug_assertions)]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if let Some(capture) = &self.capture {
            capture.inject(raw_input, ctx.screen_rect());
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump();
        self.report_install_end();

        egui::TopBottomPanel::bottom("footer")
            .frame(egui::Frame::none().fill(theme::BACKGROUND).inner_margin(
                egui::Margin::symmetric(theme::PADDING, theme::FOOTER_PADDING),
            ))
            .show(ctx, |ui| self.footer(ui));
        egui::TopBottomPanel::bottom("actions")
            .frame(egui::Frame::none().fill(theme::BACKGROUND).inner_margin(
                egui::Margin::symmetric(theme::PADDING, theme::ACTION_PADDING),
            ))
            .show(ctx, |ui| self.action_bar(ui));

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(theme::BACKGROUND)
                    .inner_margin(egui::Margin::same(theme::PADDING)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.header(ui);
                        ui.add_space(theme::SECTION_GAP);
                        if self.state.is_installing() {
                            self.progress_panel(ui);
                        } else if self.state.is_success() || self.state.is_failed() {
                            self.result_panels(ui);
                        } else {
                            self.engine_section(ui);
                            self.project_mode(ui);
                            ui.add_space(16.0);
                            self.project_section(ui);
                            ui.add_space(theme::SECTION_GAP);
                            self.installation_section(ui);
                            ui.add_space(theme::SECTION_GAP);
                            self.advanced_section(ui);
                        }
                    });
            });

        #[cfg(debug_assertions)]
        if let Some(capture) = &mut self.capture {
            capture.tick(ctx);
        }

        if !self.jobs.is_empty() || self.recent_rx.is_some() || self.unity_recent_rx.is_some() {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        if let Some(remaining) = self.state.launch_cooldown_remaining() {
            ctx.request_repaint_after(remaining);
        }
    }
}

impl Drop for InstallerApp {
    fn drop(&mut self) {
        if !self.install_ended {
            self.send_report("installer_closed");
        }
        if let Some(worker) = self.prefetch.take() {
            drop(worker.stdin);
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            for job in self.jobs.iter_mut().filter(|job| job.key == worker.key) {
                while matches!(job.child.try_wait(), Ok(None))
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
        for job in &mut self.jobs {
            let _ = job.child.kill();
            let _ = job.child.wait();
        }
        if let Some((reports, thread)) = self.reporter.take() {
            drop(reports);
            let _ = thread.join();
        }
    }
}

fn spawn_recent_projects_load() -> Receiver<Vec<RecentProject>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let projects: Vec<RecentProject> = godot_projects::registered_godot_projects()
            .into_iter()
            .take(MAX_RECENT_PROJECTS)
            .map(|path| {
                let contents =
                    std::fs::read_to_string(std::path::Path::new(&path).join("project.godot"))
                        .unwrap_or_default();
                RecentProject {
                    name: godot_projects::project_display_name(&contents, &path),
                    path,
                }
            })
            .collect();
        let _ = tx.send(projects);
    });
    rx
}

fn spawn_unity_recent_projects_load() -> Receiver<Vec<RecentProject>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let projects: Vec<RecentProject> = unity::registered_unity_projects()
            .into_iter()
            .take(MAX_RECENT_PROJECTS)
            .map(|path| RecentProject {
                name: unity_project_display_name(&path),
                path,
            })
            .collect();
        let _ = tx.send(projects);
    });
    rx
}

fn unity_project_display_name(path: &str) -> String {
    let normalized = path.trim_end_matches(['/', '\\']);
    std::path::Path::new(normalized)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| normalized.to_string())
}

fn load_logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let image = image::load_from_memory(LOGO_PNG).ok()?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Some(ctx.load_texture("ziva-logo", color, egui::TextureOptions::LINEAR))
}

pub fn window_icon() -> Option<egui::IconData> {
    let image = image::load_from_memory(APP_ICON_PNG).ok()?.to_rgba8();
    Some(egui::IconData {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    })
}

fn entry_point_hint() -> String {
    #[cfg(windows)]
    let (home_var, parts) = ("USERPROFILE", [".ziva", "bin", "ziva-installer.cmd"]);
    #[cfg(not(windows))]
    let (home_var, parts) = ("HOME", [".ziva", "bin", "ziva-installer"]);
    if let Ok(home) = std::env::var(home_var) {
        let shim = parts
            .iter()
            .fold(std::path::PathBuf::from(home), |acc, part| acc.join(part));
        if shim.is_file() {
            return shim.display().to_string();
        }
    }
    std::env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| "ziva-agent-installer".to_string())
}

pub fn run() -> u8 {
    #[cfg(debug_assertions)]
    if std::env::var_os("ZIVA_SHOT_LIST").is_some() {
        println!("{}", super::capture::SCENES.join("\n"));
        return 0;
    }
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Ziva Installer")
        .with_inner_size(theme::DEFAULT_WINDOW_SIZE)
        .with_min_inner_size([400.0, 400.0]);
    #[cfg(debug_assertions)]
    {
        let dimension = |key: &str, default: f32| {
            std::env::var(key)
                .ok()
                .and_then(|value| value.parse::<f32>().ok())
                .filter(|value| value.is_finite())
                .unwrap_or(default)
                .clamp(400.0, 4096.0)
        };
        viewport = viewport.with_inner_size([
            dimension("ZIVA_SHOT_WIDTH", theme::DEFAULT_WINDOW_SIZE[0]),
            dimension("ZIVA_SHOT_HEIGHT", theme::DEFAULT_WINDOW_SIZE[1]),
        ]);
    }
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let attempt = |renderer: eframe::Renderer| {
        let options = eframe::NativeOptions {
            viewport: viewport.clone(),
            persist_window: false,
            renderer,
            ..Default::default()
        };
        eframe::run_native(
            "ziva-agent-installer",
            options,
            Box::new(|cc| Ok(Box::new(InstallerApp::new(cc)))),
        )
    };

    let glow_error = match attempt(eframe::Renderer::Glow) {
        Ok(()) => return 0,
        Err(error) => error,
    };
    eprintln!("OpenGL 2.0 is unavailable ({glow_error}); using the software renderer.");
    let wgpu_error = match attempt(eframe::Renderer::Wgpu) {
        Ok(()) => return 0,
        Err(error) => error,
    };

    let entry_point = entry_point_hint();
    eprintln!("Could not open the Ziva Installer window: {wgpu_error}");
    eprintln!();
    eprintln!("The installer can still run from the command line:");
    eprintln!("  {entry_point} install <PROJECT_PATH>");
    eprintln!("  {entry_point} help");
    1
}
