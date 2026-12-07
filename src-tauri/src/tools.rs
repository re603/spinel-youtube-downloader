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

// ffmpeg: one pinned release build. Only `ffmpeg.exe` is fetched out of the
// release zip (with HTTP range requests), and the extracted file is checked
// against this hash, which was computed from the zip after verifying the
// zip against the SHA-256 published with the release.
const FFMPEG_VERSION: &str = "9.1";
const FFMPEG_ZIP_URL: &str =
    "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip";
const FFMPEG_ENTRY_SUFFIX: &str = "/bin/ffmpeg.exe";
const FFMPEG_SHA256: &str = "ed8f66cb877087a96f5bbb40a2944f0e764f2ad8870d5cb647360d912e62bc07";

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

pub fn ffmpeg_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(tools_dir(app)?.join("ffmpeg.exe"))
}

pub fn ffmpeg_version() -> &'static str {
    FFMPEG_VERSION
}

async fn range(client: &reqwest::Client, url: &str, spec: String) -> Result<reqwest::Response, String> {
    let resp = client
        .get(url)
        .header("Range", format!("bytes={spec}"))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Could not download ffmpeg: {}", e.without_url()))?;
    if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return Err("The ffmpeg download server did not accept a partial download.".into());
    }
    Ok(resp)
}

fn le16(b: &[u8], at: usize) -> usize {
    u16::from_le_bytes([b[at], b[at + 1]]) as usize
}
fn le32(b: &[u8], at: usize) -> u64 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as u64
}

/// Hashes everything written and passes it on to a file.
struct HashingFile {
    file: std::fs::File,
    hasher: Sha256,
}

impl std::io::Write for HashingFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.hasher.update(buf);
        self.file.write_all(buf)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

/// Fetches a single file out of a remote zip without downloading the rest.
async fn download_zip_entry(
    app: &AppHandle,
    client: &reqwest::Client,
    tool: &str,
    url: &str,
    suffix: &str,
    dest: &Path,
) -> Result<(PathBuf, String), String> {
    use std::io::Write;
    let bad = || format!("The {tool} archive has an unexpected layout.");

    // End of central directory record, in the last bytes of the zip.
    // The server refuses "last N bytes" ranges, so the total size is read
    // from a one-byte request first.
    let probe = range(client, url, "0-0".into()).await?;
    let zip_size: u64 = probe
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit('/').next())
        .and_then(|v| v.parse().ok())
        .ok_or_else(bad)?;
    let tail = range(client, url, format!("{}-{}", zip_size.saturating_sub(65_557), zip_size - 1))
        .await?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;
    let eocd = tail
        .windows(4)
        .rposition(|w| w == [0x50, 0x4b, 0x05, 0x06])
        .ok_or_else(bad)?;
    if tail.len() < eocd + 22 {
        return Err(bad());
    }
    let dir_size = le32(&tail, eocd + 12);
    let dir_offset = le32(&tail, eocd + 16);

    let dir = range(client, url, format!("{dir_offset}-{}", dir_offset + dir_size - 1))
        .await?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;
    let mut at = 0usize;
    let mut found = None;
    while at + 46 <= dir.len() && dir[at..at + 4] == [0x50, 0x4b, 0x01, 0x02] {
        let method = le16(&dir, at + 10);
        let compressed = le32(&dir, at + 20);
        let size = le32(&dir, at + 24);
        let (name_len, extra_len, comment_len) = (le16(&dir, at + 28), le16(&dir, at + 30), le16(&dir, at + 32));
        let header_offset = le32(&dir, at + 42);
        let name = dir.get(at + 46..at + 46 + name_len).ok_or_else(bad)?;
        if name.ends_with(suffix.as_bytes()) {
            found = Some((method, compressed, size, header_offset));
            break;
        }
        at += 46 + name_len + extra_len + comment_len;
    }
    let (method, compressed, size, header_offset) = found.ok_or_else(bad)?;
    if method != 8 && method != 0 {
        return Err(bad());
    }

    let local = range(client, url, format!("{header_offset}-{}", header_offset + 29))
        .await?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;
    if local.len() < 30 || local[..4] != [0x50, 0x4b, 0x03, 0x04] {
        return Err(bad());
    }
    let data_start = header_offset + 30 + (le16(&local, 26) + le16(&local, 28)) as u64;

    let part = dest.with_extension("part");
    let sink = HashingFile {
        file: std::fs::File::create(&part).map_err(|e| e.to_string())?,
        hasher: Sha256::new(),
    };
    let mut resp = range(client, url, format!("{data_start}-{}", data_start + compressed - 1)).await?;
    let mut received = 0u64;
    let mut last_emit = 0u64;
    let total = Some(compressed);
    let stored = method == 0;
    let mut inflater = flate2::write::DeflateDecoder::new(sink);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Download of {tool} was interrupted: {}", e.without_url()))?
    {
        if stored {
            inflater.get_mut().write_all(&chunk).map_err(|e| e.to_string())?;
        } else {
            inflater.write_all(&chunk).map_err(|e| e.to_string())?;
        }
        received += chunk.len() as u64;
        if received - last_emit >= 512 * 1024 {
            last_emit = received;
            let _ = app.emit("setup-progress", SetupProgress { tool, received, total });
        }
    }
    let mut sink = inflater.finish().map_err(|e| e.to_string())?;
    sink.flush().map_err(|e| e.to_string())?;
    let written = sink.file.metadata().map(|m| m.len()).unwrap_or(0);
    if written != size {
        let _ = std::fs::remove_file(&part);
        return Err(format!("The {tool} download was incomplete."));
    }
    let _ = app.emit("setup-progress", SetupProgress { tool, received, total });
    Ok((part, hex(&sink.hasher.finalize())))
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
        .map_err(|e| format!("Could not download {tool}: {}", e.without_url()))?;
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
        .map_err(|e| format!("Download of {tool} was interrupted: {}", e.without_url()))?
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
    let ffmpeg = ffmpeg_path(app)?;
    if ytdlp.exists() && qjs.exists() && ffmpeg.exists() {
        return Ok(false);
    }
    let client = client()?;

    // Announce each tool before its first byte arrives, so the interface can
    // show "Setting up…" straight away.
    let starting = |tool: &str| {
        let _ = app.emit("setup-progress", SetupProgress { tool, received: 0, total: None });
    };

    if !ffmpeg.exists() {
        starting("ffmpeg");
        let (part, got) =
            download_zip_entry(app, &client, "ffmpeg", FFMPEG_ZIP_URL, FFMPEG_ENTRY_SUFFIX, &ffmpeg).await?;
        install(&part, &ffmpeg, &got, FFMPEG_SHA256, "ffmpeg").await?;
    }

    if !qjs.exists() {
        starting("JavaScript runtime");
        let (part, got) = download(app, &client, "JavaScript runtime", QJS_URL, &qjs).await?;
        install(&part, &qjs, &got, QJS_SHA256, "The JavaScript runtime").await?;
    }

    if !ytdlp.exists() {
        starting("yt-dlp");
        let sums = client
            .get(YTDLP_SUMS_URL)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| format!("Could not download the yt-dlp checksums: {}", e.without_url()))?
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
