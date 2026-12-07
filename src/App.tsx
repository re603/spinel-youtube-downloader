import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./app.css";

type Format = {
  id: string;
  ext: string;
  vcodec: string;
  acodec: string;
  height: number | null;
  fps: number | null;
  tbr: number | null;
  dynamic_range: string | null;
  protocol: string;
  note: string;
};
type Analysis = { title: string; duration: number | null; elapsed_ms: number; formats: Format[] };
type YtError = { kind: "sign_in_required" } | { kind: "other"; message: string };
type Setup = { tool: string; received: number; total: number | null };

// Temporary engine-check screen. The real interface replaces it in milestone 2.
export default function App() {
  const [setup, setSetup] = createSignal<Setup | null>(null);
  const [ready, setReady] = createSignal(false);
  const [signedIn, setSignedIn] = createSignal(false);
  const [url, setUrl] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [result, setResult] = createSignal<Analysis | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [needSignIn, setNeedSignIn] = createSignal(false);

  onMount(async () => {
    const offSetup = await listen<Setup>("setup-progress", (e) => setSetup(e.payload));
    const offAuth = await listen<boolean>("auth-changed", (e) => {
      setSignedIn(e.payload);
      if (e.payload) setNeedSignIn(false);
    });
    onCleanup(() => {
      offSetup();
      offAuth();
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

  async function analyze() {
    if (!url().trim() || busy()) return;
    setBusy(true);
    setError(null);
    setResult(null);
    setNeedSignIn(false);
    try {
      setResult(await invoke<Analysis>("analyze", { url: url().trim() }));
    } catch (e) {
      const err = e as YtError;
      if (err.kind === "sign_in_required") setNeedSignIn(true);
      else setError(err.kind === "other" ? err.message : String(e));
    }
    setBusy(false);
  }

  const percent = () => {
    const s = setup();
    return s && s.total ? Math.round((s.received / s.total) * 100) : 0;
  };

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
        <section class="card">
          <div>Setting up… {setup()!.tool}</div>
          <progress max="100" value={percent()} />
        </section>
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
            <div class="muted">
              {r().formats.length} formats · analysed in {(r().elapsed_ms / 1000).toFixed(1)} s
            </div>
            <table>
              <thead>
                <tr>
                  <th>id</th>
                  <th>ext</th>
                  <th>video</th>
                  <th>audio</th>
                  <th>height</th>
                  <th>fps</th>
                  <th>kbps</th>
                  <th>range</th>
                  <th>protocol</th>
                </tr>
              </thead>
              <tbody>
                <For each={r().formats}>
                  {(f) => (
                    <tr>
                      <td>{f.id}</td>
                      <td>{f.ext}</td>
                      <td>{f.vcodec}</td>
                      <td>{f.acodec}</td>
                      <td>{f.height ?? ""}</td>
                      <td>{f.fps ?? ""}</td>
                      <td>{f.tbr ? Math.round(f.tbr) : ""}</td>
                      <td>{f.dynamic_range ?? ""}</td>
                      <td>{f.protocol}</td>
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
