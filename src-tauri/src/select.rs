//! The quality rule: which of YouTube's streams to take for a chosen resolution.
//!
//! The user picks only a resolution. At that resolution the video stream is
//! chosen by highest frame rate, then Premium "enhanced bitrate", then best
//! codec (AV1, VP9, H.264), then highest bitrate. Streams are always copied,
//! so the container is whichever one holds the two streams untouched.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct Format {
    pub format_id: String,
    #[serde(default)]
    pub ext: String,
    #[serde(default)]
    pub vcodec: Option<String>,
    #[serde(default)]
    pub acodec: Option<String>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub fps: Option<f64>,
    #[serde(default)]
    pub tbr: Option<f64>,
    #[serde(default)]
    pub dynamic_range: Option<String>,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub format_note: Option<String>,
    #[serde(default)]
    pub language_preference: Option<i32>,
    #[serde(default)]
    pub audio_channels: Option<u32>,
    #[serde(default)]
    pub filesize: Option<u64>,
    #[serde(default)]
    pub filesize_approx: Option<u64>,
    #[serde(default)]
    pub quality: Option<f64>,
    #[serde(default)]
    pub has_drm: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    Other,
    H264,
    Vp9,
    Av1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioCodec {
    Other,
    Aac,
    Opus,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Allow HDR streams. Off by default: HDR looks washed out on SDR displays.
    pub hdr: bool,
    /// Editor-friendly: prefer YouTube's own H.264 + AAC (MP4) where it exists.
    pub editor: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Choice {
    /// Resolution as YouTube labels it (1080 for "1080p").
    pub resolution: u32,
    pub video_id: String,
    pub audio_id: Option<String>,
    pub vcodec: VideoCodec,
    pub acodec: Option<AudioCodec>,
    pub fps: u32,
    pub hdr: bool,
    /// Container that holds both streams without re-encoding.
    pub container: &'static str,
    /// Download size in bytes when YouTube states it.
    pub size: Option<u64>,
    /// True when editor mode was asked for but the streams are not H.264 + AAC,
    /// so the file must be converted after download.
    pub needs_conversion: bool,
}

fn is_none(codec: &Option<String>) -> bool {
    matches!(codec.as_deref(), Some("none"))
}

impl Format {
    fn usable(&self) -> bool {
        let drm = matches!(&self.has_drm, Some(v) if v.as_bool() != Some(false) && !v.is_null());
        !drm && self.protocol.starts_with("http")
    }
    fn hls(&self) -> bool {
        self.protocol.starts_with("m3u8")
    }
    fn drc(&self) -> bool {
        self.format_id.ends_with("-drc")
            || self.format_note.as_deref().is_some_and(|n| n.contains("DRC"))
    }
    fn is_video_only(&self) -> bool {
        self.vcodec.is_some() && !is_none(&self.vcodec) && is_none(&self.acodec)
    }
    fn is_audio_only(&self) -> bool {
        self.acodec.is_some() && !is_none(&self.acodec) && is_none(&self.vcodec)
    }
    fn is_hdr(&self) -> bool {
        self.dynamic_range.as_deref().is_some_and(|d| d != "SDR")
    }
    fn premium(&self) -> bool {
        self.format_note.as_deref().is_some_and(|n| n.contains("Premium"))
    }
    pub fn video_codec(&self) -> VideoCodec {
        match self.vcodec.as_deref().unwrap_or_default() {
            c if c.starts_with("av01") => VideoCodec::Av1,
            c if c.starts_with("vp9") || c.starts_with("vp09") => VideoCodec::Vp9,
            c if c.starts_with("avc1") || c.starts_with("avc3") => VideoCodec::H264,
            _ => VideoCodec::Other,
        }
    }
    pub fn audio_codec(&self) -> AudioCodec {
        match self.acodec.as_deref().unwrap_or_default() {
            c if c.starts_with("opus") => AudioCodec::Opus,
            c if c.starts_with("mp4a") => AudioCodec::Aac,
            _ => AudioCodec::Other,
        }
    }
    fn fps_rounded(&self) -> u32 {
        self.fps.unwrap_or(0.0).round() as u32
    }
    /// Resolution as YouTube labels it: the number in notes like "1080p60";
    /// otherwise the shorter side, so vertical videos get the familiar label.
    pub fn resolution(&self) -> Option<u32> {
        if let Some(note) = &self.format_note {
            let digits: String = note.chars().take_while(char::is_ascii_digit).collect();
            if note[digits.len()..].starts_with('p') {
                if let Ok(n) = digits.parse() {
                    return Some(n);
                }
            }
        }
        match (self.width, self.height) {
            (Some(w), Some(h)) => Some(w.min(h)),
            (_, h) => h,
        }
    }
    fn size(&self) -> Option<u64> {
        self.filesize.or(self.filesize_approx)
    }
    fn kbps(&self) -> u64 {
        self.tbr.unwrap_or(0.0).round() as u64
    }
}

/// Video-only streams that may be offered, honouring the HDR setting.
/// HLS variants are used only when nothing else exists; if a video has no SDR
/// stream at all, HDR is offered regardless of the setting.
fn video_pool<'a>(formats: &'a [Format], opts: Options) -> Vec<&'a Format> {
    let all: Vec<&Format> = formats
        .iter()
        .filter(|f| f.is_video_only() && f.resolution().is_some() && !matches!(&f.has_drm, Some(v) if v.as_bool() == Some(true)))
        .collect();
    let direct: Vec<&Format> = all.iter().copied().filter(|f| f.usable()).collect();
    let pool = if direct.is_empty() {
        all.into_iter().filter(|f| f.hls()).collect()
    } else {
        direct
    };
    if opts.hdr {
        return pool;
    }
    let sdr: Vec<&Format> = pool.iter().copied().filter(|f| !f.is_hdr()).collect();
    if sdr.is_empty() { pool } else { sdr }
}

