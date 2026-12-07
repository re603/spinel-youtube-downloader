//! Editor-friendly conversion with ffmpeg, for streams that editors such as
//! Premiere do not import as they are (VP9/AV1 video, Opus audio).

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use tauri::AppHandle;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Notify;

use crate::{children, tools};
use crate::ytdlp::YtError;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// H.264 at a visually transparent quality, AAC audio, MP4.
    H264,
    /// ProRes 422 HQ, uncompressed PCM audio, MOV. Very large files.
    ProRes,
}

impl Target {
    pub fn extension(self) -> &'static str {
        match self {
            Target::H264 => "mp4",
            Target::ProRes => "mov",
        }
    }
}

/// Converts `input` to `output`. `copy_audio` keeps the audio stream as it is
/// (used when it is already AAC). `on_progress` receives 0.0–1.0.
pub async fn convert(
    app: &AppHandle,
    input: &Path,
    output: &Path,
    target: Target,
    copy_audio: bool,
    duration: Option<f64>,
    cancel: Arc<Notify>,
    mut on_progress: impl FnMut(f64),
) -> Result<(), YtError> {
    let mut cmd = Command::new(tools::ffmpeg_path(app)?);
    cmd.args(["-hide_banner", "-nostdin", "-y", "-i"])
        .arg(input)
        .args(["-map", "0:v:0", "-map", "0:a:0?", "-map_metadata", "-1"]);
    match target {
        Target::H264 => {
            // CRF 17 is visually transparent for YouTube's streams; the preset only trades encoding
            // time against file size, not quality.
            cmd.args(["-c:v", "libx264", "-preset", "fast", "-crf", "17", "-pix_fmt", "yuv420p"]);
            if copy_audio {
                cmd.args(["-c:a", "copy"]);
            } else {
                cmd.args(["-c:a", "aac", "-b:a", "256k"]);
            }
            cmd.args(["-movflags", "+faststart"]);
        }
        Target::ProRes => {
            cmd.args(["-c:v", "prores_ks", "-profile:v", "3", "-vendor", "apl0", "-pix_fmt", "yuv422p10le"]);
            cmd.args(["-c:a", "pcm_s16le"]);
        }
    }
    // Constant frame rate and standard SDR colour tags, as editors expect.
    cmd.args(["-fps_mode", "cfr"])
        .args(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"])
        .args(["-progress", "pipe:1", "-nostats", "-loglevel", "error"])
        .arg(output)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd.spawn().map_err(|e| format!("Could not start the converter: {e}"))?;
    children::adopt(&child);
    let stderr = child.stderr.take().expect("piped stderr");
    let errors = tokio::spawn(async move {
        let mut text = String::new();
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            text.push_str(&line);
            text.push('\n');
        }
        text
    });

    let mut lines = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
    loop {
        let line = tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(line)) => line,
                _ => break,
            },
            _ = cancel.notified() => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                let _ = std::fs::remove_file(output);
                return Err(YtError::Cancelled);
            }
        };
        // "out_time_us=12345678" (microseconds of output written so far)
        if let (Some(value), Some(total)) = (line.strip_prefix("out_time_us="), duration) {
            if let Ok(us) = value.trim().parse::<f64>() {
                if total > 0.0 {
                    on_progress((us / 1_000_000.0 / total).clamp(0.0, 1.0));
                }
            }
        }
    }
    let status = child.wait().await.map_err(|e| e.to_string())?;
    if !status.success() {
        let _ = std::fs::remove_file(output);
        let text = errors.await.unwrap_or_default();
        let last = text.lines().last().unwrap_or("unknown error");
        return Err(YtError::Other { message: format!("The conversion failed: {last}") });
    }
    Ok(())
}
