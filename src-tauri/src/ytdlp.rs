//! Runs yt-dlp. Output is consumed as JSON, never scraped from text meant for people.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use tauri::AppHandle;
use tokio::process::Command;

use crate::{auth, children, tools};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
static RUN_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum YtError {
    /// YouTube wants a signed-in session (bot check, age limit, private, members-only).
    SignInRequired,
    /// The user cancelled the download.
    Cancelled,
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
        .unwrap_or_else(|| "The download engine stopped without saying why. Try again.".into());
    YtError::Other { message: plain(&message) }
}

/// Turns yt-dlp's wording into a plain sentence with one suggested action.
/// Messages that are not recognised are passed on, without yt-dlp's prefixes.
fn plain(message: &str) -> String {
    let lower = message.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
    let text = if has(&["drm"]) {
        "This video is copy-protected and cannot be downloaded."
    } else if has(&["not available in your country", "blocked it in your country", "geo-restricted", "geo restricted"]) {
        "This video is not available in your country."
    } else if has(&["live event will begin", "premieres in", "premiere will begin"]) {
        "This video has not been shown yet. Try again once it is out."
    } else if has(&["playlist does not exist", "playlist is private"]) {
        "This playlist does not exist or is private."
    } else if has(&["video unavailable", "video is unavailable", "video is not available", "has been removed", "has been terminated", "no longer available", "does not exist"]) {
        "This video is not available on YouTube. It may have been removed or made private."
    } else if has(&["http error 429", "too many requests"]) {
        "YouTube is limiting requests from this connection. Wait a few minutes, then try again."
    } else if has(&["http error 403"]) {
        "YouTube refused the download. Try again; if it keeps failing, sign out and sign in again."
    } else if has(&["no space left", "errno 28", "not enough space"]) {
        "The disk is full. Free some space, then try again."
    } else if has(&["permission denied", "errno 13", "access is denied"]) {
        "Could not write to the download folder. Choose another folder in settings."
    } else if has(&["requested format is not available"]) {
        "YouTube no longer offers this quality for the video. Paste the link again to see what is available."
    } else if has(&["unsupported url", "incomplete youtube id", "is not a valid url", "truncated"]) {
        "This link does not lead to a YouTube video. Copy the link again from YouTube."
    } else if has(&[
        "getaddrinfo",
        "timed out",
        "unable to download webpage",
        "unable to download api page",
        "connection reset",
        "connection aborted",
        "network is unreachable",
        "winerror 10",
        "name resolution",
        "ssl",
    ]) {
        "Could not reach YouTube. Check your internet connection, then try again."
    } else {
        // "[youtube] dQw4w9WgXcQ: Something happened" -> "Something happened"
        let rest = match message.strip_prefix('[') {
            Some(after) => after.split_once("] ").map(|(_, r)| r).unwrap_or(message),
            None => message,
        };
        return match rest.split_once(": ") {
            Some((id, r)) if id.len() == 11 && !id.contains(' ') => r.to_string(),
            _ => rest.to_string(),
        };
    };
    text.to_string()
}

/// Runs a prepared command to its end and collects its output.
async fn run(mut cmd: Command) -> Result<std::process::Output, YtError> {
    let child = cmd.spawn().map_err(|e| format!("Could not start the download engine: {e}"))?;
    children::adopt(&child);
    child.wait_with_output().await.map_err(|e| YtError::Other { message: e.to_string() })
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
        .arg(format!("deno:{}", tools::deno_path(app)?.display()))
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

/// Returns yt-dlp's full JSON description of one video, both parsed and as
/// the raw bytes (kept so a download can start without analysing again).
pub async fn video_info(app: &AppHandle, url: &str) -> Result<(serde_json::Value, Vec<u8>), YtError> {
    match video_info_once(app, url).await {
        // While signed in, YouTube now and then refuses one request among
        // several at once; the same request passes a moment later.
        Err(YtError::SignInRequired) if auth::is_signed_in(app) => {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            video_info_once(app, url).await
        }
        other => other,
    }
}

async fn video_info_once(app: &AppHandle, url: &str) -> Result<(serde_json::Value, Vec<u8>), YtError> {
    let cookies = CookieFile::create(app)?;
    let mut cmd = base_command(app, cookies.as_ref())?;
    cmd.arg("--no-playlist").arg("-J").arg("--").arg(url);
    let out = run(cmd).await?;
    drop(cookies);
    if !out.status.success() {
        return Err(classify(&String::from_utf8_lossy(&out.stderr)));
    }
    let value = serde_json::from_slice(&out.stdout)
        .map_err(|e| YtError::Other { message: format!("The download engine gave an unreadable answer ({e}). Try again.") })?;
    Ok((value, out.stdout))
}

/// Lists a playlist without analysing each video (fast).
pub async fn playlist_info(app: &AppHandle, url: &str) -> Result<serde_json::Value, YtError> {
    let cookies = CookieFile::create(app)?;
    let mut cmd = base_command(app, cookies.as_ref())?;
    cmd.arg("--flat-playlist").arg("-J").arg("--").arg(url);
    let out = run(cmd).await?;
    drop(cookies);
    if !out.status.success() {
        return Err(classify(&String::from_utf8_lossy(&out.stderr)));
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|e| YtError::Other { message: format!("The download engine gave an unreadable answer ({e}). Try again.") })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    /// Analysing the link (playlist items and stale analyses).
    Preparing,
    Downloading,
    Merging,
    Converting,
}

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub stage: Stage,
    /// Bytes fetched so far across all streams of this download.
    pub downloaded: u64,
    pub total: Option<u64>,
    /// Bytes per second.
    pub speed: Option<f64>,
    /// Seconds left for the stream being fetched.
    pub eta: Option<f64>,
    /// 0.0–1.0 while converting.
    pub fraction: Option<f64>,
}

