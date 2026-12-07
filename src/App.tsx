import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./app.css";

type Choice = {
  resolution: number;
  video_id: string;
  audio_id: string | null;
  vcodec: string;
  acodec: string | null;
  fps: number;
  hdr: boolean;
  container: string;
  size: number | null;
  needs_conversion: boolean;
};
type Analysis = {
  id: string;
  title: string;
  duration: number | null;
  elapsed_ms: number;
  choices: Choice[];
};
type Progress = {
  id: string;
  stage: "downloading" | "merging";
  downloaded: number;
  total: number | null;
  speed: number | null;
  eta: number | null;
};
type YtError = { kind: "sign_in_required" } | { kind: "other"; message: string };
type Setup = { tool: string; received: number; total: number | null };

const mb = (bytes: number | null) => (bytes == null ? "?" : (bytes / 1048576).toFixed(1) + " MB");

// Temporary engine-check screen. The real interface replaces it in milestone 2.
export default function App() {
  const [setup, setSetup] = createSignal<Setup | null>(null);
  const [ready, setReady] = createSignal(false);
  const [signedIn, setSignedIn] = createSignal(false);
  const [url, setUrl] = createSignal("");
  const [editor, setEditor] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [result, setResult] = createSignal<Analysis | null>(null);
  const [resolution, setResolution] = createSignal<number | null>(null);
  const [progress, setProgress] = createSignal<Progress | null>(null);
  const [downloading, setDownloading] = createSignal(false);
  const [saved, setSaved] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [needSignIn, setNeedSignIn] = createSignal(false);

  onMount(async () => {
    const offSetup = await listen<Setup>("setup-progress", (e) => setSetup(e.payload));
    const offAuth = await listen<boolean>("auth-changed", (e) => {
      setSignedIn(e.payload);
      if (e.payload) setNeedSignIn(false);
    });
    const offProgress = await listen<Progress>("download-progress", (e) => setProgress(e.payload));
    onCleanup(() => {
      offSetup();
      offAuth();
      offProgress();
    });
    setSignedIn(await invoke<boolean>("signed_in"));
    try {
      await invoke("ensure_tools");
      setReady(true);
    } catch (e) {
      setError(String(e));
    }
    setSetup(null);
  });

  function fail(e: unknown) {
    const err = e as YtError;
    if (err.kind === "sign_in_required") setNeedSignIn(true);
    else setError(err.kind === "other" ? err.message : String(e));
  }

  async function analyze() {
    if (!url().trim() || busy()) return;
    setBusy(true);
    setError(null);
    setResult(null);
    setSaved(null);
    setProgress(null);
    setNeedSignIn(false);
    try {
      const r = await invoke<Analysis>("analyze", { url: url().trim(), editor: editor(), hdr: false });
      setResult(r);
      setResolution(r.choices[0]?.resolution ?? null);
    } catch (e) {
      fail(e);
    }
    setBusy(false);
  }

  async function download() {
    const r = result();
    if (!r || downloading()) return;
    setDownloading(true);
    setError(null);
    setSaved(null);
    setProgress(null);
    try {
      const done = await invoke<{ path: string }>("download", {
        id: r.id,
        resolution: resolution(),
        editor: editor(),
        hdr: false,
      });
      setSaved(done.path);
    } catch (e) {
      fail(e);
    }
    setDownloading(false);
  }

  const percent = (done: number, total: number | null) =>
    total ? Math.min(100, Math.round((done / total) * 100)) : 0;

  return (
    <main class="shell">
      <header>
        <span class="tag">Engine check</span>
        <span class="spacer" />
        <Show
          when={signedIn()}
          fallback={<button onClick={() => invoke("sign_in")}>Sign in to YouTube</button>}
        >
          <span class="muted">Signed in</span>
          <button onClick={() => invoke("sign_out")}>Sign out</button>
        </Show>
      </header>

      <Show when={setup()}>
        {(s) => (
          <section class="card">
            <div>
              Setting up… {s().tool} ({mb(s().received)} of {mb(s().total)})
            </div>
            <progress max="100" value={percent(s().received, s().total)} />
          </section>
        )}
      </Show>

      <form
        class="row"
        onSubmit={(e) => {
          e.preventDefault();
          analyze();
        }}
      >
        <input
          type="text"
          placeholder="Paste a YouTube link"
          value={url()}
          onInput={(e) => setUrl(e.currentTarget.value)}
          spellcheck={false}
        />
        <label class="check">
          <input type="checkbox" checked={editor()} onChange={(e) => setEditor(e.currentTarget.checked)} />
          Editor-friendly
        </label>
        <button class="primary" type="submit" disabled={!ready() || busy()}>
          {busy() ? "Analysing…" : "Analyse"}
        </button>
      </form>

      <Show when={needSignIn()}>
        <section class="card notice">
          <div>YouTube wants you to sign in before it will show this video.</div>
          <button class="primary" onClick={() => invoke("sign_in")}>
            Sign in to YouTube
          </button>
        </section>
      </Show>

      <Show when={error()}>
        <section class="card error">{error()}</section>
      </Show>

      <Show when={result()}>
        {(r) => (
          <section class="card result">
            <div class="title">{r().title}</div>
            <div class="muted">analysed in {(r().elapsed_ms / 1000).toFixed(1)} s</div>
            <div class="row gap-top">
              <select
                value={resolution() ?? ""}
                onChange={(e) => setResolution(Number(e.currentTarget.value))}
              >
                <For each={r().choices}>{(c) => <option value={c.resolution}>{c.resolution}p</option>}</For>
              </select>
              <button class="primary" onClick={download} disabled={downloading()}>
                {downloading() ? "Downloading…" : "Download"}
              </button>
            </div>
            <Show when={progress()}>
              {(p) => (
                <div class="gap-top">
                  <div class="muted">
                    {p().stage === "merging" ? "Merging…" : "Downloading…"} {mb(p().downloaded)} of{" "}
                    {mb(p().total)}
                    {p().speed ? ` · ${mb(p().speed)}/s` : ""}
                  </div>
                  <progress max="100" value={percent(p().downloaded, p().total)} />
                </div>
              )}
            </Show>
            <Show when={saved()}>
              <div class="gap-top">Saved: {saved()}</div>
            </Show>
            <table>
              <thead>
                <tr>
                  <th>resolution</th>
                  <th>fps</th>
                  <th>video</th>
                  <th>audio</th>
                  <th>file</th>
                  <th>size</th>
                  <th>convert</th>
                </tr>
              </thead>
              <tbody>
                <For each={r().choices}>
                  {(c) => (
                    <tr>
                      <td>{c.resolution}p</td>
                      <td>{c.fps}</td>
                      <td>
                        {c.vcodec} ({c.video_id}){c.hdr ? " HDR" : ""}
                      </td>
                      <td>
                        {c.acodec} ({c.audio_id})
                      </td>
                      <td>{c.container}</td>
                      <td>{mb(c.size)}</td>
                      <td>{c.needs_conversion ? "yes" : ""}</td>
                    </tr>
                  )}
                </For>
              </tbody>
            </table>
          </section>
        )}
      </Show>
    </main>
  );
}