/// Resolutions on offer, highest first.
pub fn resolutions(formats: &[Format], opts: Options) -> Vec<u32> {
    let mut list: Vec<u32> = video_pool(formats, opts)
        .iter()
        .filter_map(|f| f.resolution())
        .collect();
    list.sort_unstable_by(|a, b| b.cmp(a));
    list.dedup();
    list
}

fn best_audio<'a>(formats: &'a [Format], want: Option<AudioCodec>) -> Option<&'a Format> {
    let all: Vec<&Format> = formats.iter().filter(|f| f.is_audio_only()).collect();
    // Original-language track only (dubbed tracks have a lower preference).
    let top_lang = all.iter().filter_map(|f| f.language_preference).max();
    let lang: Vec<&Format> = all
        .iter()
        .copied()
        .filter(|f| top_lang.is_none() || f.language_preference == top_lang)
        .collect();
    let direct: Vec<&Format> = lang.iter().copied().filter(|f| f.usable()).collect();
    let no_hls = if direct.is_empty() { lang } else { direct };
    let plain: Vec<&Format> = no_hls.iter().copied().filter(|f| !f.drc()).collect();
    let pool = if plain.is_empty() { no_hls } else { plain };
    pool.into_iter()
        .filter(|f| want.is_none_or(|w| f.audio_codec() == w))
        .max_by_key(|f| {
            (
                // Stereo before surround (surround tracks play and import
                // less reliably), then YouTube's own quality tier, then
                // codec (Opus, AAC, others), then bitrate.
                f.audio_channels.unwrap_or(2) <= 2,
                (f.quality.unwrap_or(0.0) * 10.0).round() as i64,
                f.audio_codec(),
                f.kbps(),
            )
        })
}

#[derive(Debug, Clone, Serialize)]
pub struct AudioChoice {
    pub audio_id: String,
    pub acodec: AudioCodec,
    /// Extension of the stream as YouTube serves it ("webm", "m4a").
    pub ext: String,
    pub kbps: u64,
    pub size: Option<u64>,
}

/// The audio stream for an audio-only download. `prefer_aac` asks for
/// YouTube's own AAC stream (editors import it); otherwise the best one.
pub fn choose_audio(formats: &[Format], prefer_aac: bool) -> Option<AudioChoice> {
    let aac = if prefer_aac { best_audio(formats, Some(AudioCodec::Aac)) } else { None };
    let f = aac.or_else(|| best_audio(formats, None))?;
    Some(AudioChoice {
        audio_id: f.format_id.clone(),
        acodec: f.audio_codec(),
        ext: f.ext.clone(),
        kbps: f.kbps(),
        size: f.size(),
    })
}

fn container(video: &Format, audio: Option<&Format>) -> &'static str {
    // MP4 whenever the video stream is an MP4 one (H.264 or AV1): MP4 also
    // carries Opus, so the common AV1 + Opus pair needs no MKV. VP9 comes in
    // WebM, which takes only Opus/Vorbis audio; anything else goes to MKV.
    match (video.ext.as_str(), audio.map(|a| a.ext.as_str())) {
        ("mp4", _) => "mp4",
        ("webm", None | Some("webm")) => "webm",
        _ => "mkv",
    }
}

