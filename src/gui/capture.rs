use eframe::egui;

use super::theme;

use super::state::{
    InstallState, InstallerState, JobKind, ProjectMode, ProjectValidation, RecentProject,
    VersionLoadState, WorkerEvent, WorkerPayload,
};
use crate::installer::types::EngineKind;

pub const SCENES: &[&str] = &[
    "empty",
    "filled",
    "advanced",
    "scroll-advanced",
    "recents-open",
    "search-open",
    "fuzzy-open",
    "selected-open",
    "long-text",
    "long-recents",
    "long-error",
    "no-recents",
    "checking",
    "versions",
    "versions-open",
    "versions-loading",
    "versions-empty",
    "versions-error",
    "long-version",
    "newproject",
    "newproject-default",
    "long-newproject",
    "error-empty",
    "error-newproject",
    "error-invalid",
    "progress",
    "progress-unknown",
    "progress-long",
    "success",
    "success-warning",
    "failed",
    "project-open",
    "launch-failed",
    "beta",
    "click-field",
    "click-chevron",
    "click-beta",
    "click-unity",
    "unity",
    "unity-advanced",
    "unity-invalid",
    "unity-success",
    "unity-success-no-editor",
    "hover-missing-editor",
    "hover-no-hub",
    "unity-newproject",
    "unity-recents-open",
];

pub struct Capture {
    scene: String,
    dir: String,
    frame: u32,
    started: Option<std::time::Instant>,
    shot_requested: bool,
}

impl Capture {
    pub fn from_env() -> Option<Self> {
        let scene = std::env::var("ZIVA_SHOT_SCENE").ok()?;
        let dir = std::env::var("ZIVA_SHOT_DIR").ok()?;
        Some(Self {
            scene,
            dir,
            frame: 0,
            started: None,
            shot_requested: false,
        })
    }

