mod auth;
mod select;
mod tools;
mod ytdlp;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{Notify, Semaphore};

use select::{Choice, Format, Options};
use ytdlp::YtError;

/// What is remembered about an analysed video until it is downloaded.
struct Analysed {
    title: String,
    formats: Vec<Format>,
    /// yt-dlp's JSON, saved so the download does not analyse again.
    info_json: PathBuf,
}

/// How many downloads run at the same time; the rest wait in the queue.
const PARALLEL_DOWNLOADS: usize = 3;

struct Engine {
    videos: Mutex<HashMap<String, Analysed>>,
    /// Cancel signals of queued and running downloads, by job id.
    jobs: Mutex<HashMap<String, Arc<Notify>>>,
    slots: Arc<Semaphore>,
}

impl Default for Engine {
    fn default() -> Self {
        Self {
            videos: Mutex::default(),
            jobs: Mutex::default(),
            slots: Arc::new(Semaphore::new(PARALLEL_DOWNLOADS)),
        }
    }
}

#[derive(Serialize)]
struct QuickInfo {
    title: String,
    channel: String,
}

/// Title and channel from YouTube's oEmbed service: answers in a fraction of
/// a second, so the preview can appear while the full analysis is running.
#[tauri::command]
async fn quick_info(url: String) -> Result<QuickInfo, String> {
    let client = reqwest::Client::builder()
        .user_agent("ytdl-desktop")
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .map_err(|e| e.to_string())?;
    let body = client
        .get("https://www.youtube.com/oembed")
        .query(&[("url", url.as_str()), ("format", "json")])
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.without_url().to_string())?
        .text()
        .await
        .map_err(|e| e.without_url().to_string())?;
    let json: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    Ok(QuickInfo {
        title: json["title"].as_str().unwrap_or_default().to_string(),
        channel: json["author_name"].as_str().unwrap_or_default().to_string(),
    })
}

#[tauri::command]
async fn ensure_tools(app: AppHandle) -> Result<bool, String> {
    tools::ensure(&app).await
}

#[tauri::command]
fn signed_in(app: AppHandle) -> bool {
    auth::is_signed_in(&app)
}

#[tauri::command]
async fn sign_in(app: AppHandle) -> Result<(), String> {
    auth::open_sign_in(&app)
}

#[tauri::command]
async fn sign_out(app: AppHandle) -> Result<(), String> {
    auth::sign_out(&app)
}

#[derive(Serialize)]
struct Analysis {
    id: String,
    title: String,
    channel: String,
    duration: Option<f64>,
    elapsed_ms: u128,
    /// One entry per available resolution, highest first.
    choices: Vec<Choice>,
}

fn tmp_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = tools::data_dir(app)?.join("tmp");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

#[tauri::command]
async fn analyze(
    app: AppHandle,
    engine: State<'_, Engine>,
    url: String,
    editor: bool,
    hdr: bool,
) -> Result<Analysis, YtError> {
    let started = std::time::Instant::now();
    let (info, raw) = ytdlp::video_info(&app, &url).await?;
    let id = info["id"].as_str().unwrap_or_default().to_string();
    let title = info["title"].as_str().unwrap_or_default().to_string();
    let formats: Vec<Format> = serde_json::from_value(info["formats"].clone())
        .map_err(|e| format!("Unexpected format list from yt-dlp: {e}"))?;

    let opts = Options { hdr, editor };
    let choices = select::resolutions(&formats, opts)
        .into_iter()
        .filter_map(|r| select::choose(&formats, Some(r), opts))
        .collect();

    let info_json = tmp_dir(&app)?.join(format!("info-{id}.json"));
    std::fs::write(&info_json, raw).map_err(|e| e.to_string())?;
    engine.videos.lock().unwrap().insert(
        id.clone(),
        Analysed { title: title.clone(), formats, info_json },
    );
    Ok(Analysis {
        id,
        title,
        channel: info["channel"].as_str().or(info["uploader"].as_str()).unwrap_or_default().to_string(),
        duration: info["duration"].as_f64(),
        elapsed_ms: started.elapsed().as_millis(),
        choices,
    })
}

/// Removes characters Windows does not allow in file names.
fn safe_name(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed: String = collapsed.trim_matches(|c| c == '.' || c == ' ').chars().take(150).collect();
    if trimmed.is_empty() { "video".into() } else { trimmed }
}

