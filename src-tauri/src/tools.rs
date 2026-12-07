//! Fetches the external tools (yt-dlp, JavaScript runtime) on first launch.
//! Tools come only from their official release pages, over HTTPS, and are
//! checked against a SHA-256 before they are put in place.

use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::AsyncWriteExt;

const YTDLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const YTDLP_SUMS_URL: &str =
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS";

// QuickJS-NG publishes no checksum file, so the version and its hash are pinned.
const QJS_URL: &str =
    "https://github.com/quickjs-ng/quickjs/releases/download/v0.18.0/qjs-windows-x86_64.exe";
const QJS_SHA256: &str = "ff03398d74ea6e6bd3a8e58058f7003225abcac229d7d57775b7aaae812a49c7";

#[derive(Clone, Serialize)]
struct SetupProgress<'a> {
    tool: &'a str,
    received: u64,
    total: Option<u64>,
}

pub fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_local_data_dir().map_err(|e| e.to_string())
}

pub fn tools_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("tools"))
}

pub fn ytdlp_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(tools_dir(app)?.join("yt-dlp.exe"))
}

pub fn qjs_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(tools_dir(app)?.join("qjs.exe"))
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent("ytdl-desktop")
        .build()
        .map_err(|e| e.to_string())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Downloads `url` to `dest`, reporting progress, and returns the SHA-256 of
/// what was written. The file is written under a temporary name first.
async fn download(
    app: &AppHandle,
    client: &reqwest::Client,
    tool: &str,
    url: &str,
    dest: &Path,
) -> Result<(PathBuf, String), String> {
    let mut resp = client
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Could not download {tool}: {e}"))?;
    let total = resp.content_length();
    let part = dest.with_extension("part");
    let mut file = tokio::fs::File::create(&part)
        .await
        .map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut received = 0u64;
    let mut last_emit = 0u64;
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Download of {tool} was interrupted: {e}"))?
    {
        hasher.update(&chunk);
        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        received += chunk.len() as u64;
        if received - last_emit >= 256 * 1024 {
            last_emit = received;
            let _ = app.emit("setup-progress", SetupProgress { tool, received, total });
        }
    }
    file.flush().await.map_err(|e| e.to_string())?;
    drop(file);
    let _ = app.emit("setup-progress", SetupProgress { tool, received, total });
    Ok((part, hex(&hasher.finalize())))
}

async fn install(part: &Path, dest: &Path, got: &str, want: &str, tool: &str) -> Result<(), String> {
    if !got.eq_ignore_ascii_case(want) {
        let _ = tokio::fs::remove_file(part).await;
        return Err(format!("{tool} failed its checksum and was not installed."));
    }
    tokio::fs::rename(part, dest).await.map_err(|e| e.to_string())
}

/// Makes sure every tool is present. Returns `true` when something was fetched.
pub async fn ensure(app: &AppHandle) -> Result<bool, String> {
    let dir = tools_dir(app)?;
    tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
    let ytdlp = ytdlp_path(app)?;
    let qjs = qjs_path(app)?;
    if ytdlp.exists() && qjs.exists() {
        return Ok(false);
    }
    let client = client()?;

    if !qjs.exists() {
        let (part, got) = download(app, &client, "JavaScript runtime", QJS_URL, &qjs).await?;
        install(&part, &qjs, &got, QJS_SHA256, "The JavaScript runtime").await?;
    }

    if !ytdlp.exists() {
        let sums = client
            .get(YTDLP_SUMS_URL)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| format!("Could not download the yt-dlp checksums: {e}"))?
            .text()
            .await
            .map_err(|e| e.to_string())?;
        let want = sums
            .lines()
            .find_map(|l| {
                let (hash, name) = l.split_once(char::is_whitespace)?;
                (name.trim().trim_start_matches('*') == "yt-dlp.exe").then(|| hash.to_string())
            })
            .ok_or("The yt-dlp checksum list has no entry for yt-dlp.exe.")?;
        let (part, got) = download(app, &client, "yt-dlp", YTDLP_URL, &ytdlp).await?;
        install(&part, &ytdlp, &got, &want, "yt-dlp").await?;
    }
    Ok(true)
}
