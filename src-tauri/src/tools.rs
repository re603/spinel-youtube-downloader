//! Fetches the external tools (yt-dlp, JavaScript runtime, ffmpeg) on first
//! launch and keeps yt-dlp up to date.
//! Tools come only from their official release pages, over HTTPS, and are
//! checked against a SHA-256 before they are put in place.

use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::AsyncWriteExt;

const YTDLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const YTDLP_SUMS_URL: &str =
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS";

// JavaScript runtime for yt-dlp: Deno, one pinned release. The release zip
// was checked against the SHA-256 published with it; the hash below is of
// the deno.exe inside. (QuickJS is 50 times smaller but takes 12-18 s to
// analyse a link where Deno takes about 5 s.)
const DENO_ZIP_URL: &str =
    "https://github.com/denoland/deno/releases/download/v2.9.8/deno-x86_64-pc-windows-msvc.zip";
const DENO_SHA256: &str = "924397800533d3eb0ed0c889b20ad70e18b970d93acd8135bc043f425e528266";

// ffmpeg: one pinned release build. Only `ffmpeg.exe` is fetched out of the
// release zip (with HTTP range requests), and the extracted file is checked
// against this hash, which was computed from the zip after verifying the
// zip against the SHA-256 published with the release.
const FFMPEG_VERSION: &str = "9.1";
const DENO_VERSION: &str = "2.9.8";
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

pub fn deno_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(tools_dir(app)?.join("deno.exe"))
}

pub fn ffmpeg_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(tools_dir(app)?.join("ffmpeg.exe"))
}

#[derive(Serialize)]
pub struct Versions {
    ytdlp: String,
    ffmpeg: &'static str,
    runtime: &'static str,
}

/// Versions of the tools, for the settings panel.
pub async fn versions(app: &AppHandle) -> Result<Versions, String> {
    let out = tokio::process::Command::new(ytdlp_path(app)?)
        .args(["--ignore-config", "--no-update", "--version"])
        .stdin(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .await
        .map_err(|e| e.to_string())?;
    Ok(Versions {
        ytdlp: String::from_utf8_lossy(&out.stdout).trim().to_string(),
        ffmpeg: FFMPEG_VERSION,
        runtime: DENO_VERSION,
    })
}

/// Stores a file compressed on disk with Windows' own transparent
/// compression for programs (the same one Windows uses for its own files).
/// ffmpeg and Deno shrink to about 40 % and start just as fast. Best effort.
async fn compact(path: &Path) {
    let _ = tokio::process::Command::new("compact.exe")
        .args(["/c", "/exe:lzx"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .await;
}

async fn range(client: &reqwest::Client, url: &str, spec: String) -> Result<reqwest::Response, String> {
    let resp = client
        .get(url)
        .header("Range", format!("bytes={spec}"))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Could not download a tool: {}", e.without_url()))?;
    if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return Err("The download server did not accept a partial download.".into());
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
    announce: bool,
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

    let part = part_path(dest);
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
        if announce && received - last_emit >= 512 * 1024 {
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
    if announce {
        let _ = app.emit("setup-progress", SetupProgress { tool, received, total });
    }
    Ok((part, hex(&sink.hasher.finalize())))
}

/// A temporary name that no other download uses, not even one started by a
/// second copy of the app: two writers on one file leave it damaged.
fn part_path(dest: &Path) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    dest.with_extension(format!("part-{}-{n}", std::process::id()))
}

/// SHA-256 of a file as it is on disk.
async fn file_hash(path: &Path) -> Option<String> {
    use std::io::Read;
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut file = std::fs::File::open(path).ok()?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 1 << 20];
        loop {
            let n = file.read(&mut buffer).ok()?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }
        Some(hex(&hasher.finalize()))
    })
    .await
    .ok()?
}

/// Deletes a pinned tool whose content on disk is not what it should be, so
/// that it is fetched again.
async fn discard_if_damaged(path: &Path, want: &str) {
    if path.exists() && !file_hash(path).await.is_some_and(|h| h.eq_ignore_ascii_case(want)) {
        let _ = tokio::fs::remove_file(path).await;
    }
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
    announce: bool,
) -> Result<(PathBuf, String), String> {
    let mut resp = client
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Could not download {tool}: {}", e.without_url()))?;
    let total = resp.content_length();
    let part = part_path(dest);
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
        if announce && received - last_emit >= 256 * 1024 {
            last_emit = received;
            let _ = app.emit("setup-progress", SetupProgress { tool, received, total });
        }
    }
    file.flush().await.map_err(|e| e.to_string())?;
    drop(file);
    if announce {
        let _ = app.emit("setup-progress", SetupProgress { tool, received, total });
    }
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
    ensure_with(app, true).await
}

/// Checks ffmpeg and the JavaScript runtime against their known content and
/// fetches again what is damaged, without the "Setting up…" card. Returns
/// `true` when something was replaced.
pub async fn repair(app: &AppHandle) -> Result<bool, String> {
    let _ = tokio::fs::remove_file(tools_dir(app)?.join(VERIFIED_MARKER)).await;
    ensure_with(app, false).await
}

/// Written once the pinned tools on disk have been checked byte for byte.
const VERIFIED_MARKER: &str = "verified-1";

