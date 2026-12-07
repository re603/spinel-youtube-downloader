mod auth;
mod select;
mod tools;
mod ytdlp;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use select::{Choice, Format, Options};
use ytdlp::YtError;

/// What is remembered about an analysed video until it is downloaded.
struct Analysed {
    title: String,
    formats: Vec<Format>,
    /// yt-dlp's JSON, saved so the download does not analyse again.
    info_json: PathBuf,
}

#[derive(Default)]
struct Engine {
    videos: Mutex<HashMap<String, Analysed>>,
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
    id: &'a str,
    #[serde(flatten)]
    progress: ytdlp::Progress,
}

#[derive(Serialize)]
struct Downloaded {
    path: String,
    choice: Choice,
}

#[tauri::command]
async fn download(
    app: AppHandle,
    engine: State<'_, Engine>,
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
    let dir = app.path().download_dir().map_err(|e| e.to_string())?;
    let stem = free_stem(&dir, &title, &format!("{}p", choice.resolution), choice.container);
    let formats = match &choice.audio_id {
        Some(audio) => format!("{}+{audio}", choice.video_id),
        None => choice.video_id.clone(),
    };
    let job = ytdlp::DownloadJob {
        info_json: &info_json,
        formats,
        container: choice.container,
        output_stem: &stem,
        total: choice.size,
    };
    let path = ytdlp::download(&app, job, |progress| {
        let _ = app.emit("download-progress", DownloadEvent { id: &id, progress });
    })
    .await?;
    Ok(Downloaded { path: path.display().to_string(), choice })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(Engine::default())
        .invoke_handler(tauri::generate_handler![
            ensure_tools,
            signed_in,
            sign_in,
            sign_out,
            analyze,
            download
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