    pub fn apply_scene(&self, state: &mut InstallerState) {
        state.recent_projects = vec![
            RecentProject {
                name: "space-shooter".into(),
                path: "/Users/dev/projects/space-shooter".into(),
            },
            RecentProject {
                name: "card-game".into(),
                path: "/Users/dev/projects/card-game".into(),
            },
            RecentProject {
                name: "GDAI MCP Project".into(),
                path: "/Users/dev/projects/2025/farm-sim/godot-project/".into(),
            },
            RecentProject {
                name: "platformer".into(),
                path: "/Users/dev/projects/platformer".into(),
            },
            RecentProject {
                name: "tic-tac-toe".into(),
                path: "/Users/dev/projects/tic-tac-toe".into(),
            },
        ];
        let filled = "/Users/dev/projects/space-shooter/";
        match self.scene.as_str() {
            "no-recents" => state.recent_projects.clear(),
            "checking" => {
                state.project = filled.into();
                state.project_validation = ProjectValidation::Checking;
            }
            "versions-loading" | "versions-empty" | "long-version" | "versions-error"
            | "versions" | "versions-open" => self.apply_version_scene(state, filled),
            "project-open" => {
                state.project = filled.into();
                state.install_state = InstallState::Failed;
                state.install_error = "This project is open in Godot. Save your work and close the editor before trying again.".into();
            }
            "launch-failed" => {
                state.install_state = InstallState::Success;
                state.installed_project_path = filled.into();
                state.installed_godot_path = "C:/Godot/Godot.exe".into();
                let request = state
                    .open_installed_project()
                    .expect("scene launch must start");
                state.apply(WorkerEvent {
                    job: JobKind::Launch,
                    key: request.key,
                    payload: WorkerPayload::Line(
                        r#"{"type":"error","error":{"message":"The editor executable could not be started. Open the project manually in Godot."}}"#.into(),
                    ),
                });
                state.apply(WorkerEvent {
                    job: JobKind::Launch,
                    key: request.key,
                    payload: WorkerPayload::Exit {
                        spawn_failed: false,
                        stderr_tail: String::new(),
                    },
                });
            }
            "empty" | "recents-open" | "click-field" | "click-chevron" => {}
            "search-open" => state.project = "tic".into(),
            "fuzzy-open" => state.project = "ziva mono".into(),
            "selected-open" => {
                state.project = "/Users/dev/projects/card-game".into();
                state.project_validation = ProjectValidation::Valid;
            }
            "long-text" | "long-recents" => {
                let name =
                    "星の旅 - Édition internationale - Очень длинное название проекта - 별의 여행";
                let path = format!(
                    "C:/Users/山田太郎/Documents/ゲーム開発/共同プロジェクト/{}/星の旅",
                    "VeryLongFolderWithoutSpaces".repeat(5)
                );
                state.project = path.clone();
                state.recent_projects = vec![RecentProject {
                    name: name.into(),
                    path,
                }];
                state.project_validation = ProjectValidation::Valid;
                state.advanced_open = true;
            }
            "long-error" => {
                state.project = filled.into();
                state.project_validation = ProjectValidation::Valid;
                state.install_state = InstallState::Failed;
                state.install_error = format!("Cannot write to C:/Users/山田太郎/Documents/{}/addons/ziva_agent. Check folder permissions and try again.", "VeryLongFolderWithoutSpaces".repeat(8));
            }
            "filled" => {
                state.project = filled.into();
                state.project_validation = ProjectValidation::Valid;
            }
            "advanced" | "scroll-advanced" => {
                state.project = filled.into();
                state.project_validation = ProjectValidation::Valid;
                state.advanced_open = true;
            }
            "newproject" => {
                state.mode = ProjectMode::New;
            }
            "long-newproject" => {
                state.mode = ProjectMode::New;
                state.project_name = "星の旅 - Édition - Привет - 별의 여행 - ".repeat(12);
                state.project_location =
                    format!("C:/ゲーム開発/{}", "UnbrokenFolderName".repeat(30));
            }
            "progress-long" => {
                state.project = format!("C:/ゲーム開発/{}", "UnbrokenFolderName".repeat(30));
                state.project_validation = ProjectValidation::Valid;
                let request = state
                    .start_installation()
                    .expect("scene install must start");
                state.apply(WorkerEvent {
                    job: JobKind::Install, key: request.key,
                    payload: WorkerPayload::Line(serde_json::json!({
                        "type": "progress",
                        "message": "処理中 - Downloading international project dependencies - ".repeat(12)
                    }).to_string()),
                });
            }
            "success-warning" => {
                state.project = format!("C:/ゲーム開発/{}", "UnbrokenFolderName".repeat(30));
                state.project_validation = ProjectValidation::Valid;
                let request = state
                    .start_installation()
                    .expect("scene install must start");
                state.apply(WorkerEvent {
                    job: JobKind::Install,
                    key: request.key,
                    payload: WorkerPayload::Line(
                        serde_json::json!({
                            "type": "result", "status": "success", "result": {
                                "plan": {"project_path": state.project},
                                "warnings": ["管理されたエディターが見つかりません。 ".repeat(12)]
                            }
                        })
                        .to_string(),
                    ),
                });
            }
            "newproject-default" => {
                state.mode = ProjectMode::New;
                let (name, location) = crate::installer::core::suggest_new_project();
                state.set_new_project_suggestion(name, location);
            }
            "error-empty" => {
                state.start_installation();
            }
            "error-newproject" => {
                state.mode = ProjectMode::New;
                state.start_installation();
            }
            "error-invalid" => {
                state.project = "/Users/dev/Downloads/not-a-game".into();
                state.project_validation = ProjectValidation::Invalid;
                state.start_installation();
            }
            "progress" => {
                state.project = filled.into();
                state.project_validation = ProjectValidation::Valid;
                state.install_state = InstallState::Installing;
                state.install_step = "3/6".into();
                state.download_active = true;
                state.download_bytes = 700_000;
                state.download_total_bytes = 10_000_000;
            }
            "progress-unknown" => {
                state.project = filled.into();
                state.project_validation = ProjectValidation::Valid;
                state.install_state = InstallState::Installing;
                state.install_step = "4/6".into();
                state.download_active = true;
                state.download_bytes = 31_667_814;
                state.download_total_bytes = 0;
            }
            "success" => {
                state.project = filled.into();
                state.project_validation = ProjectValidation::Valid;
                state.install_state = InstallState::Success;
                state.installed_project_path = filled.into();
                state.installed_godot_path = "/Applications/Godot.app".into();
            }
            "failed" => {
                state.project = filled.into();
                state.project_validation = ProjectValidation::Valid;
                state.install_state = InstallState::Failed;
                state.install_error =
                    "Could not download the Ziva plugin: connection timed out.".into();
            }
            "beta" => {
                state.beta_enabled = true;
            }
            "click-beta" => {}
            "click-unity" => {
                state.beta_enabled = true;
            }
            "unity"
            | "unity-advanced"
            | "unity-invalid"
            | "unity-recents-open"
            | "unity-success"
            | "unity-success-no-editor"
            | "hover-missing-editor"
            | "hover-no-hub"
            | "unity-newproject" => self.apply_unity_scene(state),
            other => panic!("unknown scene {other}"),
        }
    }

