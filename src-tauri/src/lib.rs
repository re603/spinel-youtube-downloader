mod auth;
mod tools;
mod ytdlp;

use serde::Serialize;
use tauri::AppHandle;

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
struct FormatRow {
    id: String,
    ext: String,
    vcodec: String,
    acodec: String,
    height: Option<u64>,
    fps: Option<f64>,
    tbr: Option<f64>,
    dynamic_range: Option<String>,
    protocol: String,
    note: String,
}

#[derive(Serialize)]
struct Analysis {
    title: String,
    duration: Option<f64>,
    elapsed_ms: u128,
    formats: Vec<FormatRow>,
}

/// Engine check used while the real interface is being built: analyses a
/// link and returns the raw format list.
#[tauri::command]
async fn analyze(app: AppHandle, url: String) -> Result<Analysis, ytdlp::YtError> {
    let started = std::time::Instant::now();
    let info = ytdlp::video_info(&app, &url).await?;
    let text = |v: &serde_json::Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
    let formats = info["formats"]
        .as_array()
        .map(|list| {
            list.iter()
                .map(|f| FormatRow {
                    id: text(f, "format_id"),
                    ext: text(f, "ext"),
                    vcodec: text(f, "vcodec"),
                    acodec: text(f, "acodec"),
                    height: f["height"].as_u64(),
                    fps: f["fps"].as_f64(),
                    tbr: f["tbr"].as_f64(),
                    dynamic_range: f["dynamic_range"].as_str().map(str::to_string),
                    protocol: text(f, "protocol"),
                    note: text(f, "format_note"),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Analysis {
        title: text(&info, "title"),
        duration: info["duration"].as_f64(),
        elapsed_ms: started.elapsed().as_millis(),
        formats,
    })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            ensure_tools,
            signed_in,
            sign_in,
            sign_out,
            analyze
        ])
        .run(tauri::generate_context!())
        .expect("error while running the application");
}
