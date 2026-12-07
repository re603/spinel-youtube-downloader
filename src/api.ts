import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Offer = { resolution: number; detail: string; size: number | null; converts: boolean };
export type AudioOffer = { detail: string; size: number | null };

export type Analysis = {
  id: string;
  title: string;
  channel: string;
  duration: number | null;
  elapsed_ms: number;
  video: Offer[];
  video_editor: Offer[];
  audio: AudioOffer | null;
  audio_editor: AudioOffer | null;
};

export type PlaylistEntry = { id: string; title: string; duration: number | null };
export type Playlist = { title: string; entries: PlaylistEntry[] };

export type Stage = "preparing" | "downloading" | "merging" | "converting";

export type Progress = {
  job: string;
  stage: Stage;
  downloaded: number;
  total: number | null;
  speed: number | null;
  eta: number | null;
  fraction: number | null;
};

export type JobInfo = { job: string; title: string; label: string; detail: string; total: number | null };

export type SetupProgress = { tool: string; received: number; total: number | null };

export type Settings = {
  download_dir: string | null;
  default_resolution: "highest" | "last";
  last_resolution: number | null;
  hdr: boolean;
  audio_format: "original" | "mp3" | "wav";
  prores: boolean;
  editor: boolean;
  audio_only: boolean;
  save_thumbnail: boolean;
  account_note_seen: boolean;
};

export type Request = {
  job: string;
  id: string;
  url: string;
  resolution: number | null;
  editor: boolean;
  audio_only: boolean;
  thumbnail: boolean;
  folder: string | null;
  index: number | null;
};

export type Account = { name: string; email: string; photo: string };

export type YtError =
  | { kind: "sign_in_required" }
  | { kind: "cancelled" }
  | { kind: "other"; message: string };

/** Errors from plain commands arrive as strings, from yt-dlp ones as objects. */
export function asYtError(e: unknown): YtError {
  if (e && typeof e === "object" && "kind" in e) return e as YtError;
  return { kind: "other", message: String(e) };
}

const on =
  <T>(event: string) =>
  (fn: (payload: T) => void): Promise<UnlistenFn> =>
    listen<T>(event, (e) => fn(e.payload));

export const api = {
  ensureTools: () => invoke<boolean>("ensure_tools"),
  /** Installs a newer download engine if there is one; true when it did. */
  updateEngine: (force = false) => invoke<boolean>("update_engine", { force }),
  toolVersions: () => invoke<{ ytdlp: string; ffmpeg: string; runtime: string }>("tool_versions"),
  signedIn: () => invoke<boolean>("signed_in"),
  account: () => invoke<Account | null>("account"),
  signIn: () => invoke<void>("sign_in"),
  signOut: () => invoke<void>("sign_out"),
  getSettings: () => invoke<Settings>("get_settings"),
  setSettings: (settings: Settings) => invoke<void>("set_settings", { settings }),
  downloadDir: () => invoke<string>("current_download_dir"),
  pickFolder: () => invoke<string | null>("pick_folder"),
  quickInfo: (url: string) => invoke<{ title: string; channel: string }>("quick_info", { url }),
  analyze: (url: string) => invoke<Analysis>("analyze", { url }),
  playlist: (url: string) => invoke<Playlist>("playlist", { url }),
  download: (request: Request) => invoke<{ path: string; size: number }>("download", { request }),
  cancel: (job: string) => invoke<void>("cancel_download", { job }),
  /** Saves only the thumbnail picture; resolves to the file's path. */
  saveThumbnail: (id: string, title: string, folder?: string) =>
    invoke<string>("save_thumbnail", { id, title, folder: folder ?? null }),
  showFile: (path: string) => invoke<void>("show_file", { path }),
  openFile: (path: string) => invoke<void>("open_file", { path }),
  onSetup: on<SetupProgress>("setup-progress"),
  onAuth: on<boolean>("auth-changed"),
  onProgress: on<Progress>("download-progress"),
  onJobInfo: on<JobInfo>("job-info"),
};

export type Link =
  | { kind: "video"; id: string; playlist: string | null }
  | { kind: "playlist"; playlist: string }
  | { kind: "other" };

/** Recognises the usual YouTube link shapes. */
export function parseLink(text: string): Link | null {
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
  // Mixes ("RD…") and the personal lists are endless or private: not playlists to download.
  const list = url.searchParams.get("list");
  const playlist = list && /^(PL|UU|FL|OL|LL)[\w-]{10,}$/.test(list) && list !== "LL" ? list : null;
  let id: string | null = null;
  if (host === "youtu.be") id = ok(url.pathname.slice(1).split("/")[0]);
  else if (host === "youtube.com" || host === "youtube-nocookie.com") {
    if (url.pathname === "/watch") id = ok(url.searchParams.get("v"));
    else id = url.pathname.match(/^\/(?:shorts|embed|live|v)\/([\w-]{11})/)?.[1] ?? null;
  } else return /\w\.\w/.test(t) ? { kind: "other" } : null;
  if (id) return { kind: "video", id, playlist };
  if (playlist) return { kind: "playlist", playlist };
  return { kind: "other" };
}

export const watchUrl = (id: string) => `https://www.youtube.com/watch?v=${id}`;
export const playlistUrl = (id: string) => `https://www.youtube.com/playlist?list=${id}`;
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

export const joinDots = (...parts: (string | null | undefined | false)[]) => parts.filter(Boolean).join(" · ");
