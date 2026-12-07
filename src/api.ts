import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Choice = {
  resolution: number;
  video_id: string;
  audio_id: string | null;
  vcodec: "av1" | "vp9" | "h264" | "other";
  acodec: "opus" | "aac" | "other" | null;
  fps: number;
  hdr: boolean;
  container: string;
  size: number | null;
  needs_conversion: boolean;
};

export type Analysis = {
  id: string;
  title: string;
  channel: string;
  duration: number | null;
  elapsed_ms: number;
  choices: Choice[];
};

export type Progress = {
  job: string;
  stage: "downloading" | "merging";
  downloaded: number;
  total: number | null;
  speed: number | null;
  eta: number | null;
};

export type SetupProgress = { tool: string; received: number; total: number | null };

export type YtError =
  | { kind: "sign_in_required" }
  | { kind: "cancelled" }
  | { kind: "other"; message: string };

/** Errors from plain commands arrive as strings, from yt-dlp ones as objects. */
export function asYtError(e: unknown): YtError {
  if (e && typeof e === "object" && "kind" in e) return e as YtError;
  return { kind: "other", message: String(e) };
}

export const api = {
  ensureTools: () => invoke<boolean>("ensure_tools"),
  signedIn: () => invoke<boolean>("signed_in"),
  signIn: () => invoke<void>("sign_in"),
  signOut: () => invoke<void>("sign_out"),
  quickInfo: (url: string) => invoke<{ title: string; channel: string }>("quick_info", { url }),
  analyze: (url: string) => invoke<Analysis>("analyze", { url, editor: false, hdr: false }),
  download: (job: string, id: string, resolution: number) =>
    invoke<{ path: string; choice: Choice }>("download", { job, id, resolution, editor: false, hdr: false }),
  cancel: (job: string) => invoke<void>("cancel_download", { job }),
  showFile: (path: string) => invoke<void>("show_file", { path }),
  openFile: (path: string) => invoke<void>("open_file", { path }),
  onSetup: (fn: (p: SetupProgress) => void): Promise<UnlistenFn> =>
    listen<SetupProgress>("setup-progress", (e) => fn(e.payload)),
  onAuth: (fn: (signedIn: boolean) => void): Promise<UnlistenFn> =>
    listen<boolean>("auth-changed", (e) => fn(e.payload)),
  onProgress: (fn: (p: Progress) => void): Promise<UnlistenFn> =>
    listen<Progress>("download-progress", (e) => fn(e.payload)),
};

/** Extracts the video id from the usual YouTube link shapes. */
export function videoId(text: string): string | null {
  const t = text.trim();
  if (!t || /\s/.test(t)) return null;
  let url: URL;
  try {
    url = new URL(/^https?:\/\//i.test(t) ? t : "https://" + t);
  } catch {
    return null;
  }
  const host = url.hostname.replace(/^(www|m|music)\./, "");
  const ok = (id: string | null | undefined) => (id && /^[\w-]{11}$/.test(id) ? id : null);
  if (host === "youtu.be") return ok(url.pathname.slice(1).split("/")[0]);
  if (host !== "youtube.com" && host !== "youtube-nocookie.com") return null;
  if (url.pathname === "/watch") return ok(url.searchParams.get("v"));
  const m = url.pathname.match(/^\/(?:shorts|embed|live|v)\/([\w-]{11})/);
  return m ? m[1] : null;
}

export const thumbnail = (id: string) => `https://i.ytimg.com/vi/${id}/mqdefault.jpg`;

export function formatSize(bytes: number | null | undefined): string {
  if (bytes == null) return "";
  if (bytes >= 1024 ** 3) return (bytes / 1024 ** 3).toFixed(2) + " GB";
  if (bytes >= 10 * 1024 ** 2) return Math.round(bytes / 1024 ** 2) + " MB";
  return (bytes / 1024 ** 2).toFixed(1) + " MB";
}

export function formatClock(seconds: number | null | undefined): string {
  if (seconds == null || !isFinite(seconds)) return "";
  const s = Math.max(0, Math.round(seconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const pad = (n: number) => String(n).padStart(2, "0");
  return h ? `${h}:${pad(m)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`;
}

const CODEC_NAMES = { av1: "AV1", vp9: "VP9", h264: "H.264", other: "" } as const;

/** "AV1 · 60 fps · MP4 · 327 MB" */
export function describe(c: Choice): string {
  return [CODEC_NAMES[c.vcodec], `${c.fps} fps`, c.hdr ? "HDR" : "", c.container.toUpperCase(), formatSize(c.size)]
    .filter(Boolean)
    .join(" · ");
}
