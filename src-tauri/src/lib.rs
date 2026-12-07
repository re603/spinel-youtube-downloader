mod auth;
mod children;
mod convert;
mod select;
mod settings;
mod tools;
mod ytdlp;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{Notify, Semaphore};

use convert::Target;
use select::{AudioCodec, Choice, Format, Options, VideoCodec};
use settings::{AudioFormat, Settings};
use ytdlp::{Progress, Stage, YtError};

/// How many downloads run at the same time; the rest wait in the queue.
const PARALLEL_DOWNLOADS: usize = 3;
/// YouTube's stream addresses stop working after about six hours.
const ANALYSIS_LIFETIME: Duration = Duration::from_secs(4 * 3600);

/// What is remembered about an analysed video until it is downloaded.
#[derive(Clone)]
struct Analysed {
    title: String,
    duration: Option<f64>,
    formats: Arc<Vec<Format>>,
    /// yt-dlp's JSON, saved so the download does not analyse again.
    info_json: PathBuf,
    at: Instant,
}

struct Engine {
    videos: Mutex<HashMap<String, Analysed>>,
    /// Cancel signals of queued and running downloads, by job id.
    jobs: Mutex<HashMap<String, Arc<Notify>>>,
    slots: Arc<Semaphore>,
    settings: Mutex<Settings>,
    /// Files being written right now (paths without extension).
    active: Mutex<Vec<PathBuf>>,
}

/// The list of files being written is also kept on disk, so that partial
/// files can be removed at the next start if the app is closed or stops
/// in the middle of a download.
fn active_list(app: &AppHandle) -> Option<PathBuf> {
    Some(tools::data_dir(app).ok()?.join("active.txt"))
}