/// `<title> [<resolution>]`, with " (2)", " (3)"… added so that an existing
/// file is never overwritten.
fn free_stem(dir: &Path, title: &str, label: &str, ext: &str) -> PathBuf {
    let base = format!("{} [{label}]", safe_name(title));
    let mut stem = dir.join(&base);
    let mut n = 2;
    while stem.with_file_name(format!("{}.{ext}", stem.file_name().unwrap().to_string_lossy())).exists() {
        stem = dir.join(format!("{base} ({n})"));
        n += 1;
    }
    stem
}

#[derive(Clone, Serialize)]
struct DownloadEvent<'a> {
    job: &'a str,
    #[serde(flatten)]
    progress: ytdlp::Progress,
}

#[derive(Serialize)]
struct Downloaded {
    path: String,
    choice: Choice,
}

/// Removes the partial files a cancelled or failed download leaves behind.
fn remove_leftovers(stem: &Path) {
    let (Some(dir), Some(name)) = (stem.parent(), stem.file_name()) else {
        return;
    };
    let prefix = format!("{}.", name.to_string_lossy());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = file.strip_prefix(&prefix) else {
            continue;
        };
        // "f399.mp4", "f399.mp4.part", "f251.webm.part-Frag3", "mp4.part", "temp.mp4" …
        let stream_file = rest.starts_with('f') && rest[1..].chars().next().is_some_and(|c| c.is_ascii_digit());
        if stream_file || rest.contains(".part") || rest.starts_with("temp.") || rest.ends_with(".ytdl") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[tauri::command]
async fn download(
    app: AppHandle,
    engine: State<'_, Engine>,
    job: String,
    id: String,
    resolution: Option<u32>,
    editor: bool,
    hdr: bool,
) -> Result<Downloaded, YtError> {
    let (title, choice, info_json) = {
        let videos = engine.videos.lock().unwrap();
        let video = videos.get(&id).ok_or_else(|| "Analyse the link first.".to_string())?;
        let choice = select::choose(&video.formats, resolution, Options { hdr, editor })
            .ok_or_else(|| "This video has no downloadable video stream.".to_string())?;
        (video.title.clone(), choice, video.info_json.clone())
    };
    let cancel = Arc::new(Notify::new());
    engine.jobs.lock().unwrap().insert(job.clone(), cancel.clone());
    let slots = engine.slots.clone();

    let result = async {
        // Wait for a free slot; the job shows as "queued" until then.
        let _slot = tokio::select! {
            slot = slots.acquire() => slot.map_err(|e| e.to_string())?,
            _ = cancel.notified() => return Err(YtError::Cancelled),
        };
        let dir = app.path().download_dir().map_err(|e| e.to_string())?;
        let stem = free_stem(&dir, &title, &format!("{}p", choice.resolution), choice.container);
        let formats = match &choice.audio_id {
            Some(audio) => format!("{}+{audio}", choice.video_id),
            None => choice.video_id.clone(),
        };
        let spec = ytdlp::DownloadJob {
            info_json: &info_json,
            formats,
            container: choice.container,
            output_stem: &stem,
            total: choice.size,
        };
        let emit = |progress| {
            let _ = app.emit("download-progress", DownloadEvent { job: &job, progress });
        };
        emit(ytdlp::Progress {
            stage: ytdlp::Stage::Downloading,
            downloaded: 0,
            total: choice.size,
            speed: None,
            eta: None,
        });
        let done = ytdlp::download(&app, spec, cancel.clone(), emit).await;
        if done.is_err() {
            remove_leftovers(&stem);
        }
        done
    }
    .await;

    engine.jobs.lock().unwrap().remove(&job);
    Ok(Downloaded { path: result?.display().to_string(), choice })
}

/// Opens the folder that holds a finished file, with the file selected.
#[tauri::command]
fn show_file(path: String) -> Result<(), String> {
    tauri_plugin_opener::reveal_item_in_dir(path).map_err(|e| e.to_string())
}

/// Opens a finished file in the default player.
#[tauri::command]
fn open_file(app: AppHandle, path: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    app.opener().open_path(path, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn cancel_download(engine: State<'_, Engine>, job: String) {
    if let Some(cancel) = engine.jobs.lock().unwrap().get(&job) {
        cancel.notify_one();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(Engine::default())
        .invoke_handler(tauri::generate_handler![
            ensure_tools,
            signed_in,
            sign_in,
            sign_out,
            quick_info,
            analyze,
            download,
            cancel_download,
            show_file,
            open_file
        ])
        .run(tauri::generate_context!())
        .expect("error while running the application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_made_safe() {
        assert_eq!(safe_name("A/B: \"C\"? <D>|*"), "A B C D");
        assert_eq!(safe_name("  trailing dots... "), "trailing dots");
        assert_eq!(safe_name("???"), "video");
    }
}
