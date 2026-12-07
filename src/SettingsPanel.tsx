import { createResource, For, onCleanup, onMount, Show } from "solid-js";
import { api, type Settings } from "./api";
import { Icon } from "./icons";

type Props = {
  settings: Settings;
  update: (patch: Partial<Settings>) => void;
  signedIn: boolean;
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
            <div class="muted">ProRes files are very large (about 1 GB per minute at 1080p)</div>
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
          <div class="grow">
            <div class="name">YouTube account</div>
            <div class="muted">
              <Show
                when={props.signedIn}
                fallback="Not signed in. Needed only for videos YouTube will not show otherwise."
              >
                Signed in. Downloading a lot while signed in can get an account flagged; a second account is safer.
              </Show>
            </div>
          </div>
          <Show when={props.signedIn} fallback={<button onClick={() => api.signIn()}>Sign in</button>}>
            <button onClick={() => api.signOut()}>Sign out</button>
          </Show>
        </div>
      </section>
    </div>
  );
}
