import { For, Show, createSignal, onSettled } from "solid-js";
import type { JSX } from "@solidjs/web";
import { open, save } from "@tauri-apps/plugin-dialog";
import { commands, LaunchSession, LinuxToolInstallation, ManagedShortcut, RuntimeInstallation, SteamClientStatus } from "../../../../../bindings";
import PageGroup from "../../Components/PageGroup";

export default function RuntimeSettings(): JSX.Element {
  const [runtimes, setRuntimes] = createSignal<RuntimeInstallation[]>([]);
  const [tools, setTools] = createSignal<LinuxToolInstallation[]>([]);
  const [shortcuts, setShortcuts] = createSignal<ManagedShortcut[]>([]);
  const [sessions, setSessions] = createSignal<LaunchSession[]>([]);
  const [steamStatuses, setSteamStatuses] = createSignal<[string, SteamClientStatus][]>([]);
  const [recentLog, setRecentLog] = createSignal<string | null>(null);
  const [diagnosticCommand, setDiagnosticCommand] = createSignal<string | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [helperMessage, setHelperMessage] = createSignal<string | null>(null);

  async function refresh() {
    setLoading(true);
    const [foundRuntimes, foundTools, foundShortcuts, foundSessions, foundSteamStatuses] = await Promise.all([
      commands.discoverRuntimeInstallations(),
      commands.discoverLinuxTools(),
      commands.listManagedSteamShortcuts(),
      commands.listLaunchSessions(),
      commands.getSteamClientStatus(),
    ]);
    setRuntimes(foundRuntimes);
    setTools(foundTools);
    setShortcuts(foundShortcuts);
    setSessions(foundSessions.slice(-10).reverse());
    setSteamStatuses(foundSteamStatuses);
    setLoading(false);
  }

  async function importProton() {
    const selected = await open({ directory: true, multiple: false });
    if (!selected || Array.isArray(selected)) return;
    const result = await commands.importProtonRuntime(selected);
    setHelperMessage(result.status === "ok" ? `Imported ${result.data.name}` : result.error);
    if (result.status === "ok") await refresh();
  }

  async function downloadProton() {
    setHelperMessage("Downloading the latest GE-Proton release…");
    const result = await commands.downloadLatestProton();
    setHelperMessage(result.status === "ok" ? `Installed ${result.data.name}` : result.error);
    if (result.status === "ok") await refresh();
  }

  onSettled(refresh);

  async function loadRecentLog() {
    const result = await commands.readRecentLog();
    setRecentLog(result.status === "ok" ? result.data : result.error);
  }

  async function loadDiagnostic(gameId: string) {
    const result = await commands.prepareGameLaunchDiagnostics(gameId);
    setDiagnosticCommand(result.status === "ok" ? result.data.join(" ") : result.error);
  }

  async function exportHistory() {
    const path = await save({
      defaultPath: "fit-launcher-launch-history.json",
      filters: [{ name: "JSON", extensions: ["json"] }],
    });
    if (path) await commands.exportLaunchSessions(path);
  }

  async function removeShortcut(gameId: string) {
    const result = await commands.removeManagedSteamShortcut(gameId);
    if (result.status === "ok" && result.data) {
      await refresh();
    }
  }

  async function openWineHelper(runtime: RuntimeInstallation, helper: string) {
    const prefix = await commands.getDefaultPrefixPath(`runtime-${runtime.id.replace(/[^a-zA-Z0-9]/g, "-")}`);
    if (!prefix) {
      setHelperMessage("Unable to determine a Wine prefix location.");
      return;
    }
    const initialized = await commands.initializeRuntimePrefix(prefix);
    if (initialized.status === "error") {
      setHelperMessage(initialized.error);
      return;
    }
    const result = await commands.launchRuntimeHelper(runtime.executable_path, prefix, helper);
    setHelperMessage(result.status === "ok" ? `${helper} started (PID ${result.data.pid})` : result.error);
  }

  return (
    <div class="flex flex-col gap-6">
      <PageGroup title="Linux Runtimes">
        <div class="mb-4 flex flex-wrap gap-2">
          <button class="rounded border border-secondary-30 px-3 py-2 text-sm text-text hover:bg-secondary-20" onClick={importProton}>
            Import Proton folder
          </button>
          <button class="rounded border border-accent/40 px-3 py-2 text-sm text-accent hover:bg-accent/10" onClick={downloadProton}>
            Download latest GE-Proton
          </button>
        </div>
        <Show when={!loading()} fallback={<p class="text-muted">Scanning installed runtimes…</p>}>
          <Show when={runtimes().length > 0} fallback={<p class="text-muted">No Wine, Proton, or umu runtime was detected.</p>}>
            <ul class="flex flex-col gap-2">
              <For each={runtimes()}>{(runtime) => (
                <li class="flex items-center justify-between rounded-lg border border-secondary-20 bg-popup-background px-4 py-3">
                  <div>
                    <p class="font-medium text-text">{runtime.name}</p>
                    <p class="text-xs text-muted">{runtime.executable_path}</p>
                    <Show when={runtime.validation_message}>
                      <p class={`text-xs ${runtime.available ? "text-green-400" : "text-red-400"}`}>
                        {runtime.validation_message}
                      </p>
                    </Show>
                  </div>
                  <span class={`text-xs ${runtime.available ? "text-green-400" : "text-red-400"}`}>
                    {runtime.available ? "Validated" : "Unavailable"}
                  </span>
                  <Show when={runtime.kind === "Wine" && runtime.available}>
                    <div class="flex gap-2">
                      <button class="rounded border border-secondary-30 px-2 py-1 text-xs text-muted hover:text-text" onClick={() => openWineHelper(runtime, "winecfg")}>WineCFG</button>
                      <button class="rounded border border-secondary-30 px-2 py-1 text-xs text-muted hover:text-text" onClick={() => openWineHelper(runtime, "wineboot")}>WineBoot</button>
                    </div>
                  </Show>
                </li>
              )}</For>
            </ul>
          </Show>
        </Show>
      </PageGroup>

      <PageGroup title="Linux Gaming Tools">
        <ul class="grid grid-cols-1 gap-2 sm:grid-cols-2">
          <For each={tools()}>{(tool) => (
            <li class="rounded-lg border border-secondary-20 bg-popup-background px-4 py-3">
              <p class="font-medium text-text">{tool.name}</p>
              <p class={`text-xs ${tool.available ? "text-green-400" : "text-muted"}`}>{tool.available ? tool.executable_path : tool.validation_message}</p>
            </li>
          )}</For>
        </ul>
      </PageGroup>

      <Show when={helperMessage()}>
        <p class="text-sm text-muted">{helperMessage()}</p>
      </Show>

      <PageGroup title="Fit Launcher Steam Shortcuts">
        <Show when={steamStatuses().length > 0}>
          <div class="mb-3 flex flex-col gap-2 rounded-lg border border-secondary-20 bg-popup-background px-4 py-3">
            <For each={steamStatuses()}>{([root, status]) => (
              <div class="flex items-center justify-between gap-3">
                <div>
                  <p class="text-xs text-muted">{root}</p>
                  <p class={`text-sm ${status.api_available ? "text-green-400" : "text-muted"}`}>{status.message}</p>
                </div>
                <Show when={!status.api_available}>
                  <button class="rounded border border-secondary-30 px-2 py-1 text-xs text-text hover:bg-secondary-20" onClick={async () => { await commands.enableSteamClientApi(); await refresh(); }}>
                    Enable after Steam restart
                  </button>
                </Show>
              </div>
            )}</For>
          </div>
        </Show>
        <Show when={shortcuts().length > 0} fallback={<p class="text-muted">No managed Steam shortcuts found.</p>}>
          <ul class="flex flex-col gap-2">
            <For each={shortcuts()}>{(shortcut) => (
              <li class="flex items-center justify-between rounded-lg border border-secondary-20 bg-popup-background px-4 py-3">
                <div>
                  <p class="font-medium text-text">{shortcut.title}</p>
                  <p class="text-xs text-muted">{shortcut.desktop_path}</p>
                  <Show when={shortcut.needs_repair}>
                    <p class="text-xs text-yellow-400">Wrapper was modified and needs repair</p>
                  </Show>
                </div>
                <div class="flex gap-2">
                  <Show when={shortcut.needs_repair}>
                    <button
                      class="rounded border border-secondary-30 px-3 py-1 text-sm text-text hover:bg-secondary-20"
                      onClick={async () => {
                        const result = await commands.repairManagedSteamShortcut(shortcut.game_id, shortcut.title);
                        if (result.status === "ok") await refresh();
                      }}
                    >
                      Repair
                    </button>
                  </Show>
                  <button class="rounded border border-secondary-30 px-3 py-1 text-sm text-muted hover:text-text" onClick={() => removeShortcut(shortcut.game_id)}>
                    Remove
                  </button>
                </div>
              </li>
            )}</For>
          </ul>
        </Show>
      </PageGroup>

      <PageGroup title="Recent Launches">
        <button class="mb-3 self-start rounded border border-secondary-30 px-3 py-1 text-sm text-muted hover:text-text" onClick={async () => { if (window.confirm("Clear launch history?")) { const result = await commands.clearLaunchSessions(); if (result.status === "ok") await refresh(); } }}>
          Clear launch history
        </button>
        <button class="mb-3 ml-2 self-start rounded border border-secondary-30 px-3 py-1 text-sm text-muted hover:text-text" onClick={exportHistory}>
          Export history
        </button>
        <Show when={sessions().length > 0} fallback={<p class="text-muted">No launch sessions recorded yet.</p>}>
          <ul class="flex flex-col gap-2">
            <For each={sessions()}>{(session) => (
              <li class="rounded-lg border border-secondary-20 bg-popup-background px-4 py-3">
                <p class="font-medium text-text">{session.game_id ?? session.executable_path}</p>
                <div class="flex items-center justify-between gap-3">
                  <p class="text-xs text-muted">{session.started_at} · {session.success == null ? "Running" : session.success ? "Exited successfully" : `Exited (${session.exit_code ?? "unknown"})`} · {session.duration_seconds == null ? "duration pending" : `${session.duration_seconds}s`}</p>
                  <Show when={session.game_id}>
                    <button class="rounded border border-secondary-30 px-2 py-1 text-xs text-muted hover:text-text" onClick={() => loadDiagnostic(session.game_id!)}>Inspect command</button>
                  </Show>
                </div>
              </li>
            )}</For>
          </ul>
        </Show>
      </PageGroup>

      <Show when={diagnosticCommand()}>
        <PageGroup title="Prepared launch command">
          <pre class="max-h-40 overflow-auto rounded bg-background-30 p-3 text-xs text-muted whitespace-pre-wrap">{diagnosticCommand()}</pre>
        </PageGroup>
      </Show>

      <PageGroup title="Recent Application Log">
        <button class="self-start rounded border border-secondary-30 px-3 py-1 text-sm text-text hover:bg-secondary-20" onClick={loadRecentLog}>Load recent log</button>
        <Show when={recentLog()}>
          <pre class="mt-3 max-h-72 overflow-auto rounded bg-background-30 p-3 text-xs text-muted whitespace-pre-wrap">{recentLog()}</pre>
        </Show>
      </PageGroup>

      <button class="self-start rounded border border-secondary-30 px-4 py-2 text-sm text-text hover:bg-secondary-20" onClick={refresh}>
        Rescan Linux integrations
      </button>
    </div>
  );
}