pub struct DownloadJob<'a> {
    /// File holding the JSON from `video_info`.
    pub info_json: &'a std::path::Path,
    /// What to fetch and how, e.g. ["-f", "401+258", "--merge-output-format", "mp4"].
    pub args: Vec<String>,
    /// Destination without extension.
    pub output_stem: &'a std::path::Path,
    pub total: Option<u64>,
}

const PROGRESS_TEMPLATE: &str = "download:PROG|%(progress.status)s|%(info.format_id)s|%(progress.downloaded_bytes)s|%(progress.speed)s|%(progress.eta)s";

/// Stops yt-dlp together with the processes it started. The official
/// yt-dlp.exe is a launcher that runs the real program as a child process,
/// so killing only the launcher would leave the download running.
async fn kill_tree(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .await;
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

/// Downloads the chosen streams and merges them without re-encoding.
/// Returns the path of the finished file.
pub async fn download(
    app: &AppHandle,
    job: DownloadJob<'_>,
    cancel: std::sync::Arc<tokio::sync::Notify>,
    mut on_progress: impl FnMut(Progress),
) -> Result<PathBuf, YtError> {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let cookies = CookieFile::create(app)?;
    let mut cmd = base_command(app, cookies.as_ref())?;
    // A literal "%" in the name would be read as a template field.
    let template = format!("{}.%(ext)s", job.output_stem.display().to_string().replace('%', "%%"));
    cmd.arg("--load-info-json")
        .arg(job.info_json)
        .args(&job.args)
        .arg("--ffmpeg-location")
        .arg(tools::ffmpeg_path(app)?)
        .arg("-o")
        .arg(template)
        .args(["--no-overwrites", "--no-mtime", "--concurrent-fragments", "4"])
        .args(["--newline", "--progress", "--progress-delta", "0.25"])
        .arg("--progress-template")
        .arg(PROGRESS_TEMPLATE)
        .arg("--progress-template")
        .arg("postprocess:POST|%(progress.status)s|%(progress.postprocessor)s")
        .arg("--print")
        .arg("after_move:DONE|%(filepath)s");

    let mut child = cmd.spawn().map_err(|e| format!("Could not start the download engine: {e}"))?;
    children::adopt(&child);
    // Depending on its mode yt-dlp writes progress to stdout or stderr, so
    // both are read line by line into one queue.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let tx2 = tx.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let _ = tx.send(line);
        }
    });
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let _ = tx2.send(line);
        }
    });

    let mut done_path = None;
    let mut other_output = String::new();
    let mut per_stream: Vec<(String, u64)> = Vec::new();
    loop {
        let line = tokio::select! {
            line = rx.recv() => match line {
                Some(line) => line,
                None => break,
            },
            _ = cancel.notified() => {
                kill_tree(&mut child).await;
                return Err(YtError::Cancelled);
            }
        };
        let mut parts = line.split('|');
        match parts.next() {
            Some("PROG") => {
                let _status = parts.next();
                let id = parts.next().unwrap_or_default().to_string();
                let bytes = parts.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0) as u64;
                let speed = parts.next().and_then(|s| s.parse::<f64>().ok());
                let eta = parts.next().and_then(|s| s.parse::<f64>().ok());
                match per_stream.iter_mut().find(|(i, _)| *i == id) {
                    Some(entry) => entry.1 = entry.1.max(bytes),
                    None => per_stream.push((id, bytes)),
                }
                on_progress(Progress {
                    stage: Stage::Downloading,
                    downloaded: per_stream.iter().map(|(_, b)| b).sum(),
                    total: job.total,
                    speed,
                    eta,
                    fraction: None,
                });
            }
            Some("POST") => on_progress(Progress {
                stage: Stage::Merging,
                downloaded: per_stream.iter().map(|(_, b)| b).sum(),
                total: job.total,
                speed: None,
                eta: None,
                fraction: None,
            }),
            Some("DONE") => done_path = Some(PathBuf::from(line["DONE|".len()..].to_string())),
            _ => {
                other_output.push_str(&line);
                other_output.push('\n');
            }
        }
    }
    let status = child.wait().await.map_err(|e| e.to_string())?;
    drop(cookies);
    if !status.success() {
        return Err(classify(&other_output));
    }
    let path = done_path
        .ok_or_else(|| YtError::Other { message: "The download ended without a file. Try again.".into() })?;
    if !path.exists() {
        // Keep what yt-dlp said, so the cause can be found afterwards.
        if let Ok(dir) = tools::data_dir(app) {
            let _ = std::fs::write(dir.join("last-problem.log"), &other_output);
        }
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(stderr: &str) -> String {
        match classify(stderr) {
            YtError::Other { message } => message,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn errors_are_put_in_plain_words() {
        assert_eq!(
            message("WARNING: x\nERROR: [youtube] abcdefghijk: Video unavailable"),
            "This video is not available on YouTube. It may have been removed or made private."
        );
        assert!(message("ERROR: Unable to download webpage: <urlopen error [Errno 11001] getaddrinfo failed>")
            .starts_with("Could not reach YouTube."));
        assert_eq!(message("ERROR: [youtube] abcdefghijk: Something new happened"), "Something new happened");
        assert_eq!(message("ERROR: Something else"), "Something else");
    }

    #[test]
    fn sign_in_requests_are_recognised() {
        let e = classify("ERROR: [youtube] abcdefghijk: Sign in to confirm you're not a bot.");
        assert!(matches!(e, YtError::SignInRequired));
    }
}