async fn ensure_with(app: &AppHandle, announce: bool) -> Result<bool, String> {
    // One at a time, also when the interface asks twice.
    static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one_at_a_time = RUNNING.lock().await;
    let dir = tools_dir(app)?;
    tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
    let ytdlp = ytdlp_path(app)?;
    let deno = deno_path(app)?;
    // Left over from versions that used QuickJS, and from a yt-dlp update.
    let _ = tokio::fs::remove_file(dir.join("qjs.exe")).await;
    let _ = tokio::fs::remove_file(dir.join("yt-dlp.old.exe")).await;
    let ffmpeg = ffmpeg_path(app)?;
    // Unfinished downloads of earlier runs.
    if let Ok(mut entries) = tokio::fs::read_dir(&dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            if entry.file_name().to_string_lossy().contains(".part") {
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
        }
    }
    let marker = dir.join(VERIFIED_MARKER);
    if !marker.exists() {
        discard_if_damaged(&ffmpeg, FFMPEG_SHA256).await;
        discard_if_damaged(&deno, DENO_SHA256).await;
    }
    if ytdlp.exists() && deno.exists() && ffmpeg.exists() {
        let _ = tokio::fs::write(&marker, "").await;
        return Ok(false);
    }
    let client = client()?;

    // Announce each tool before its first byte arrives, so the interface can
    // show "Setting up…" straight away.
    let starting = |tool: &str| {
        if announce {
            let _ = app.emit("setup-progress", SetupProgress { tool, received: 0, total: None });
        }
    };

    if !ffmpeg.exists() {
        starting("ffmpeg");
        let (part, got) =
            download_zip_entry(app, &client, "ffmpeg", FFMPEG_ZIP_URL, FFMPEG_ENTRY_SUFFIX, &ffmpeg, announce).await?;
        install(&part, &ffmpeg, &got, FFMPEG_SHA256, "ffmpeg").await?;
        compact(&ffmpeg).await;
        discard_if_damaged(&ffmpeg, FFMPEG_SHA256).await;
        if !ffmpeg.exists() {
            return Err("The video tools did not arrive intact. Try again.".into());
        }
    }

    if !deno.exists() {
        starting("JavaScript runtime");
        let (part, got) =
            download_zip_entry(app, &client, "JavaScript runtime", DENO_ZIP_URL, "deno.exe", &deno, announce).await?;
        install(&part, &deno, &got, DENO_SHA256, "The JavaScript runtime").await?;
        compact(&deno).await;
        discard_if_damaged(&deno, DENO_SHA256).await;
        if !deno.exists() {
            return Err("The script runtime did not arrive intact. Try again.".into());
        }
    }

    if !ytdlp.exists() {
        starting("yt-dlp");
        let want = latest_ytdlp_hash(&client).await?;
        let (part, got) = download(app, &client, "yt-dlp", YTDLP_URL, &ytdlp, announce).await?;
        install(&part, &ytdlp, &got, &want, "yt-dlp").await?;
    }
    let _ = tokio::fs::write(&marker, "").await;
    Ok(true)
}

/// SHA-256 of the newest yt-dlp.exe, from the checksum list of the latest release.
async fn latest_ytdlp_hash(client: &reqwest::Client) -> Result<String, String> {
    let sums = client
        .get(YTDLP_SUMS_URL)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Could not download the yt-dlp checksums: {}", e.without_url()))?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    sums.lines()
        .find_map(|l| {
            let (hash, name) = l.split_once(char::is_whitespace)?;
            (name.trim().trim_start_matches('*') == "yt-dlp.exe").then(|| hash.to_string())
        })
        .ok_or_else(|| "The yt-dlp checksum list has no entry for yt-dlp.exe.".to_string())
}

/// Replaces yt-dlp with the newest release when it differs from the one
/// installed. Returns `true` when a new version was put in place. Unless
/// `force` is set, the check is skipped if one ran in the last ten minutes.
pub async fn update_ytdlp(app: &AppHandle, force: bool) -> Result<bool, String> {
    use std::time::{Duration, Instant};
    static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    let _one_at_a_time = RUNNING.lock().await;
    if !force && LAST.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(600)) {
        return Ok(false);
    }
    let ytdlp = ytdlp_path(app)?;
    if !ytdlp.exists() {
        return Ok(false);
    }
    let client = client()?;
    let want = latest_ytdlp_hash(&client).await?;
    let current = ytdlp.clone();
    let have = tokio::task::spawn_blocking(move || std::fs::read(current).map(|b| hex(&Sha256::digest(&b))))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    *LAST.lock().unwrap() = Some(Instant::now());
    if have.eq_ignore_ascii_case(&want) {
        return Ok(false);
    }
    let (part, got) = download(app, &client, "yt-dlp", YTDLP_URL, &ytdlp, false).await?;
    if !got.eq_ignore_ascii_case(&want) {
        let _ = tokio::fs::remove_file(&part).await;
        return Err("The yt-dlp update failed its checksum and was not installed.".into());
    }
    // A running program cannot be overwritten on Windows, but it can be
    // renamed: downloads in progress keep using the old file.
    let old = ytdlp.with_file_name("yt-dlp.old.exe");
    let _ = tokio::fs::remove_file(&old).await;
    tokio::fs::rename(&ytdlp, &old).await.map_err(|e| e.to_string())?;
    if let Err(e) = tokio::fs::rename(&part, &ytdlp).await {
        let _ = tokio::fs::rename(&old, &ytdlp).await;
        return Err(e.to_string());
    }
    let _ = tokio::fs::remove_file(&old).await;
    Ok(true)
}
