//! Runs yt-dlp. Output is consumed as JSON, never scraped from text meant for people.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use tauri::AppHandle;
use tokio::process::Command;

use crate::{auth, tools};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
static RUN_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum YtError {
    /// YouTube wants a signed-in session (bot check, age limit, private, members-only).
    SignInRequired,
    Other { message: String },
}

impl From<String> for YtError {
    fn from(message: String) -> Self {
        YtError::Other { message }
    }
}

fn classify(stderr: &str) -> YtError {
    let lower = stderr.to_lowercase();
    let sign_in = [
        "sign in to confirm",
        "sign in to view",
        "login_required",
        "private video",
        "members-only",
        "join this channel",
        "use --cookies",
    ];
    if sign_in.iter().any(|s| lower.contains(s)) {
        return YtError::SignInRequired;
    }
    let message = stderr
        .lines()
        .rev()
        .find(|l| l.starts_with("ERROR:"))
        .map(|l| l.trim_start_matches("ERROR:").trim().to_string())
        .unwrap_or_else(|| "yt-dlp failed without an error message.".into());
    YtError::Other { message }
}

/// A temporary plain-text cookie file for one yt-dlp run. yt-dlp refreshes
/// the cookies in it, so they are stored again (encrypted) before it is deleted.
struct CookieFile {
    app: AppHandle,
    path: PathBuf,
}

impl CookieFile {
    fn create(app: &AppHandle) -> Result<Option<Self>, String> {
        let Some(text) = auth::load(app) else {
            return Ok(None);
        };
        let dir = tools::data_dir(app)?.join("tmp");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let id = RUN_ID.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("c-{}-{id}.txt", std::process::id()));
        std::fs::write(&path, text).map_err(|e| e.to_string())?;
        Ok(Some(Self { app: app.clone(), path }))
    }
}

impl Drop for CookieFile {
    fn drop(&mut self) {
        if let Ok(text) = std::fs::read_to_string(&self.path) {
            if auth::is_signed_in(&self.app) && text.lines().count() > 2 {
                let _ = auth::save(&self.app, &text);
            }
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Builds a yt-dlp command with the options every run needs.
fn base_command(app: &AppHandle, cookies: Option<&CookieFile>) -> Result<Command, String> {
    let mut cmd = Command::new(tools::ytdlp_path(app)?);
    cmd.arg("--no-js-runtimes")
        .arg("--js-runtimes")
        .arg(format!("quickjs:{}", tools::qjs_path(app)?.display()))
        .arg("--ignore-config")
        .arg("--no-update")
        .arg("--encoding")
        .arg("utf-8")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(c) = cookies {
        cmd.arg("--cookies").arg(&c.path);
    }
    Ok(cmd)
}

/// Returns yt-dlp's full JSON description of one video.
pub async fn video_info(app: &AppHandle, url: &str) -> Result<serde_json::Value, YtError> {
    let cookies = CookieFile::create(app)?;
    let mut cmd = base_command(app, cookies.as_ref())?;
    cmd.arg("--no-playlist").arg("-J").arg("--").arg(url);
    let out = cmd
        .output()
        .await
        .map_err(|e| format!("Could not start yt-dlp: {e}"))?;
    drop(cookies);
    if !out.status.success() {
        return Err(classify(&String::from_utf8_lossy(&out.stderr)));
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|e| YtError::Other { message: format!("Unreadable yt-dlp output: {e}") })
}