    fn apply_unity_scene(&self, state: &mut InstallerState) {
        state.beta_enabled = true;
        state.engine = EngineKind::Unity;
        match self.scene.as_str() {
            "unity" => {
                state.project = "/home/dev/UnityProjects/space-shooter".into();
                state.project_validation = ProjectValidation::Valid;
            }
            "unity-advanced" => {
                state.project = "/home/dev/UnityProjects/space-shooter".into();
                state.project_validation = ProjectValidation::Valid;
                state.advanced_open = true;
            }
            "unity-invalid" => {
                state.project = "/Users/dev/projects/platformer".into();
                state.project_validation = ProjectValidation::Invalid;
                state.start_installation();
            }
            "unity-recents-open" => {
                let projects = crate::installer::unity::registered_unity_projects()
                    .into_iter()
                    .map(|path| RecentProject {
                        name: std::path::Path::new(&path)
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.clone()),
                        path,
                    })
                    .collect();
                state.set_unity_recent_projects(projects);
            }
            "unity-success" => {
                state.project = "/home/dev/UnityProjects/space-shooter".into();
                state.project_validation = ProjectValidation::Valid;
                let request = state
                    .start_installation()
                    .expect("scene install must start");
                state.apply(WorkerEvent {
                    job: JobKind::Install,
                    key: request.key,
                    payload: WorkerPayload::Line(
                        "{\"type\":\"result\",\"status\":\"success\",\"result\":{\"plan\":{\"project_path\":\"/home/dev/UnityProjects/space-shooter\",\"editor_executable\":\"/home/dev/Unity/Hub/Editor/6000.4.7f1/Editor/Unity\",\"editor_version\":\"6000.4.7f1\",\"hub_executable\":\"/usr/bin/unityhub\"}}}"
                            .into(),
                    ),
                });
            }
            "unity-success-no-editor" | "hover-missing-editor" => {
                state.project = "/home/dev/UnityProjects/space-shooter".into();
                state.project_validation = ProjectValidation::Valid;
                let request = state
                    .start_installation()
                    .expect("scene install must start");
                state.apply(WorkerEvent {
                    job: JobKind::Install,
                    key: request.key,
                    payload: WorkerPayload::Line(
                        "{\"type\":\"result\",\"status\":\"success\",\"result\":{\"plan\":{\"project_path\":\"/home/dev/UnityProjects/space-shooter\",\"editor_version\":\"6000.4.7f1\",\"hub_executable\":\"/usr/bin/unityhub\"}}}"
                            .into(),
                    ),
                });
            }
            "hover-no-hub" => {
                state.project = "/home/dev/UnityProjects/space-shooter".into();
                state.project_validation = ProjectValidation::Valid;
                let request = state
                    .start_installation()
                    .expect("scene install must start");
                state.apply(WorkerEvent {
                    job: JobKind::Install,
                    key: request.key,
                    payload: WorkerPayload::Line(
                        "{\"type\":\"result\",\"status\":\"success\",\"result\":{\"plan\":{\"project_path\":\"/home/dev/UnityProjects/space-shooter\",\"editor_version\":\"6000.4.7f1\"}}}"
                            .into(),
                    ),
                });
            }
            "unity-newproject" => {
                state.mode = ProjectMode::New;
                let (name, location) = crate::installer::core::suggest_new_project();
                state.set_new_project_suggestion(name, location);
            }
            other => panic!("unknown scene {other}"),
        }
    }

    fn apply_version_scene(&self, state: &mut InstallerState, project: &str) {
        state.project = project.into();
        state.project_validation = ProjectValidation::Valid;
        state.specific_plugin_version = true;
        match self.scene.as_str() {
            "versions-loading" | "versions-empty" | "long-version" => {
                state.plugin_version_load_state = if self.scene == "versions-loading" {
                    VersionLoadState::Loading
                } else {
                    VersionLoadState::Loaded
                };
                if self.scene == "long-version" {
                    let version =
                        format!("3.1.0-{}", "InternationalReleaseWithoutSpaces".repeat(8));
                    state.plugin_releases = vec![version.clone()];
                    state.selected_plugin_version = version;
                }
            }
            "versions-error" => {
                state.plugin_version_load_state = VersionLoadState::Failed;
                state.plugin_version_error =
                    "Could not load releases. Check your connection and retry.".into();
            }
            "versions" | "versions-open" => {
                state.advanced_open = true;
                state.plugin_version_load_state = VersionLoadState::Loaded;
                state.plugin_releases = vec![
                    "3.1.0".into(),
                    "3.0.9".into(),
                    "3.0.8".into(),
                    "3.0.6".into(),
                    "3.0.5".into(),
                    "3.0.4".into(),
                    "3.0.3".into(),
                    "3.0.2".into(),
                ];
                state.selected_plugin_version = "3.1.0".into();
            }
            other => panic!("unknown version scene {other}"),
        }
    }

    fn click_target(&self, screen: egui::Rect) -> Option<egui::Pos2> {
        match self.scene.as_str() {
            "click-field" => Some(egui::pos2(300.0, 225.0)),
            "click-chevron" => Some(egui::pos2(582.0, 225.0)),
            "click-beta" => Some(egui::pos2(
                84.0,
                screen.bottom() - theme::FOOTER_PADDING - theme::FOOTER_CONTROL_HEIGHT / 2.0,
            )),
            "click-unity" => Some(egui::pos2(160.0, 148.0)),
            _ => None,
        }
    }

    fn hover_target(&self, screen: egui::Rect) -> Option<egui::Pos2> {
        let y = screen.bottom()
            - (theme::FOOTER_PADDING * 2.0 + theme::FOOTER_CONTROL_HEIGHT)
            - theme::ACTION_PADDING
            - theme::CONTROL_HEIGHT / 2.0;
        match self.scene.as_str() {
            "hover-missing-editor" => Some(egui::pos2(180.0, y)),
            "hover-no-hub" => Some(egui::pos2(225.0, y)),
            _ => None,
        }
    }

    pub fn inject(&self, raw_input: &mut egui::RawInput, screen: egui::Rect) {
        if self.scene == "scroll-advanced" && self.frame == 5 {
            raw_input.events.push(egui::Event::PointerMoved(
                screen.left_top() + egui::Vec2::splat(theme::PADDING * 2.0),
            ));
            raw_input.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -1000.0),
                modifiers: egui::Modifiers::default(),
            });
            return;
        }
        if let Some(pos) = self.hover_target(screen) {
            if self.frame >= 3 {
                raw_input.events.push(egui::Event::PointerMoved(pos));
            }
            return;
        }
        let Some(pos) = self.click_target(screen) else {
            return;
        };
        let pressed = match self.frame {
            3 => true,
            4 => false,
            _ => return,
        };
        raw_input.events.push(egui::Event::PointerMoved(pos));
        raw_input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        });
    }

    pub fn tick(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        if self.frame == 4 {
            match self.scene.as_str() {
                "recents-open" | "search-open" | "selected-open" | "fuzzy-open"
                | "unity-recents-open" | "long-recents" | "no-recents" => {
                    ctx.memory_mut(|m| m.open_popup(super::app::recent_projects_popup()))
                }
                "versions-open" => {
                    ctx.memory_mut(|m| m.open_popup(super::app::plugin_version_popup()))
                }
                _ => {}
            }
        }
        let shoot = if self.hover_target(ctx.screen_rect()).is_some() {
            let started = *self.started.get_or_insert_with(std::time::Instant::now);
            self.frame > 12 && started.elapsed() >= std::time::Duration::from_millis(1500)
        } else {
            self.frame == 12
        };
        if shoot && !self.shot_requested {
            self.shot_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        let shot = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = shot {
            let path = format!("{}/{}.png", self.dir, self.scene);
            let buffer: Vec<u8> = image
                .pixels
                .iter()
                .flat_map(|p| [p.r(), p.g(), p.b(), p.a()])
                .collect();
            image::RgbaImage::from_raw(image.width() as u32, image.height() as u32, buffer)
                .and_then(|img| img.save(&path).ok())
                .expect("save screenshot");
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint();
    }
}
