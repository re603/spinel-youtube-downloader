import { createEffect, createMemo, createSignal, For, Match, onCleanup, onMount, Show, Switch, untrack } from "solid-js";
import { createStore } from "solid-js/store";
import { getName } from "@tauri-apps/api/app";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { readText } from "@tauri-apps/plugin-clipboard-manager";
import {
  api,
  asYtError,
  formatClock,
  formatSize,
  joinDots,
  parseLink,
  playlistUrl,
  thumbnail,
  watchUrl,
  type Account,
  type Analysis,
  type Playlist,
  type Request,
  type Settings,
  type SetupProgress,
} from "./api";
import { Icon } from "./icons";
import { SettingsPanel } from "./SettingsPanel";
import "./app.css";

type Preview = {
  url: string;
  id: string;
  /** Playlist this video link belongs to, if any. */
  playlist: string | null;
  title: string;
  channel: string;
  analysis: Analysis | null;
  error: string | null;
  needsSignIn: boolean;
  /** Saving only the thumbnail: nothing yet, in progress, the saved file, or what went wrong. */
  thumb: { state: "idle" | "saving" } | { state: "saved"; path: string } | { state: "failed"; message: string };
};

type PlaylistView = {
  url: string;
  data: Playlist | null;
  picked: Record<string, boolean>;
  error: string | null;
  needsSignIn: boolean;
};

type Job = {
  key: string;
  request: Omit<Request, "job">;
  title: string;
  /** "1080p", "Audio", "Best" */
  label: string;
  detail: string;
  total: number | null;
  state: "queued" | "preparing" | "downloading" | "merging" | "converting" | "done" | "failed" | "cancelled";
  downloaded: number;
  speed: number | null;
  eta: number | null;
  fraction: number | null;
  path: string | null;
  size: number | null;
  error: string | null;
  /** The failure was YouTube asking for sign-in. */
  needsSignIn: boolean;
  /** Already retried once after updating the download engine. */
  retried: boolean;
};

const TOOL_NAMES: Record<string, string> = {
  ffmpeg: "the video tools",
  "yt-dlp": "the download engine",
  "JavaScript runtime": "the script runtime",
};

const PLAYLIST_QUALITIES = [0, 2160, 1440, 1080, 720, 480, 360];
const ACTIVE = ["queued", "preparing", "downloading", "merging", "converting"];

const DEFAULT_SETTINGS: Settings = {
  download_dir: null,
  default_resolution: "highest",
  last_resolution: null,
  hdr: false,
  audio_format: "original",
  prores: false,
  editor: false,
  audio_only: false,
  save_thumbnail: false,
  account_note_seen: false,
};

