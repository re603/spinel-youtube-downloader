import { createSignal, For, Match, onCleanup, onMount, Show, Switch } from "solid-js";
import { createStore } from "solid-js/store";
import { getName } from "@tauri-apps/api/app";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { readText } from "@tauri-apps/plugin-clipboard-manager";
import {
  api,
  asYtError,
  describe,
  formatClock,
  formatSize,
  thumbnail,
  videoId,
  type Analysis,
  type Choice,
  type SetupProgress,
} from "./api";
import { Icon } from "./icons";
import "./app.css";

type Preview = {
  url: string;
  id: string;
  title: string;
  channel: string;
  analysis: Analysis | null;
  error: string | null;
  needsSignIn: boolean;
};

type Job = {
  key: string;
  id: string;
  title: string;
  choice: Choice;
  state: "queued" | "downloading" | "merging" | "done" | "failed" | "cancelled";
  downloaded: number;
  speed: number | null;
  eta: number | null;
  path: string | null;
  error: string | null;
};

const TOOL_NAMES: Record<string, string> = {
  ffmpeg: "the video tools",
  "yt-dlp": "the download engine",
  "JavaScript runtime": "the script runtime",
};

export default function App() {
  const [appName, setAppName] = createSignal("");
  const [setup, setSetup] = createSignal<SetupProgress | null>(null);
  const [setupError, setSetupError] = createSignal<string | null>(null);
  const [ready, setReady] = createSignal(false);
  const [signedIn, setSignedIn] = createSignal(false);
  const [link, setLink] = createSignal("");
  const [linkProblem, setLinkProblem] = createSignal<string | null>(null);
  const [offer, setOffer] = createSignal<string | null>(null);
  const [preview, setPreview] = createSignal<Preview | null>(null);
  const [resolution, setResolution] = createSignal<number | null>(null);
  const [jobs, setJobs] = createStore<Job[]>([]);
  let field!: HTMLInputElement;
  let seenClipboard = "";
  let jobCounter = 0;

  const patchPreview = (url: string, patch: Partial<Preview>) =>
    setPreview((p) => (p && p.url === url ? { ...p, ...patch } : p));

  async function prepare() {
    setSetupError(null);
    try {
      await api.ensureTools();
      setReady(true);
      const p = preview();
      if (p && !p.analysis) analyse(p.url);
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
      return; // clipboard holds something other than text
    }
    if (!text || text === seenClipboard) return;
    seenClipboard = text;
    setOffer(videoId(text) && text !== link().trim() ? text : null);
  }

  onMount(async () => {
    const off = [
      await api.onSetup(setSetup),
      await api.onAuth((yes) => {
        setSignedIn(yes);
        const p = preview();
        if (yes && p?.needsSignIn) analyse(p.url);
      }),
      await api.onProgress((p) => {
        setJobs(
          (j) => j.key === p.job && (j.state === "queued" || j.state === "downloading" || j.state === "merging"),
          { state: p.stage, downloaded: p.downloaded, speed: p.speed, eta: p.eta },
        );
      }),
      await getCurrentWindow().onFocusChanged(({ payload: focused }) => {
        if (focused) checkClipboard();
      }),
    ];
    onCleanup(() => off.forEach((f) => f()));
    getName().then(setAppName);
    api.signedIn().then(setSignedIn);
    checkClipboard();
    prepare();
  });

  function useLink(text: string) {
    setLink(text);
    setOffer(null);
    const trimmed = text.trim();
    if (!trimmed) {
      setLinkProblem(null);
      setPreview(null);
      return;
    }
    const id = videoId(trimmed);
    if (!id) {
      setPreview(null);
      setLinkProblem(
        /[?&]list=|\/playlist/.test(trimmed)
          ? "Playlist links are not supported yet. Paste the link of a single video."
          : /^https?:\/\/|\w\.\w/.test(trimmed)
            ? "This does not look like a YouTube video link."
            : null,
      );
      return;
    }
    setLinkProblem(null);
    if (preview()?.url === trimmed) return;
    setPreview({ url: trimmed, id, title: "", channel: "", analysis: null, error: null, needsSignIn: false });
    api
      .quickInfo(trimmed)
      .then((q) => patchPreview(trimmed, { title: q.title, channel: q.channel }))
      .catch(() => {});
    if (ready()) analyse(trimmed);
  }

  async function analyse(url: string) {
    patchPreview(url, { error: null, needsSignIn: false });
    try {
      const analysis = await api.analyze(url);
      if (preview()?.url !== url) return;
      patchPreview(url, { analysis, title: analysis.title, channel: analysis.channel });
      setResolution(analysis.choices[0]?.resolution ?? null);
    } catch (e) {
      const err = asYtError(e);
      if (err.kind === "sign_in_required") patchPreview(url, { needsSignIn: true });
      else if (err.kind === "other") patchPreview(url, { error: err.message });
    }
  }

  const chosen = () => preview()?.analysis?.choices.find((c) => c.resolution === resolution()) ?? null;

  function startDownload() {
    const p = preview();
    const choice = chosen();
    if (!p?.analysis || !choice) return;
    const job: Job = {
      key: `job-${++jobCounter}`,
      id: p.analysis.id,
      title: p.analysis.title,
      choice,
      state: "queued",
      downloaded: 0,
      speed: null,
      eta: null,
      path: null,
      error: null,
    };
    setJobs((list) => [job, ...list]);
    run(job.key);
    setPreview(null);
    setLink("");
    field.focus();
  }

  async function run(key: string) {
    const job = jobs.find((j) => j.key === key);
    if (!job) return;
    setJobs((j) => j.key === key, { state: "queued", downloaded: 0, speed: null, eta: null, error: null });
    try {
      const done = await api.download(key, job.id, job.choice.resolution);
      setJobs((j) => j.key === key, { state: "done", path: done.path, speed: null, eta: null });
    } catch (e) {
      const err = asYtError(e);
      if (err.kind === "cancelled") setJobs((j) => j.key === key, { state: "cancelled" });
      else
        setJobs((j) => j.key === key, {
          state: "failed",
          error:
            err.kind === "sign_in_required"
              ? "YouTube asked for sign-in. Sign in, then try again."
              : err.message,
        });
    }
  }

  const removeJob = (key: string) => setJobs((list) => list.filter((j) => j.key !== key));

  async function pasteFromClipboard() {
    try {
      useLink((await readText()).trim());
    } catch {
      /* nothing to paste */
    }
    field.focus();
  }

  const percent = (done: number, total: number | null) =>
    total ? Math.min(100, (done / total) * 100) : 0;

  return (
    <main class="shell">
      <header class="top">
        <h1>{appName()}</h1>
        <Show
          when={signedIn()}
          fallback={
            <button class="ghost" onClick={() => api.signIn()}>
              Sign in
            </button>
          }
        >
          <span class="account">
            <span class="dot" /> Signed in
            <button class="ghost" onClick={() => api.signOut()}>
              Sign out
            </button>
          </span>
        </Show>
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
          <button class="icon" title="Clear" onClick={() => (useLink(""), field.focus())}>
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

      <Show when={setup() || setupError()}>
        <section class="card setup">
          <Show
            when={!setupError()}
            fallback={
              <>
                <div>
                  <strong>Setting up did not finish.</strong>
                  <p class="muted">{setupError()}</p>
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
            <img class="thumb" src={thumbnail(p().id)} alt="" />
            <div class="info">
              <div class="title" classList={{ skeleton: !p().title }}>
                {p().title || " "}
              </div>
              <div class="muted">
                {[p().channel, formatClock(p().analysis?.duration)].filter(Boolean).join(" · ") || " "}
              </div>
              <div class="actions">
                <Switch>
                  <Match when={p().needsSignIn}>
                    <span class="grow">YouTube wants you to sign in before it will show this video.</span>
                    <button class="primary" onClick={() => api.signIn()}>
                      Sign in to YouTube
                    </button>
                  </Match>
                  <Match when={p().error}>
                    <span class="grow problem">{p().error}</span>
                    <button onClick={() => analyse(p().url)}>Try again</button>
                  </Match>
                  <Match when={p().analysis}>
                    <select
                      class="quality"
                      value={resolution() ?? ""}
                      onChange={(e) => setResolution(Number(e.currentTarget.value))}
                    >
                      <For each={p().analysis!.choices}>
                        {(c) => <option value={c.resolution}>{c.resolution}p</option>}
                      </For>
                    </select>
                    <span class="muted grow">{chosen() ? describe(chosen()!) : ""}</span>
                    <button class="primary" onClick={startDownload}>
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
            </div>
          </section>
        )}
      </Show>

      <section class="queue">
        <Show
          when={jobs.length}
          fallback={
            <Show when={!preview() && !setup() && !setupError()}>
              <p class="empty">Your downloads will appear here.</p>
            </Show>
          }
        >
          <For each={jobs}>
            {(job) => {
              const active = () => job.state === "queued" || job.state === "downloading" || job.state === "merging";
              return (
                <article class="job" classList={{ [job.state]: true }}>
                  <img class="thumb small" src={thumbnail(job.id)} alt="" />
                  <div class="info">
                    <div class="title">{job.title}</div>
                    <div class="muted status">
                      <span class="chip">{job.choice.resolution}p</span>
                      <Switch>
                        <Match when={job.state === "queued"}>Waiting for a free slot…</Match>
                        <Match when={job.state === "downloading"}>
                          {formatSize(job.downloaded)} of {formatSize(job.choice.size)}
                          {job.speed ? ` · ${formatSize(job.speed)}/s` : ""}
                          {job.eta ? ` · ${formatClock(job.eta)} left` : ""}
                        </Match>
                        <Match when={job.state === "merging"}>Finishing…</Match>
                        <Match when={job.state === "done"}>Done · {describe(job.choice)}</Match>
                        <Match when={job.state === "cancelled"}>Cancelled</Match>
                        <Match when={job.state === "failed"}>
                          <span class="problem">{job.error}</span>
                        </Match>
                      </Switch>
                    </div>
                    <Show when={active()}>
                      <div class="bar" classList={{ busy: job.state !== "downloading" }}>
                        <div style={{ width: `${percent(job.downloaded, job.choice.size)}%` }} />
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
    </main>
  );
}