fn set_active(app: &AppHandle, stem: &Path, on: bool) {
    let engine = app.state::<Engine>();
    let mut active = engine.active.lock().unwrap();
    active.retain(|p| p != stem);
    if on {
        active.push(stem.to_path_buf());
    }
    if let Some(list) = active_list(app) {
        let text: String = active.iter().map(|p| format!("{}
", p.display())).collect();
        let _ = std::fs::write(list, text);
    }
}

fn clean_interrupted(app: &AppHandle) {
    let Some(list) = active_list(app) else {
        return;
    };
    if let Ok(text) = std::fs::read_to_string(&list) {
        text.lines().filter(|l| !l.is_empty()).for_each(|l| remove_leftovers(Path::new(l)));
    }
    let _ = std::fs::remove_file(list);
}

// ---------------------------------------------------------------- set-up

#[tauri::command]
async fn ensure_tools(app: AppHandle) -> Result<bool, String> {
    tools::ensure(&app).await
}

/// Looks for a newer yt-dlp and installs it. `true` when one was installed.
#[tauri::command]
async fn update_engine(app: AppHandle, force: bool) -> Result<bool, String> {
    tools::update_ytdlp(&app, force).await
}

#[tauri::command]
async fn tool_versions(app: AppHandle) -> Result<tools::Versions, String> {
    tools::versions(&app).await
}

// ---------------------------------------------------------------- account

#[tauri::command]
fn signed_in(app: AppHandle) -> bool {
    auth::is_signed_in(&app)
}

/// Name, address and picture of the signed-in account, if any.
#[tauri::command]
async fn account(app: AppHandle) -> Option<auth::Account> {
    auth::account(&app).await
}

#[tauri::command]
async fn sign_in(app: AppHandle) -> Result<(), String> {
    auth::open_sign_in(&app)
}

#[tauri::command]
async fn sign_out(app: AppHandle) -> Result<(), String> {
    auth::sign_out(&app)
}

// ---------------------------------------------------------------- settings

#[tauri::command]
fn get_settings(engine: State<'_, Engine>) -> Settings {
    engine.settings.lock().unwrap().clone()
}

#[tauri::command]
fn set_settings(app: AppHandle, engine: State<'_, Engine>, settings: Settings) -> Result<(), String> {
    settings::save(&app, &settings)?;
    *engine.settings.lock().unwrap() = settings;
    Ok(())
}

fn download_dir(app: &AppHandle, settings: &Settings) -> Result<PathBuf, String> {
    match &settings.download_dir {
        Some(dir) if Path::new(dir).is_dir() => Ok(PathBuf::from(dir)),
        _ => app.path().download_dir().map_err(|e| e.to_string()),
    }
}

/// The folder downloads go to, for display in settings.
#[tauri::command]
fn current_download_dir(app: AppHandle, engine: State<'_, Engine>) -> Result<String, String> {
    let settings = engine.settings.lock().unwrap().clone();
    Ok(download_dir(&app, &settings)?.display().to_string())
}

#[tauri::command]
async fn pick_folder(app: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    app.dialog()
        .file()
        .blocking_pick_folder()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.display().to_string())
}

// ---------------------------------------------------------------- analysis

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
        .timeout(Duration::from_secs(8))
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

fn tmp_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = tools::data_dir(app)?.join("tmp");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Runs yt-dlp on a link and remembers the result for the download.
async fn analyse_video(app: &AppHandle, url: &str) -> Result<(String, String, Analysed), YtError> {
    let (info, raw) = ytdlp::video_info(app, url).await?;
    let id = info["id"].as_str().unwrap_or_default().to_string();
    let formats: Vec<Format> = serde_json::from_value(info["formats"].clone())
        .map_err(|e| format!("Unexpected format list from yt-dlp: {e}"))?;
    let info_json = tmp_dir(app)?.join(format!("info-{id}.json"));
    std::fs::write(&info_json, raw).map_err(|e| e.to_string())?;
    let channel = info["channel"].as_str().or(info["uploader"].as_str()).unwrap_or_default().to_string();
    let video = Analysed {
        title: info["title"].as_str().unwrap_or_default().to_string(),
        duration: info["duration"].as_f64(),
        formats: Arc::new(formats),
        info_json,
        at: Instant::now(),
    };
    app.state::<Engine>().videos.lock().unwrap().insert(id.clone(), video.clone());
    Ok((id, channel, video))
}

/// One line of the quality list, as the interface shows it.
#[derive(Serialize)]
struct Offer {
    resolution: u32,
    /// "AV1 · 60 fps · MP4"
    detail: String,
    size: Option<u64>,
    /// The file is converted after download (takes time, size not known).
    converts: bool,
}

#[derive(Serialize)]
struct AudioOffer {
    detail: String,
    size: Option<u64>,
}

#[derive(Serialize)]
struct Analysis {
    id: String,
    title: String,
    channel: String,
    duration: Option<f64>,
    elapsed_ms: u128,
    /// Quality lists, highest first: normal and Editor-friendly.
    video: Vec<Offer>,
    video_editor: Vec<Offer>,
    audio: Option<AudioOffer>,
    audio_editor: Option<AudioOffer>,
}

fn offers(formats: &[Format], settings: &Settings, editor: bool) -> Vec<Offer> {
    let opts = Options { hdr: settings.hdr, editor };
    select::resolutions(formats, opts)
        .into_iter()
        .filter_map(|r| {
            let plan = plan_video(formats, Some(r), settings, editor)?;
            Some(Offer { resolution: r, detail: plan.detail, size: plan.total, converts: plan.convert.is_some() })
        })
        .collect()
}

#[tauri::command]
async fn analyze(app: AppHandle, engine: State<'_, Engine>, url: String) -> Result<Analysis, YtError> {
    let started = Instant::now();
    let (id, channel, video) = analyse_video(&app, &url).await?;
    let settings = engine.settings.lock().unwrap().clone();
    let audio = |editor| {
        plan_audio(&video.formats, &settings, editor).map(|p| AudioOffer { detail: p.detail, size: p.total })
    };
    Ok(Analysis {
        id,
        title: video.title.clone(),
        channel,
        duration: video.duration,
        elapsed_ms: started.elapsed().as_millis(),
        video: offers(&video.formats, &settings, false),
        video_editor: offers(&video.formats, &settings, true),
        audio: audio(false),
        audio_editor: audio(true),
    })
}

#[derive(Serialize)]
struct PlaylistEntry {
    id: String,
    title: String,
    duration: Option<f64>,
}

#[derive(Serialize)]
struct Playlist {
    title: String,
    entries: Vec<PlaylistEntry>,
}

/// Lists a playlist quickly; each video is analysed only when its download starts.
#[tauri::command]
async fn playlist(app: AppHandle, url: String) -> Result<Playlist, YtError> {
    let info = ytdlp::playlist_info(&app, &url).await?;
    let entries = info["entries"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|e| {
                    let id = e["id"].as_str()?.to_string();
                    let title = e["title"].as_str().unwrap_or_default().to_string();
                    // Deleted and private videos are listed without a usable title.
                    if id.len() != 11 || title == "[Deleted video]" || title == "[Private video]" {
                        return None;
                    }
                    Some(PlaylistEntry { id, title, duration: e["duration"].as_f64() })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Playlist {
        title: info["title"].as_str().unwrap_or("Playlist").to_string(),
        entries,
    })
}

// ---------------------------------------------------------------- planning

/// Everything decided about one download before it starts.
struct Plan {
    /// "1080p" or "Audio".
    label: String,
    /// "AV1 · 60 fps · MP4"
    detail: String,
    /// What yt-dlp is asked to fetch.
    args: Vec<String>,
    /// Extension of the finished file.
    ext: String,
    /// Download size when YouTube states it.
    total: Option<u64>,
    /// Conversion after download: target and whether audio is kept as it is.
    convert: Option<(Target, bool)>,
    resolution: Option<u32>,
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn codec_name(c: VideoCodec) -> &'static str {
    match c {
        VideoCodec::Av1 => "AV1",
        VideoCodec::Vp9 => "VP9",
        VideoCodec::H264 => "H.264",
        VideoCodec::Other => "",
    }
}

fn join_detail(parts: &[&str]) -> String {
    parts.iter().copied().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn video_args(c: &Choice) -> Vec<String> {
    let formats = match &c.audio_id {
        Some(audio) => format!("{}+{audio}", c.video_id),
        None => c.video_id.clone(),
    };
    vec!["-f".into(), formats, "--merge-output-format".into(), c.container.into()]
}

fn plan_video(formats: &[Format], resolution: Option<u32>, settings: &Settings, editor: bool) -> Option<Plan> {
    let hdr = settings.hdr;
    let prores = editor && settings.prores;
    // A conversion starts from the best streams, not from the H.264 one.
    let choice = select::choose(formats, resolution, Options { hdr, editor: editor && !prores })?;
    let fps = format!("{} fps", choice.fps);
    let label = format!("{}p", choice.resolution);
    let resolution = Some(choice.resolution);

    if prores {
        return Some(Plan {
            label,
            detail: join_detail(&["ProRes 422 HQ", &fps, "MOV"]),
            args: video_args(&choice),
            ext: "mov".into(),
            total: None,
            convert: Some((Target::ProRes, false)),
            resolution,
        });
    }
    if editor && choice.needs_conversion {
        // No H.264 stream at this resolution: convert the best one.
        let best = select::choose(formats, resolution, Options { hdr, editor: false })?;
        let copy_audio = best.acodec == Some(AudioCodec::Aac);
        return Some(Plan {
            label,
            detail: join_detail(&["H.264", &fps, "MP4"]),
            args: video_args(&best),
            ext: "mp4".into(),
            total: None,
            convert: Some((Target::H264, copy_audio)),
            resolution,
        });
    }
    Some(Plan {
        label,
        detail: join_detail(&[
            codec_name(choice.vcodec),
            &fps,
            if choice.hdr { "HDR" } else { "" },
            &choice.container.to_uppercase(),
        ]),
        args: video_args(&choice),
        ext: choice.container.into(),
        total: choice.size,
        convert: None,
        resolution,
    })
}

fn plan_audio(formats: &[Format], settings: &Settings, editor: bool) -> Option<Plan> {
    let a = select::choose_audio(formats, editor)?;
    let kbps = format!("{} kbps", a.kbps);
    let mut args = strings(&["-f", &a.audio_id]);
    let convert_to = |args: &mut Vec<String>, format: &str| {
        args.extend(strings(&["-x", "--audio-format", format, "--audio-quality", "0"]));
    };
    // Editor-friendly: YouTube's AAC stream as M4A when there is one, else WAV.
    let wanted = match (editor, a.acodec) {
        (true, AudioCodec::Aac) => AudioFormat::Original,
        (true, _) => AudioFormat::Wav,
        (false, _) => settings.audio_format,
    };
    let (detail, ext, total) = match wanted {
        AudioFormat::Mp3 => {
            convert_to(&mut args, "mp3");
            ("MP3".to_string(), "mp3", None)
        }
        AudioFormat::Wav => {
            convert_to(&mut args, "wav");
            ("WAV".to_string(), "wav", None)
        }
        AudioFormat::Original => match a.acodec {
            AudioCodec::Opus => {
                // Copies the Opus stream out of its WebM wrapper.
                args.push("-x".into());
                (join_detail(&["Opus", &kbps]), "opus", a.size)
            }
            AudioCodec::Aac => (join_detail(&["AAC", &kbps, "M4A"]), "m4a", a.size),
            AudioCodec::Other => (kbps.clone(), "", a.size),
        },
    };
    Some(Plan {
        label: "Audio".into(),
        detail,
        args,
        ext: if ext.is_empty() { a.ext.clone() } else { ext.to_string() },
        total,
        convert: None,
        resolution: None,
    })
}

// ---------------------------------------------------------------- files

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

/// `dir\base`, with " (2)", " (3)"… added so that an existing file with the
/// final extension is never overwritten.
fn free_stem(dir: &Path, base: &str, ext: &str) -> PathBuf {
    let mut name = base.to_string();
    let mut n = 2;
    while dir.join(format!("{name}.{ext}")).exists() {
        name = format!("{base} ({n})");
        n += 1;
    }
    dir.join(name)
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
        // "f399.mp4", "f399.mp4.part", "f251.webm.part-Frag3", "mp4.part", "temp.mp4", "source.mkv" …
        let stream_file = rest.starts_with('f') && rest[1..].chars().next().is_some_and(|c| c.is_ascii_digit());
        if stream_file
            || rest.contains(".part")
            || rest.starts_with("temp.")
            || rest.starts_with("source.")
            || rest.starts_with("converting.")
            || rest.ends_with(".ytdl")
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// yt-dlp sometimes reports success but leaves the video and the audio as
/// two files ("<name>.f400.mp4", "<name>.f251.webm") instead of one. This
/// joins them into the file that was expected.
async fn join_streams(app: &AppHandle, stem: &Path, expected: &Path) -> Result<PathBuf, YtError> {
    let missing = || YtError::Other { message: "The download ended without a file. Try again.".into() };
    let (Some(dir), Some(name)) = (stem.parent(), stem.file_name()) else {
        return Err(missing());
    };
    let prefix = format!("{}.f", name.to_string_lossy());
    let mut parts: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .filter(|entry| {
            let file = entry.file_name().to_string_lossy().into_owned();
            file.strip_prefix(&prefix).is_some_and(|rest| {
                rest.starts_with(|c: char| c.is_ascii_digit()) && !rest.contains(".part") && !rest.ends_with(".ytdl")
            })
        })
        .map(|entry| entry.path())
        .collect();
    if parts.len() < 2 {
        return Err(missing());
    }
    parts.sort();
    let ext = expected.extension().and_then(|e| e.to_str()).unwrap_or("mkv");
    let working = PathBuf::from(format!("{}.temp.{ext}", stem.display()));
    convert::merge(app, &parts, &working).await?;
    std::fs::rename(&working, expected).map_err(|e| e.to_string())?;
    for part in parts {
        let _ = std::fs::remove_file(part);
    }
    Ok(expected.to_path_buf())
}

// ---------------------------------------------------------------- download

#[derive(Deserialize)]
struct Request {
    /// Queue row this download belongs to.
    job: String,
    id: String,
    url: String,
    resolution: Option<u32>,
    editor: bool,
    audio_only: bool,
    thumbnail: bool,
    /// Playlist downloads: sub-folder name and position in the playlist.
    folder: Option<String>,
    index: Option<u32>,
}

#[derive(Clone, Serialize)]
struct ProgressEvent<'a> {
    job: &'a str,
    #[serde(flatten)]
    progress: Progress,
}

/// Sent once the streams are chosen, so the queue row can describe them.
#[derive(Clone, Serialize)]
struct JobInfo<'a> {
    job: &'a str,
    title: &'a str,
    label: &'a str,
    detail: &'a str,
    total: Option<u64>,
}

#[derive(Serialize)]
struct Downloaded {
    path: String,
    size: u64,
}

async fn run_download(app: &AppHandle, req: &Request, cancel: Arc<Notify>) -> Result<PathBuf, YtError> {
    let engine = app.state::<Engine>();
    let emit = |progress: Progress| {
        let _ = app.emit("download-progress", ProgressEvent { job: &req.job, progress });
    };
    let stage = |stage: Stage, total: Option<u64>| Progress {
        stage,
        downloaded: 0,
        total,
        speed: None,
        eta: None,
        fraction: None,
    };

    // Analyse now if this video was not analysed yet (playlist items) or the
    // analysis is too old for its stream addresses to still work.
    let known = engine.videos.lock().unwrap().get(&req.id).cloned();
    let video = match known {
        Some(v) if v.at.elapsed() < ANALYSIS_LIFETIME && v.info_json.exists() => v,
        _ => {
            emit(stage(Stage::Preparing, None));
            tokio::select! {
                result = analyse_video(app, &req.url) => result?.2,
                _ = cancel.notified() => return Err(YtError::Cancelled),
            }
        }
    };

    let settings = engine.settings.lock().unwrap().clone();
    let plan = if req.audio_only {
        plan_audio(&video.formats, &settings, req.editor)
            .ok_or_else(|| "This video has no audio stream.".to_string())?
    } else {
        plan_video(&video.formats, req.resolution, &settings, req.editor)
            .ok_or_else(|| "This video has no downloadable video stream.".to_string())?
    };
    let _ = app.emit(
        "job-info",
        JobInfo { job: &req.job, title: &video.title, label: &plan.label, detail: &plan.detail, total: plan.total },
    );

    let mut dir = download_dir(app, &settings)?;
    if let Some(folder) = &req.folder {
        dir = dir.join(safe_name(folder));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create the download folder: {e}"))?;
    let mut base = safe_name(&video.title);
    if let Some(n) = req.index {
        base = format!("{n:02} - {base}");
    }
    if let Some(r) = plan.resolution {
        base = format!("{base} [{r}p]");
    }
    let stem = free_stem(&dir, &base, &plan.ext);
    set_active(app, &stem, true);

    let result = async {
        emit(stage(Stage::Downloading, plan.total));
        let mut args = plan.args.clone();
        if req.thumbnail {
            args.extend(strings(&["--write-thumbnail", "--convert-thumbnails", "jpg"]));
        }
        // A file that will be converted is first saved as "<name>.source.<ext>".
        let fetch_stem = match plan.convert {
            Some(_) => PathBuf::from(format!("{}.source", stem.display())),
            None => stem.clone(),
        };
        let job = ytdlp::DownloadJob { info_json: &video.info_json, args, output_stem: &fetch_stem, total: plan.total };
        let mut fetched = ytdlp::download(app, job, cancel.clone(), &emit).await?;
        if !fetched.exists() {
            // yt-dlp could not use ffmpeg. Make sure ffmpeg is intact
            // (fetching it again if not), then join the streams here.
            emit(stage(Stage::Merging, plan.total));
            let _ = tools::repair(app).await;
            fetched = join_streams(app, &fetch_stem, &fetched).await?;
        }

        let Some((target, copy_audio)) = plan.convert else {
            return Ok(fetched);
        };
        emit(Progress { fraction: Some(0.0), ..stage(Stage::Converting, None) });
        let working = PathBuf::from(format!("{}.converting.{}", stem.display(), target.extension()));
        let finished = PathBuf::from(format!("{}.{}", stem.display(), target.extension()));
        convert::convert(app, &fetched, &working, target, copy_audio, video.duration, cancel.clone(), |f| {
            emit(Progress { fraction: Some(f), ..stage(Stage::Converting, None) });
        })
        .await?;
        let _ = std::fs::remove_file(&fetched);
        std::fs::rename(&working, &finished).map_err(|e| e.to_string())?;
        // The thumbnail was written next to the source file; give it the final name.
        let source_thumb = PathBuf::from(format!("{}.jpg", fetch_stem.display()));
        if source_thumb.exists() {
            let _ = std::fs::rename(&source_thumb, PathBuf::from(format!("{}.jpg", stem.display())));
        }
        Ok(finished)
    }
    .await;

    if result.is_err() {
        remove_leftovers(&stem);
    }
    set_active(app, &stem, false);
    if result.is_ok() && !req.audio_only && plan.resolution.is_some() {
        let mut current = engine.settings.lock().unwrap();
        if current.last_resolution != req.resolution {
            current.last_resolution = req.resolution;
            let _ = settings::save(app, &current);
        }
    }
    result
}

#[tauri::command]
async fn download(app: AppHandle, engine: State<'_, Engine>, request: Request) -> Result<Downloaded, YtError> {
    let cancel = Arc::new(Notify::new());
    engine.jobs.lock().unwrap().insert(request.job.clone(), cancel.clone());
    let slots = engine.slots.clone();

    let result = async {
        // Wait for a free slot; the job shows as "queued" until then.
        let _slot = tokio::select! {
            slot = slots.acquire() => slot.map_err(|e| e.to_string())?,
            _ = cancel.notified() => return Err(YtError::Cancelled),
        };
        run_download(&app, &request, cancel.clone()).await
    }
    .await;

    engine.jobs.lock().unwrap().remove(&request.job);
    let path = result?;
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    Ok(Downloaded { path: path.display().to_string(), size })
}

#[tauri::command]
fn cancel_download(engine: State<'_, Engine>, job: String) {
    if let Some(cancel) = engine.jobs.lock().unwrap().get(&job) {
        cancel.notify_one();
    }
}

/// Saves only the video's thumbnail picture, as a JPG in the download
/// folder (for a playlist: in its sub-folder). Tries YouTube's largest
/// size first. Returns the file's path.
#[tauri::command]
async fn save_thumbnail(
    app: AppHandle,
    engine: State<'_, Engine>,
    id: String,
    title: String,
    folder: Option<String>,
) -> Result<String, String> {
    if id.len() != 11 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("This link does not lead to a YouTube video.".into());
    }
    let settings = engine.settings.lock().unwrap().clone();
    let client = reqwest::Client::builder()
        .user_agent("ytdl-desktop")
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let mut picture = None;
    for size in ["maxresdefault", "sddefault", "hqdefault"] {
        let found = client.get(format!("https://i.ytimg.com/vi/{id}/{size}.jpg")).send().await;
        match found.and_then(|r| r.error_for_status()) {
            Ok(response) => {
                picture = Some(response.bytes().await.map_err(|e| e.without_url().to_string())?);
                break;
            }
            // A size that does not exist answers "not found": try the next one.
            Err(e) if e.status().is_some() => continue,
            Err(_) => return Err("Could not reach YouTube. Check your internet connection, then try again.".into()),
        }
    }
    let picture = picture.ok_or("This video has no thumbnail to save.")?;
    let mut dir = download_dir(&app, &settings)?;
    if let Some(folder) = &folder {
        dir = dir.join(safe_name(folder));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create the download folder: {e}"))?;
    let base = safe_name(if title.trim().is_empty() { &id } else { &title });
    let path = PathBuf::from(format!("{}.jpg", free_stem(&dir, &base, "jpg").display()));
    std::fs::write(&path, picture)
        .map_err(|_| "Could not write to the download folder. Choose another folder in settings.".to_string())?;
    Ok(path.display().to_string())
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // Starting the app a second time brings the open window forward.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let handle = app.handle().clone();
            auth::clean_up(&handle);
            clean_interrupted(&handle);
            // Analyses saved by earlier runs are of no use any more.
            if let Ok(dir) = tools::data_dir(&handle) {
                let _ = std::fs::remove_dir_all(dir.join("tmp"));
            }
            app.manage(Engine {
                videos: Mutex::default(),
                jobs: Mutex::default(),
                slots: Arc::new(Semaphore::new(PARALLEL_DOWNLOADS)),
                settings: Mutex::new(settings::load(&handle)),
                active: Mutex::default(),
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the main window ends the app, even if the sign-in
            // window is still open. Helper programs end with it (children.rs).
            if window.label() == "main" && matches!(event, tauri::WindowEvent::Destroyed) {
                window.app_handle().exit(0);
            }
        })
        .invoke_handler(tauri::generate_handler![
            ensure_tools,
            update_engine,
            tool_versions,
            signed_in,
            account,
            sign_in,
            sign_out,
            get_settings,
            set_settings,
            current_download_dir,
            pick_folder,
            quick_info,
            analyze,
            playlist,
            download,
            cancel_download,
            save_thumbnail,
            show_file,
            open_file
        ])
        .run(tauri::generate_context!())
        .expect("error while running the application");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<Format> {
        let path = format!("{}/tests/fixtures/4k60.json", env!("CARGO_MANIFEST_DIR"));
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        serde_json::from_value(json["formats"].clone()).unwrap()
    }

    #[test]
    fn file_names_are_made_safe() {
        assert_eq!(safe_name("A/B: \"C\"? <D>|*"), "A B C D");
        assert_eq!(safe_name("  trailing dots... "), "trailing dots");
        assert_eq!(safe_name("???"), "video");
    }

    #[test]
    fn normal_download_copies_streams() {
        let p = plan_video(&fixture(), Some(1080), &Settings::default(), false).unwrap();
        assert_eq!(p.args, ["-f", "399+251", "--merge-output-format", "mp4"]);
        assert_eq!((p.detail.as_str(), p.ext.as_str()), ("AV1 · 60 fps · MP4", "mp4"));
        assert!(p.convert.is_none() && p.total.is_some());
    }

    #[test]
    fn editor_mode_uses_native_h264_up_to_1080p() {
        let p = plan_video(&fixture(), Some(1080), &Settings::default(), true).unwrap();
        assert_eq!(p.args[1], "299+140");
        assert_eq!(p.detail, "H.264 · 60 fps · MP4");
        assert!(p.convert.is_none());
    }

    #[test]
    fn editor_mode_converts_above_1080p() {
        let p = plan_video(&fixture(), Some(2160), &Settings::default(), true).unwrap();
        assert_eq!(p.args[1], "401+251");
        // Opus audio is converted to AAC along with the video.
        assert_eq!(p.convert, Some((Target::H264, false)));
        assert_eq!(p.ext, "mp4");
    }

    #[test]
    fn prores_always_converts_from_the_best_stream() {
        let settings = Settings { prores: true, ..Default::default() };
        let p = plan_video(&fixture(), Some(1080), &settings, true).unwrap();
        assert_eq!(p.args[1], "399+251");
        assert_eq!(p.convert, Some((Target::ProRes, false)));
        assert_eq!(p.ext, "mov");
        // ProRes is an editor-mode option only.
        assert!(plan_video(&fixture(), Some(1080), &settings, false).unwrap().convert.is_none());
    }

    #[test]
    fn audio_only_plans() {
        let f = fixture();
        let original = plan_audio(&f, &Settings::default(), false).unwrap();
        assert_eq!(original.args, ["-f", "251", "-x"]);
        assert_eq!(original.ext, "opus");
        let mp3 = plan_audio(&f, &Settings { audio_format: AudioFormat::Mp3, ..Default::default() }, false).unwrap();
        assert_eq!(mp3.ext, "mp3");
        assert!(mp3.args.contains(&"mp3".to_string()));
        // Editor-friendly keeps YouTube's AAC stream as M4A.
        let editor = plan_audio(&f, &Settings { audio_format: AudioFormat::Mp3, ..Default::default() }, true).unwrap();
        assert_eq!(editor.ext, "m4a");
    }
}