export default function App() {
  const [appName, setAppName] = createSignal("");
  const [setup, setSetup] = createSignal<SetupProgress | null>(null);
  const [setupError, setSetupError] = createSignal<string | null>(null);
  const [ready, setReady] = createSignal(false);
  const [signedIn, setSignedIn] = createSignal(false);
  const [account, setAccount] = createSignal<Account | null>(null);
  const [editorHelp, setEditorHelp] = createSignal(false);
  /** Saving the thumbnails of a playlist's selected videos. */
  const [listThumbs, setListThumbs] = createSignal<
    | { state: "idle" }
    | { state: "saving"; done: number; total: number }
    | { state: "saved"; saved: number; total: number; path: string | null; message: string }
  >({ state: "idle" });
  const [settings, setSettings] = createStore<Settings>({ ...DEFAULT_SETTINGS });
  const [settingsLoaded, setSettingsLoaded] = createSignal(false);
  const [showSettings, setShowSettings] = createSignal(false);
  const [note, setNote] = createSignal<string | null>(null);
  const [link, setLink] = createSignal("");
  const [linkProblem, setLinkProblem] = createSignal<string | null>(null);
  const [offer, setOffer] = createSignal<string | null>(null);
  const [preview, setPreview] = createSignal<Preview | null>(null);
  const [list, setList] = createSignal<PlaylistView | null>(null);
  const [resolution, setResolution] = createSignal<number | null>(null);
  const [listQuality, setListQuality] = createSignal(0);
  const [jobs, setJobs] = createStore<Job[]>([]);
  let field!: HTMLInputElement;
  let seenClipboard = "";
  let jobCounter = 0;

  function update(patch: Partial<Settings>) {
    setSettings(patch);
    api.setSettings({ ...settings }).catch(() => {});
  }

  const patchPreview = (url: string, patch: Partial<Preview>) =>
    setPreview((p) => (p && p.url === url ? { ...p, ...patch } : p));
  const patchList = (url: string, patch: Partial<PlaylistView>) =>
    setList((p) => (p && p.url === url ? { ...p, ...patch } : p));

  function flash(text: string) {
    setNote(text);
    setTimeout(() => setNote((n) => (n === text ? null : n)), 6000);
  }

  /** Installs a newer download engine if there is one. True when it did. */
  async function refreshEngine() {
    try {
      const updated = await api.updateEngine();
      if (updated) flash("Download engine updated");
      return updated;
    } catch {
      return false; // offline, or the update could not be fetched: carry on with what is there
    }
  }

  async function prepare() {
    setSetupError(null);
    try {
      await api.ensureTools();
      setReady(true);
      refreshEngine();
      const p = preview();
      if (p && !p.analysis) analyse(p.url);
      const l = list();
      if (l && !l.data) loadPlaylist(l.url);
    } catch (e) {
      setSetupError(String(e));
    }
    setSetup(null);
  }

  async function checkClipboard() {
    let text = "";
    try {
      text = (await readText()).trim();
    } catch {
      return; // the clipboard holds something other than text
    }
    if (!text || text === seenClipboard) return;
    seenClipboard = text;
    const parsed = parseLink(text);
    setOffer(parsed && parsed.kind !== "other" && text !== link().trim() ? text : null);
  }

  // Who is signed in. YouTube does not always answer at the first try (just
  // after signing in, or with no connection yet), so it is asked a few times.
  let accountAsk = 0;
  function loadAccount() {
    const ask = ++accountAsk;
    const attempt = (left: number) =>
      api.account().then((found) => {
        if (ask !== accountAsk) return;
        setAccount(found);
        if (!found && signedIn() && left > 0) setTimeout(() => attempt(left - 1), 2500);
      });
    attempt(4);
  }

  onMount(async () => {
    const off = [
      await api.onSetup(setSetup),
      await api.onAuth((yes) => {
        setSignedIn(yes);
        setAccount(null);
        accountAsk++;
        if (!yes) return;
        loadAccount();
        const p = preview();
        if (p?.needsSignIn) analyse(p.url);
        const l = list();
        if (l?.needsSignIn) loadPlaylist(l.url);
        jobs.filter((j) => j.state === "failed" && j.needsSignIn).forEach((j) => run(j.key));
      }),
      await api.onProgress((p) => {
        setJobs((j) => j.key === p.job && ACTIVE.includes(j.state), {
          state: p.stage,
          downloaded: p.downloaded,
          speed: p.speed,
          eta: p.eta,
          fraction: p.fraction,
        });
      }),
      await api.onJobInfo((info) => {
        setJobs((j) => j.key === info.job, {
          title: info.title,
          label: info.label,
          detail: info.detail,
          total: info.total,
        });
      }),
      await getCurrentWindow().onFocusChanged(({ payload: focused }) => {
        if (focused) checkClipboard();
      }),
    ];
    onCleanup(() => off.forEach((f) => f()));
    getName().then(setAppName);
    api.signedIn().then((yes) => {
      setSignedIn(yes);
      if (yes) loadAccount();
    });
    api.getSettings().then((s) => {
      setSettings(s);
      setSettingsLoaded(true);
    });
    // The web view's own menu (Reload, Inspect) has no place in the finished app.
    if (import.meta.env.PROD) {
      const block = (e: MouseEvent) => {
        if (!(e.target instanceof HTMLInputElement)) e.preventDefault();
      };
      document.addEventListener("contextmenu", block);
      onCleanup(() => document.removeEventListener("contextmenu", block));
    }
    checkClipboard();
    prepare();
  });

  // ------------------------------------------------------------ link field

  function useLink(text: string) {
    setLink(text);
    setOffer(null);
    setLinkProblem(null);
    const trimmed = text.trim();
    const parsed = parseLink(trimmed);
    if (!parsed || parsed.kind === "other") {
      setPreview(null);
      setList(null);
      if (parsed) setLinkProblem("This does not look like a YouTube video or playlist link.");
      return;
    }
    if (parsed.kind === "playlist") {
      setPreview(null);
      openPlaylist(parsed.playlist);
      return;
    }
    setList(null);
    if (preview()?.url === trimmed) return;
    setPreview({
      url: trimmed,
      id: parsed.id,
      playlist: parsed.playlist,
      title: "",
      channel: "",
      analysis: null,
      error: null,
      needsSignIn: false,
      thumb: { state: "idle" },
    });
    api
      .quickInfo(watchUrl(parsed.id))
      .then((q) => patchPreview(trimmed, { title: q.title, channel: q.channel }))
      .catch(() => {});
    if (ready()) analyse(trimmed);
  }

  async function pasteFromClipboard() {
    try {
      useLink((await readText()).trim());
    } catch {
      /* nothing to paste */
    }
    field.focus();
  }

  function reset() {
    setPreview(null);
    setList(null);
    setLink("");
    setLinkProblem(null);
    field.focus();
  }

  // ------------------------------------------------------------ one video

  async function analyse(url: string, again = false) {
    patchPreview(url, { error: null, needsSignIn: false });
    try {
      const analysis = await api.analyze(url);
      if (preview()?.url !== url) return;
      patchPreview(url, { analysis, title: analysis.title, channel: analysis.channel });
      const available = analysis.video.map((o) => o.resolution);
      const last = settings.last_resolution;
      setResolution(
        settings.default_resolution === "last" && last && available.includes(last) ? last : (available[0] ?? null),
      );
    } catch (e) {
      const err = asYtError(e);
      if (err.kind === "sign_in_required") patchPreview(url, { needsSignIn: true });
      else if (err.kind === "other") {
        // YouTube changes often; a newer download engine may be the cure.
        if (!again && (await refreshEngine())) return analyse(url, true);
        patchPreview(url, { error: err.message });
      }
    }
  }

  /** Saves only the picture, without the video. Works before the qualities are known. */
  async function saveThumbnail() {
    const p = preview();
    if (!p || p.thumb.state === "saving") return;
    if (p.thumb.state === "saved") return void api.showFile(p.thumb.path);
    patchPreview(p.url, { thumb: { state: "saving" } });
    try {
      const path = await api.saveThumbnail(p.id, p.title);
      patchPreview(p.url, { thumb: { state: "saved", path } });
    } catch (e) {
      patchPreview(p.url, { thumb: { state: "failed", message: String(e) } });
    }
  }

  const offers = () => {
    const a = preview()?.analysis;
    return a ? (settings.editor ? a.video_editor : a.video) : [];
  };
  const chosen = () => offers().find((o) => o.resolution === resolution()) ?? offers()[0] ?? null;
  const audioOffer = () => {
    const a = preview()?.analysis;
    return a ? (settings.editor ? a.audio_editor : a.audio) : null;
  };
  const summary = () => {
    if (settings.audio_only) {
      const a = audioOffer();
      return a ? joinDots(a.detail, formatSize(a.size)) : "This video has no audio.";
    }
    const c = chosen();
    if (!c) return "";
    return joinDots(c.detail, c.converts ? "converted after download" : formatSize(c.size));
  };

  function startDownload() {
    const p = preview();
    if (!p?.analysis) return;
    const c = chosen();
    const audio = settings.audio_only;
    if (audio ? !audioOffer() : !c) return;
    enqueue({
      request: {
        id: p.analysis.id,
        url: watchUrl(p.analysis.id),
        resolution: audio ? null : c!.resolution,
        editor: settings.editor,
        audio_only: audio,
        thumbnail: false,
        folder: null,
        index: null,
      },
      title: p.analysis.title,
      label: audio ? "Audio" : `${c!.resolution}p`,
      detail: audio ? audioOffer()!.detail : c!.detail,
      total: audio ? audioOffer()!.size : c!.size,
    });
    reset();
  }

  // ------------------------------------------------------------ playlists

  function openPlaylist(id: string) {
    const url = playlistUrl(id);
    setPreview(null);
    if (list()?.url === url) return;
    setList({ url, data: null, picked: {}, error: null, needsSignIn: false });
    if (ready()) loadPlaylist(url);
  }

  async function loadPlaylist(url: string, again = false) {
    patchList(url, { error: null, needsSignIn: false });
    try {
      const data = await api.playlist(url);
      patchList(url, { data, picked: Object.fromEntries(data.entries.map((e) => [e.id, true])) });
    } catch (e) {
      const err = asYtError(e);
      if (err.kind === "sign_in_required") patchList(url, { needsSignIn: true });
      else if (err.kind === "other") {
        if (!again && (await refreshEngine())) return loadPlaylist(url, true);
        patchList(url, { error: err.message });
      }
    }
  }

  const pickedCount = createMemo(() => {
    const l = list();
    return l?.data ? l.data.entries.filter((e) => l.picked[e.id]).length : 0;
  });

  // A changed selection makes the link offer saving again.
  createEffect(() => {
    pickedCount();
    list()?.url;
    if (untrack(listThumbs).state !== "saving") setListThumbs({ state: "idle" });
  });

  /** Saves the thumbnails of the selected videos into the playlist's folder, a few at a time. */
  async function saveListThumbnails() {
    const l = list();
    const now = listThumbs();
    if (!l?.data || now.state === "saving") return;
    if (now.state === "saved" && now.path) return void api.showFile(now.path);
    const todo = l.data.entries.filter((e) => l.picked[e.id]);
    if (!todo.length) return;
    const folder = l.data.title;
    const total = todo.length;
    let done = 0;
    let saved = 0;
    let path: string | null = null;
    let message = "";
    setListThumbs({ state: "saving", done, total });
    const worker = async () => {
      for (let e = todo.shift(); e; e = todo.shift()) {
        try {
          path = await api.saveThumbnail(e.id, e.title, folder);
          saved++;
        } catch (err) {
          message = String(err);
        }
        setListThumbs({ state: "saving", done: ++done, total });
      }
    };
    await Promise.all([worker(), worker(), worker(), worker()]);
    setListThumbs({ state: "saved", saved, total, path, message });
  }

  const listThumbsLabel = () => {
    const s = listThumbs();
    const n = pickedCount();
    if (s.state === "saving") return `Saving thumbnails · ${s.done} of ${s.total}…`;
    if (s.state === "saved") {
      if (!s.saved) return "Could not save · try again";
      return (s.saved === s.total ? `Saved ${s.saved}` : `Saved ${s.saved} of ${s.total}`) + " · show in folder";
    }
    return n === 1 ? "Save thumbnail" : `Save ${n} thumbnails`;
  };

  const togglePick = (id: string) => setList((l) => l && { ...l, picked: { ...l.picked, [id]: !l.picked[id] } });
  const pickAll = (value: boolean) =>
    setList((l) => l && { ...l, picked: Object.fromEntries((l.data?.entries ?? []).map((e) => [e.id, value])) });

  function startPlaylist() {
    const l = list();
    if (!l?.data) return;
    const quality = listQuality();
    const audio = settings.audio_only;
    const picked = l.data.entries.map((e, i) => ({ e, i })).filter(({ e }) => l.picked[e.id]);
    enqueue(
      ...picked.map(({ e, i }) => ({
        request: {
          id: e.id,
          url: watchUrl(e.id),
          resolution: audio || !quality ? null : quality,
          editor: settings.editor,
          audio_only: audio,
          thumbnail: false,
          folder: l.data!.title,
          index: i + 1,
        },
        title: e.title,
        label: audio ? "Audio" : quality ? `${quality}p` : "Best",
        detail: "",
        total: null,
      })),
    );
    reset();
  }

  // ------------------------------------------------------------ queue

  /** Adds the jobs on top of the list, in the given order, and starts them in that order. */
  function enqueue(...added: Pick<Job, "request" | "title" | "label" | "detail" | "total">[]) {
    const fresh = added.map(
      (job): Job => ({
        ...job,
        key: `job-${++jobCounter}`,
        state: "queued",
        downloaded: 0,
        speed: null,
        eta: null,
        fraction: null,
        path: null,
        size: null,
        error: null,
        needsSignIn: false,
        retried: false,
      }),
    );
    setJobs((all) => [...fresh, ...all]);
    fresh.forEach((job) => run(job.key));
  }

  async function run(key: string) {
    const job = jobs.find((j) => j.key === key);
    if (!job) return;
    setJobs((j) => j.key === key, {
      state: "queued",
      downloaded: 0,
      speed: null,
      eta: null,
      fraction: null,
      error: null,
      needsSignIn: false,
    });
    try {
      const done = await api.download({ ...job.request, job: key });
      setJobs((j) => j.key === key, { state: "done", path: done.path, size: done.size });
    } catch (e) {
      const err = asYtError(e);
      if (err.kind === "cancelled") setJobs((j) => j.key === key, { state: "cancelled" });
      else if (err.kind === "sign_in_required")
        setJobs((j) => j.key === key, {
          state: "failed",
          needsSignIn: true,
          error: signedIn()
            ? "YouTube did not accept the saved sign-in. Sign in again."
            : "YouTube wants you to sign in for this video.",
        });
      else {
        if (!job.retried) {
          setJobs((j) => j.key === key, { retried: true });
          if (await refreshEngine()) return run(key);
        }
        setJobs((j) => j.key === key, { state: "failed", error: err.message });
      }
    }
  }

  const removeJob = (key: string) => setJobs((all) => all.filter((j) => j.key !== key));
  const failed = () => jobs.filter((j) => j.state === "failed");
  const finished = () => jobs.filter((j) => j.state === "done" || j.state === "cancelled");
  const percent = (done: number, total: number | null) => (total ? Math.min(100, (done / total) * 100) : 0);

  // ------------------------------------------------------------ pieces

  const Toggles = () => (
    <div class="toggles">
      <span class="toggle-group">
        <label class="toggle" title="Makes files that Adobe Premiere and other editors import directly">
          <input
            type="checkbox"
            checked={settings.editor}
            onChange={(e) => update({ editor: e.currentTarget.checked })}
          />
          Editor-friendly
        </label>
        <button
          class="help"
          classList={{ on: editorHelp() }}
          title="What does Editor-friendly do?"
          onClick={() => setEditorHelp((v) => !v)}
        >
          <Icon name="help" />
        </button>
      </span>
      <label class="toggle" title="Saves only the sound">
        <input
          type="checkbox"
          checked={settings.audio_only}
          onChange={(e) => update({ audio_only: e.currentTarget.checked })}
        />
        Audio only
      </label>
    </div>
  );

  const EditorHelp = () => (
    <Show when={editorHelp()}>
      <div class="explain">
        <strong>Editor-friendly</strong> makes a file that Adobe Premiere and other video editors open without
        trouble. YouTube's best-quality streams use newer formats (AV1, VP9, Opus) that many editors refuse.
        <ul>
          <li>
            <strong>1080p and below:</strong> the app takes YouTube's own editor-ready version (H.264 video, AAC
            audio). No waiting, nothing is converted.
          </li>
          <li>
            <strong>Above 1080p:</strong> YouTube has no such version, so the app downloads the best one and converts
            it on your computer. This takes a while and the file is larger; the picture stays visually the same.
          </li>
          <li>
            <strong>Audio only:</strong> saved as M4A (AAC), or WAV if that is your audio format.
          </li>
        </ul>
        Leave it off for watching: you get YouTube's best quality in a smaller file. ProRes output can be chosen in
        settings.
      </div>
    </Show>
  );

  const SignInNotice = (props: { what: string }) => (
    <>
      <span class="grow">
        {signedIn()
          ? `YouTube did not accept the saved sign-in for this ${props.what}. It may have run out: sign in again.`
          : `YouTube wants you to sign in before it will show this ${props.what}.`}
      </span>
      <button class="primary" onClick={() => api.signIn()}>
        {signedIn() ? "Sign in again" : "Sign in to YouTube"}
      </button>
    </>
  );

  return (
    <main class="shell">
      <header class="top">
        <h1>{appName()}</h1>
        <div class="account">
          <Show when={note()}>
            <span class="note">{note()}</span>
          </Show>
          <Show when={signedIn()}>
            <Show
              when={account()}
              fallback={
                <>
                  <span class="dot" /> Signed in
                </>
              }
            >
              {(a) => (
                <span class="who" title="Signed in to YouTube">
                  {a().name || "Signed in"}
                  <Show when={a().photo} fallback={<span class="dot" />}>
                    <img class="avatar" src={a().photo} alt="" referrerpolicy="no-referrer" />
                  </Show>
                </span>
              )}
            </Show>
          </Show>
          <button class="icon" title="Settings" onClick={() => setShowSettings(true)}>
            <Icon name="settings" />
          </button>
        </div>
      </header>

      <div class="linkbox" classList={{ invalid: !!linkProblem() }}>
        <Icon name="link" />
        <input
          ref={field}
          type="text"
          autofocus
          spellcheck={false}
          placeholder="Paste a YouTube link"
          value={link()}
          onInput={(e) => useLink(e.currentTarget.value)}
        />
        <Show
          when={link()}
          fallback={
            <button class="inline" onClick={pasteFromClipboard}>
              Paste
            </button>
          }
        >
          <button class="icon" title="Clear" onClick={reset}>
            <Icon name="close" />
          </button>
        </Show>
      </div>

      <Show when={linkProblem()}>
        <p class="hint problem">{linkProblem()}</p>
      </Show>

      <Show when={offer()}>
        {(text) => (
          <button class="offer" onClick={() => useLink(text())}>
            <Icon name="clipboard" />
            <span>Use the link on your clipboard</span>
            <span class="offer-link">{text().replace(/^https?:\/\/(www\.)?/, "")}</span>
          </button>
        )}
      </Show>

      <div class="scroll">
      <Show when={signedIn() && settingsLoaded() && !settings.account_note_seen}>
        <section class="card notice">
          <div class="grow">
            <strong>You are signed in to YouTube.</strong>
            <p class="muted">
              Downloading a lot while signed in can get an account flagged. If you download often, a second account
              is the safer choice. You can sign out in settings.
            </p>
          </div>
          <button onClick={() => update({ account_note_seen: true })}>Got it</button>
        </section>
      </Show>

      <Show when={setup() || setupError()}>
        <section class="card setup">
          <Show
            when={!setupError()}
            fallback={
              <>
                <div class="grow">
                  <strong>Setting up did not finish.</strong>
                  <p class="muted">{setupError()} Check your internet connection.</p>
                </div>
                <button class="primary" onClick={prepare}>
                  Try again
                </button>
              </>
            }
          >
            <div class="grow">
              <strong>Setting up…</strong>
              <p class="muted">
                Downloading {TOOL_NAMES[setup()!.tool] ?? setup()!.tool} · {formatSize(setup()!.received)}
                {setup()!.total ? ` of ${formatSize(setup()!.total)}` : ""}
              </p>
              <div class="bar">
                <div style={{ width: `${percent(setup()!.received, setup()!.total)}%` }} />
              </div>
            </div>
          </Show>
        </section>
      </Show>

      <Show when={preview()}>
        {(p) => (
          <section class="card preview">
            <div class="preview-row">
            <img class="thumb" src={thumbnail(p().id)} alt="" />
            <div class="info">
              <div class="title" classList={{ skeleton: !p().title }}>
                {p().title || " "}
              </div>
              <div class="muted">
                {joinDots(p().channel, formatClock(p().analysis?.duration)) || " "}
                <Show when={p().playlist}>
                  {" · "}
                  <a class="textlink" onClick={() => openPlaylist(p().playlist!)}>
                    Download the whole playlist
                  </a>
                </Show>
              </div>
              <div class="actions">
                <Switch>
                  <Match when={p().needsSignIn}>
                    <SignInNotice what="video" />
                  </Match>
                  <Match when={p().error}>
                    <span class="grow problem">{p().error}</span>
                    <button onClick={() => analyse(p().url)}>Try again</button>
                  </Match>
                  <Match when={p().analysis}>
                    <Show when={!settings.audio_only}>
                      <select
                        class="quality"
                        value={chosen()?.resolution ?? ""}
                        onChange={(e) => setResolution(Number(e.currentTarget.value))}
                      >
                        <For each={offers()}>{(o) => <option value={o.resolution}>{o.resolution}p</option>}</For>
                      </select>
                    </Show>
                    <span class="muted grow summary">{summary()}</span>
                    <button class="primary" onClick={startDownload} disabled={settings.audio_only && !audioOffer()}>
                      <Icon name="download" /> Download
                    </button>
                  </Match>
                  <Match when={true}>
                    <span class="spinner" />
                    <span class="muted grow">
                      {ready() ? "Finding the available qualities…" : "Waiting for setup to finish…"}
                    </span>
                  </Match>
                </Switch>
              </div>
              <Show when={p().analysis}>
                <div class="options-row">
                  <Toggles />
                  <a
                    class="textlink thumb-save"
                    classList={{ problem: p().thumb.state === "failed", busy: p().thumb.state === "saving" }}
                    title={
                      p().thumb.state === "saved"
                        ? "Shows the saved picture in its folder"
                        : p().thumb.state === "failed"
                          ? (p().thumb as { message: string }).message
                          : "Saves only the thumbnail picture as a JPG, without the video"
                    }
                    onClick={saveThumbnail}
                  >
                    {
                      {
                        idle: "Save thumbnail",
                        saving: "Saving…",
                        saved: "Saved · show in folder",
                        failed: "Could not save · try again",
                      }[p().thumb.state]
                    }
                  </a>
                </div>
              </Show>
            </div>
            </div>
            <EditorHelp />
          </section>
        )}
      </Show>

      <Show when={list()}>
        {(l) => (
          <section class="card playlist">
            <Switch>
              <Match when={l().needsSignIn}>
                <SignInNotice what="playlist" />
              </Match>
              <Match when={l().error}>
                <span class="grow problem">{l().error}</span>
                <button onClick={() => loadPlaylist(l().url)}>Try again</button>
              </Match>
              <Match when={l().data}>
                <div class="playlist-head">
                  <div class="grow">
                    <div class="title">{l().data!.title}</div>
                    <div class="muted">
                      {pickedCount()} of {l().data!.entries.length} videos selected ·{" "}
                      <a class="textlink" onClick={() => pickAll(pickedCount() === 0)}>
                        {pickedCount() === 0 ? "Select all" : "Select none"}
                      </a>
                    </div>
                  </div>
                  <Show when={!settings.audio_only}>
                    <select
                      class="quality"
                      value={listQuality()}
                      onChange={(e) => setListQuality(Number(e.currentTarget.value))}
                      title="A video that does not have this quality gets its own highest"
                    >
                      <For each={PLAYLIST_QUALITIES}>{(q) => <option value={q}>{q ? `${q}p` : "Best"}</option>}</For>
                    </select>
                  </Show>
                  <button class="primary" onClick={startPlaylist} disabled={pickedCount() === 0}>
                    <Icon name="download" /> Download {pickedCount()}
                  </button>
                </div>
                <div class="options-row">
                  <Toggles />
                  <Show when={pickedCount() > 0}>
                    <a
                      class="textlink thumb-save"
                      classList={{
                        busy: listThumbs().state === "saving",
                        problem: listThumbs().state === "saved" && !(listThumbs() as { saved: number }).saved,
                      }}
                      title={
                        listThumbs().state === "saved"
                          ? (listThumbs() as { message: string }).message || "Shows the saved pictures in their folder"
                          : "Saves only the thumbnail pictures of the selected videos as JPGs, without the videos"
                      }
                      onClick={saveListThumbnails}
                    >
                      {listThumbsLabel()}
                    </a>
                  </Show>
                </div>
                <EditorHelp />
                <div class="entries">
                  <For each={l().data!.entries}>
                    {(e, i) => (
                      <label class="entry">
                        <input type="checkbox" checked={!!l().picked[e.id]} onChange={() => togglePick(e.id)} />
                        <span class="muted num">{i() + 1}</span>
                        <span class="grow ellipsis">{e.title}</span>
                        <span class="muted">{formatClock(e.duration)}</span>
                      </label>
                    )}
                  </For>
                </div>
              </Match>
              <Match when={true}>
                <span class="spinner" />
                <span class="muted grow">{ready() ? "Reading the playlist…" : "Waiting for setup to finish…"}</span>
              </Match>
            </Switch>
          </section>
        )}
      </Show>

      <Show when={failed().length > 1 || finished().length > 1}>
        <div class="queue-tools">
          <Show when={failed().length > 1}>
            <span class="problem">{failed().length} downloads failed</span>
            <a class="textlink" onClick={() => failed().forEach((j) => run(j.key))}>
              Try them again
            </a>
          </Show>
          <span class="grow" />
          <Show when={finished().length > 1}>
            <a class="textlink" onClick={() => setJobs((all) => all.filter((j) => j.state !== "done" && j.state !== "cancelled"))}>
              Clear finished
            </a>
          </Show>
        </div>
      </Show>

      <section class="queue">
        <Show
          when={jobs.length}
          fallback={
            <Show when={!preview() && !list() && !setup() && !setupError()}>
              <p class="empty">Your downloads will appear here.</p>
            </Show>
          }
        >
          <For each={jobs}>
            {(job) => {
              const active = () => ACTIVE.includes(job.state);
              return (
                <article class="job" classList={{ [job.state]: true }}>
                  <img class="thumb small" src={thumbnail(job.request.id)} alt="" />
                  <div class="info">
                    <div class="title">{job.title}</div>
                    <div class="muted status">
                      <span class="chip">{job.label}</span>
                      <Switch>
                        <Match when={job.state === "queued"}>Waiting…</Match>
                        <Match when={job.state === "preparing"}>Finding the available qualities…</Match>
                        <Match when={job.state === "downloading"}>
                          {joinDots(
                            job.total
                              ? `${formatSize(job.downloaded)} of ${formatSize(job.total)}`
                              : formatSize(job.downloaded),
                            job.speed ? `${formatSize(job.speed)}/s` : "",
                            job.eta ? `${formatClock(job.eta)} left` : "",
                          )}
                        </Match>
                        <Match when={job.state === "merging"}>Finishing…</Match>
                        <Match when={job.state === "converting"}>
                          Converting for editors… {Math.round((job.fraction ?? 0) * 100)}%
                        </Match>
                        <Match when={job.state === "done"}>{joinDots("Done", job.detail, formatSize(job.size))}</Match>
                        <Match when={job.state === "cancelled"}>Cancelled</Match>
                        <Match when={job.state === "failed"}>
                          <span class="problem">{job.error}</span>
                        </Match>
                      </Switch>
                    </div>
                    <Show when={active()}>
                      <div
                        class="bar"
                        classList={{
                          busy: job.state !== "converting" && (job.state !== "downloading" || !job.total),
                        }}
                      >
                        <div
                          style={{
                            width: `${job.state === "converting" ? (job.fraction ?? 0) * 100 : percent(job.downloaded, job.total)}%`,
                          }}
                        />
                      </div>
                    </Show>
                  </div>
                  <div class="buttons">
                    <Switch>
                      <Match when={active()}>
                        <button class="icon" title="Cancel" onClick={() => api.cancel(job.key)}>
                          <Icon name="close" />
                        </button>
                      </Match>
                      <Match when={job.state === "done"}>
                        <button class="icon" title="Play" onClick={() => api.openFile(job.path!)}>
                          <Icon name="play" />
                        </button>
                        <button class="icon" title="Show in folder" onClick={() => api.showFile(job.path!)}>
                          <Icon name="folder" />
                        </button>
                        <button class="icon" title="Remove from list" onClick={() => removeJob(job.key)}>
                          <Icon name="close" />
                        </button>
                      </Match>
                      <Match when={true}>
                        <Show when={job.state === "failed" && job.needsSignIn}>
                          <button class="inline" onClick={() => api.signIn()}>
                            Sign in
                          </button>
                        </Show>
                        <button class="icon" title="Try again" onClick={() => run(job.key)}>
                          <Icon name="retry" />
                        </button>
                        <button class="icon" title="Remove from list" onClick={() => removeJob(job.key)}>
                          <Icon name="close" />
                        </button>
                      </Match>
                    </Switch>
                  </div>
                </article>
              );
            }}
          </For>
        </Show>
      </section>
      </div>

      <Show when={showSettings()}>
        <SettingsPanel
          settings={settings}
          update={update}
          signedIn={signedIn()}
          account={account()}
          onClose={() => setShowSettings(false)}
        />
      </Show>
    </main>
  );
}
