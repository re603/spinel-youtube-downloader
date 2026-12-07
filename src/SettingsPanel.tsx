import { createResource, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { api, type Account, type Settings } from "./api";
import { Icon } from "./icons";

type Props = {
  settings: Settings;
  update: (patch: Partial<Settings>) => void;
  signedIn: boolean;
  account: Account | null;
  onClose: () => void;
};

function Choice<T extends string>(props: {
  value: T;
  options: { value: T; label: string }[];
  onChange: (value: T) => void;
}) {
  return (
    <div class="segmented">
      <For each={props.options}>
        {(o) => (
          <button classList={{ on: props.value === o.value }} onClick={() => props.onChange(o.value)}>
            {o.label}
          </button>
        )}
      </For>
    </div>
  );
}

export function SettingsPanel(props: Props) {
  const [folder, { refetch }] = createResource(() => api.downloadDir());

  const [versions, { refetch: refetchVersions }] = createResource(() => api.toolVersions().catch(() => null));
  const [updateState, setUpdateState] = createSignal<"idle" | "checking" | "current" | "updated" | "failed">("idle");

  async function checkForUpdates() {
    setUpdateState("checking");
    try {
      const updated = await api.updateEngine(true);
      setUpdateState(updated ? "updated" : "current");
      if (updated) refetchVersions();
    } catch {
      setUpdateState("failed");
    }
  }

  async function changeFolder() {
    const picked = await api.pickFolder();
    if (!picked) return;
    props.update({ download_dir: picked });
    refetch();
  }

  onMount(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && props.onClose();
    window.addEventListener("keydown", onKey);
    onCleanup(() => window.removeEventListener("keydown", onKey));
  });

  return (
    <div class="overlay" onClick={(e) => e.target === e.currentTarget && props.onClose()}>
      <section class="sheet">
        <header>
          <h2>Settings</h2>
          <button class="icon" title="Close" onClick={props.onClose}>
            <Icon name="close" />
          </button>
        </header>

        <div class="setting">
          <div class="grow">
            <div class="name">Download folder</div>
            <div class="muted ellipsis">{folder() ?? ""}</div>
          </div>
          <button onClick={changeFolder}>Change…</button>
        </div>

        <div class="setting">
          <div class="grow">
            <div class="name">Quality selected at first</div>
            <div class="muted">For each new link</div>
          </div>
          <Choice
            value={props.settings.default_resolution}
            options={[
              { value: "highest", label: "Highest" },
              { value: "last", label: "Same as last time" },
            ]}
            onChange={(v) => props.update({ default_resolution: v })}
          />
        </div>

        <div class="setting">
          <div class="grow">
            <div class="name">Audio-only format</div>
            <div class="muted">Original is YouTube's own audio, untouched: the best quality</div>
          </div>
          <Choice
            value={props.settings.audio_format}
            options={[
              { value: "original", label: "Original" },
              { value: "mp3", label: "MP3" },
              { value: "wav", label: "WAV" },
            ]}
            onChange={(v) => props.update({ audio_format: v })}
          />
        </div>

        <div class="setting">
          <div class="grow">
            <div class="name">Editor-friendly video</div>
            <div class="muted">
              Used when Editor-friendly is on and a conversion is needed. H.264 suits almost everything; ProRes files
              are very large (about 1 GB per minute at 1080p)
            </div>
          </div>
          <Choice
            value={props.settings.prores ? "prores" : "h264"}
            options={[
              { value: "h264", label: "H.264" },
              { value: "prores", label: "ProRes" },
            ]}
            onChange={(v) => props.update({ prores: v === "prores" })}
          />
        </div>

        <label class="setting">
          <div class="grow">
            <div class="name">Allow HDR video</div>
            <div class="muted">HDR looks washed out on screens that are not HDR</div>
          </div>
          <input
            type="checkbox"
            class="switch"
            checked={props.settings.hdr}
            onChange={(e) => props.update({ hdr: e.currentTarget.checked })}
          />
        </label>

        <div class="setting">
          <Show when={props.signedIn && props.account?.photo}>
            <img class="avatar large" src={props.account!.photo} alt="" referrerpolicy="no-referrer" />
          </Show>
          <div class="grow">
            <div class="name">
              <Show when={props.signedIn && props.account?.name} fallback="YouTube account">
                {props.account!.name}
              </Show>
            </div>
            <Show when={props.signedIn && props.account?.email}>
              <div class="muted ellipsis selectable">{props.account!.email}</div>
            </Show>
            <div class="muted">
              <Show
                when={props.signedIn}
                fallback="Not signed in. Needed only for videos YouTube will not show otherwise."
              >
                Signed in to YouTube. Heavy downloading can get an account flagged; a second account is safer.
              </Show>
            </div>
          </div>
          <Show when={props.signedIn} fallback={<button onClick={() => api.signIn()}>Sign in</button>}>
            <button onClick={() => api.signOut()}>Sign out</button>
          </Show>
        </div>

        <div class="setting">
          <div class="grow">
            <div class="name">Download engine</div>
            <div class="muted">
              <Show when={versions()} fallback={"\u00a0"}>
                {(v) => (
                  <>
                    yt-dlp {v().ytdlp} · ffmpeg {v().ffmpeg} · Deno {v().runtime}
                  </>
                )}
              </Show>
              <Show when={updateState() !== "idle"}>
                {" · "}
                {
                  {
                    checking: "Checking…",
                    current: "Up to date",
                    updated: "Updated just now",
                    failed: "Could not check. Is the internet connection working?",
                    idle: "",
                  }[updateState()]
                }
              </Show>
            </div>
          </div>
          <button onClick={checkForUpdates} disabled={updateState() === "checking"}>
            Check for updates
          </button>
        </div>
      </section>
    </div>
  );
}