/// Picks the streams for `resolution` (`None` means the best available).
/// A resolution the video does not have falls back to its highest.
pub fn choose(formats: &[Format], resolution: Option<u32>, opts: Options) -> Option<Choice> {
    let pool = video_pool(formats, opts);
    let available = resolutions(formats, opts);
    let target = match resolution {
        Some(r) if available.contains(&r) => r,
        _ => *available.first()?,
    };
    let at_target = || pool.iter().copied().filter(|f| f.resolution() == Some(target));

    let rank = |f: &&Format| (f.fps_rounded(), f.premium(), f.video_codec(), f.kbps());
    let mut video = at_target().max_by_key(rank)?;
    let mut want_audio = None;
    let mut needs_conversion = false;

    if opts.editor {
        // YouTube's own H.264 stream, untouched, when this resolution has one.
        let h264 = at_target()
            .filter(|f| f.video_codec() == VideoCodec::H264 && !f.is_hdr())
            .max_by_key(|f| (f.fps_rounded(), f.kbps()));
        match h264 {
            Some(f) => {
                video = f;
                want_audio = Some(AudioCodec::Aac);
            }
            None => needs_conversion = true,
        }
    }

    let audio = best_audio(formats, want_audio).or_else(|| best_audio(formats, None));
    if opts.editor && audio.is_some_and(|a| a.audio_codec() != AudioCodec::Aac) {
        needs_conversion = true;
    }

    Some(Choice {
        resolution: target,
        video_id: video.format_id.clone(),
        audio_id: audio.map(|a| a.format_id.clone()),
        vcodec: video.video_codec(),
        acodec: audio.map(|a| a.audio_codec()),
        fps: video.fps_rounded(),
        hdr: video.is_hdr(),
        container: container(video, audio),
        size: video
            .size()
            .and_then(|v| Some(v + audio.map_or(Some(0), |a| a.size())?)),
        needs_conversion,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<Format> {
        let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        serde_json::from_value(json["formats"].clone()).unwrap()
    }

    fn v(id: &str, ext: &str, codec: &str, note: &str, fps: f64, tbr: f64, range: &str) -> Format {
        serde_json::from_value(serde_json::json!({
            "format_id": id, "ext": ext, "vcodec": codec, "acodec": "none",
            "height": 1080,
            "fps": fps, "tbr": tbr, "dynamic_range": range, "protocol": "https", "format_note": note
        }))
        .unwrap()
    }

    fn a(id: &str, ext: &str, codec: &str, tbr: f64, quality: f64) -> Format {
        serde_json::from_value(serde_json::json!({
            "format_id": id, "ext": ext, "vcodec": "none", "acodec": codec,
            "tbr": tbr, "protocol": "https", "format_note": "medium", "quality": quality,
            "audio_channels": 2, "language_preference": -1
        }))
        .unwrap()
    }

    #[test]
    fn lists_resolutions_highest_first() {
        let f = fixture("4k60");
        assert_eq!(
            resolutions(&f, Options::default()),
            [2160, 1440, 1080, 720, 480, 360, 240, 144]
        );
    }

    #[test]
    fn best_is_av1_at_top_resolution() {
        let c = choose(&fixture("4k60"), None, Options::default()).unwrap();
        assert_eq!((c.resolution, c.video_id.as_str(), c.fps), (2160, "401", 60));
        assert_eq!(c.vcodec, VideoCodec::Av1);
        // Stereo Opus is preferred over the 5.1 tracks; AV1 + Opus fits MP4.
        assert_eq!(c.audio_id.as_deref(), Some("251"));
        assert_eq!(c.container, "mp4");
        assert!(!c.needs_conversion);
    }

    #[test]
    fn higher_frame_rate_beats_codec_and_bitrate() {
        // 720p has 30 fps (136, 247) and 60 fps (298, 302, 398) streams.
        let c = choose(&fixture("4k60"), Some(720), Options::default()).unwrap();
        assert_eq!((c.video_id.as_str(), c.fps), ("398", 60));
    }

    #[test]
    fn codec_beats_bitrate() {
        // At 1080p60 H.264 has the highest bitrate, AV1 the lowest.
        let c = choose(&fixture("4k60"), Some(1080), Options::default()).unwrap();
        assert_eq!(c.video_id, "399");
    }

    #[test]
    fn missing_resolution_falls_back_to_highest() {
        let c = choose(&fixture("4k60"), Some(4320), Options::default()).unwrap();
        assert_eq!(c.resolution, 2160);
    }

    #[test]
    fn editor_mode_takes_native_h264_and_aac() {
        let opts = Options { editor: true, ..Default::default() };
        let c = choose(&fixture("4k60"), Some(1080), opts).unwrap();
        assert_eq!((c.video_id.as_str(), c.fps), ("299", 60));
        assert_eq!(c.acodec, Some(AudioCodec::Aac));
        assert_eq!(c.container, "mp4");
        assert!(!c.needs_conversion);
    }

    #[test]
    fn editor_mode_above_1080p_needs_conversion() {
        let opts = Options { editor: true, ..Default::default() };
        let c = choose(&fixture("4k60"), Some(2160), opts).unwrap();
        assert_eq!(c.video_id, "401");
        assert!(c.needs_conversion);
    }

    #[test]
    fn ignores_drc_and_unknown_audio() {
        let f = fixture("4k60");
        for res in resolutions(&f, Options::default()) {
            let c = choose(&f, Some(res), Options::default()).unwrap();
            let id = c.audio_id.unwrap();
            assert!(!id.ends_with("-drc") && id != "773", "{id}");
        }
    }

    #[test]
    fn audio_only_takes_best_or_aac() {
        let f = vec![
            a("251", "webm", "opus", 130.0, 3.0),
            a("140", "m4a", "mp4a.40.2", 129.0, 3.0),
            a("251-drc", "webm", "opus", 130.0, 3.0),
        ];
        assert_eq!(choose_audio(&f, false).unwrap().audio_id, "251");
        assert_eq!(choose_audio(&f, true).unwrap().audio_id, "140");
        // No AAC at all: fall back to the best stream.
        assert_eq!(choose_audio(&f[..1], true).unwrap().acodec, AudioCodec::Opus);
    }

    #[test]
    fn hdr_is_opt_in() {
        let f = vec![
            v("299", "mp4", "avc1.64002A", "1080p60", 60.0, 3500.0, "SDR"),
            v("399", "mp4", "av01.0.09M.08", "1080p60", 60.0, 1500.0, "SDR"),
            v("698", "mp4", "av01.0.09M.10", "1080p60 HDR", 60.0, 2000.0, "HDR10"),
            a("251", "webm", "opus", 130.0, 3.0),
            a("140", "m4a", "mp4a.40.2", 129.0, 3.0),
        ];
        let sdr = choose(&f, None, Options::default()).unwrap();
        assert_eq!((sdr.video_id.as_str(), sdr.hdr), ("399", false));
        let hdr = choose(&f, None, Options { hdr: true, ..Default::default() }).unwrap();
        assert_eq!((hdr.video_id.as_str(), hdr.hdr), ("698", true));
    }

    #[test]
    fn vp9_with_aac_only_goes_to_mkv() {
        let f = vec![
            v("248", "webm", "vp9", "1080p", 30.0, 1800.0, "SDR"),
            a("140", "m4a", "mp4a.40.2", 129.0, 3.0),
        ];
        assert_eq!(choose(&f, None, Options::default()).unwrap().container, "mkv");
    }

    #[test]
    fn opus_wins_at_equal_tier_and_av1_with_opus_stays_mp4() {
        let f = vec![
            v("399", "mp4", "av01.0.09M.08", "1080p", 30.0, 1500.0, "SDR"),
            v("248", "webm", "vp9", "1080p", 30.0, 1800.0, "SDR"),
            a("251", "webm", "opus", 130.0, 3.0),
            a("140", "m4a", "mp4a.40.2", 129.0, 3.0),
            a("251-drc", "webm", "opus", 130.0, 3.0),
        ];
        let c = choose(&f, None, Options::default()).unwrap();
        assert_eq!((c.video_id.as_str(), c.audio_id.as_deref()), ("399", Some("251")));
        assert_eq!(c.container, "mp4");
    }

    #[test]
    fn premium_enhanced_bitrate_is_preferred() {
        let f = vec![
            v("399", "mp4", "av01.0.09M.08", "1080p", 30.0, 1500.0, "SDR"),
            v("616", "webm", "vp9", "1080p Premium", 30.0, 5000.0, "SDR"),
            a("251", "webm", "opus", 130.0, 3.0),
        ];
        let c = choose(&f, None, Options::default()).unwrap();
        assert_eq!((c.video_id.as_str(), c.container), ("616", "webm"));
    }
}
