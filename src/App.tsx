import { createSignal, onMount } from "solid-js";
import { getName, getVersion } from "@tauri-apps/api/app";
import "./app.css";

export default function App() {
  const [name, setName] = createSignal("");
  const [version, setVersion] = createSignal("");

  onMount(async () => {
    setName(await getName());
    setVersion(await getVersion());
  });

  return (
    <main class="shell">
      <h1>{name()}</h1>
      <p class="muted">Version {version()}</p>
    </main>
  );
}
