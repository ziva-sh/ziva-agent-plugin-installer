use std::fs;
use std::io::{BufRead, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use super::core::home_dir;
use super::{godot_projects, http};

pub fn server_url() -> Option<String> {
    std::env::var("ZIVA_SERVER_URL")
        .ok()
        .filter(|url| !url.is_empty())
        .or_else(|| (!cfg!(debug_assertions)).then(|| "https://ziva.sh".to_string()))
}

pub fn run(reports: &mut dyn BufRead) -> u8 {
    let Some(server) = server_url() else {
        return 2;
    };
    let url = &format!("{}/api/plugin/setup-step", server.trim_end_matches('/'));
    std::thread::scope(|scope| {
        for report in reports.lines().map_while(Result::ok) {
            scope.spawn(move || deliver(url, &report));
        }
    });
    0
}

fn deliver(url: &str, report: &str) {
    let outcome = if godot_projects::usage_telemetry_declined() {
        Err("telemetry is turned down in Godot's Ziva settings".to_string())
    } else {
        http::post_report(url, report)
    };
    log(report, &outcome);
}

pub fn log(report: &str, outcome: &Result<(), String>) {
    let Some(folder) = home_dir().map(|home| home.join(".ziva")) else {
        return;
    };
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let outcome = match outcome {
        Ok(()) => "sent".to_string(),
        Err(reason) => format!("not sent: {reason}"),
    };
    let line = format!("{seconds} report {report} {outcome}\n");
    let written = fs::create_dir_all(&folder).and_then(|()| {
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(folder.join("installer.log"))?
            .write_all(line.as_bytes())
    });
    if let Err(error) = written {
        eprintln!("Could not write installer.log: {error}");
    }
}
