import { useEffect, useState } from "preact/hooks";
import { api, Feature, FileManager } from "./api";
import { useStore } from "./store";

/** Turns the integration with each file manager on and off. */
export function Settings() {
  const [managers, setManagers] = useState<FileManager[] | null>(null);
  const [busy, setBusy] = useState(false);
  const { setError } = useStore.getState();
  const load = () => api.fileManagers().then(setManagers, setError);
  useEffect(() => void load(), []);

  const toggle = async (id: string, feature: Feature, on: boolean) => {
    setBusy(true);
    try {
      await api.setFileManager(id, feature, on);
      setError(null);
    } catch (e) {
      setError(String(e));
    }
    // Reload after a failure too, so the box shows what is really installed.
    await load();
    setBusy(false);
  };

  if (!managers) return <div class="view" />;
  const found = managers.filter((m) => m.found);
  const missing = managers.filter((m) => !m.found);
  return (
    <div class="view settings">
      <h1>Paste from your file manager</h1>
      <p class="muted">
        Copy or cut files as usual. With Ctrl+V on, pasting them adds a job here. If m4ssc0py can't
        take the job, the file manager pastes as it always did.
      </p>
      <ul>
        {found.map((m) => (
          <li key={m.id}>
            <div class="row">
              <strong>{m.name}</strong>
              {(["takeover", "menu"] as const).map((feature) => (
                <label key={feature} title={m[feature].blocked ?? undefined}>
                  <input
                    type="checkbox"
                    checked={m[feature].on}
                    disabled={busy || m[feature].blocked !== null}
                    aria-label={`${feature === "menu" ? "Menu entry" : "Ctrl+V"} in ${m.name}`}
                    onChange={(e) => toggle(m.id, feature, e.currentTarget.checked)}
                  />
                  {feature === "menu" ? "Menu entry" : "Ctrl+V"}
                </label>
              ))}
            </div>
            {m.takeover.blocked && <p class="ask">{m.takeover.blocked}</p>}
            <p class="muted">{m.note}</p>
          </li>
        ))}
      </ul>
      {!found.length && <p class="muted">No supported file manager was found on this computer.</p>}
      {missing.length > 0 && found.length > 0 && (
        <p class="muted">Also supported: {missing.map((m) => m.name).join(", ")}.</p>
      )}
    </div>
  );
}
