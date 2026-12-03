import { For, Show, createMemo, createSignal } from "solid-js";
import type { JSX } from "@solidjs/web";
import { listen } from "@tauri-apps/api/event";
import { open as openDialog, save } from "@tauri-apps/plugin-dialog";
import { open as openInShell } from "@tauri-apps/plugin-shell";
import { commands, LaunchSession, LinuxToolInstallation, ManagedShortcut, ProtonRelease, RuntimeInstallation, SteamClientStatus } from "../../../../../bindings";
import PageGroup from "../../Components/PageGroup";
import { onSettledAsync } from "../../../../../lib/solidCompat";
import { CircleStop, Download, ExternalLink, FolderOpen, PackageOpen, RefreshCw, Search, Trash2, Upload } from "lucide-solid";
import { announceRuntimeCatalogChanged, announceRuntimeInstalled } from "../../../../../services/runtimeCatalog";

type ProtonRepository = "GE-Proton" | "Proton-CachyOS";

type ProtonDownloadProgress = {
  repository: string;
  version: string;
  downloaded_bytes: number;
  total_bytes: number | null;
  phase: string;
};

const releaseCacheKey = (repository: ProtonRepository) => `fit-launcher:proton-releases:${repository}`;

function readCachedReleases(repository: ProtonRepository): ProtonRelease[] {
  try {
    const cached = localStorage.getItem(releaseCacheKey(repository));
    if (!cached) return [];
    const parsed: unknown = JSON.parse(cached);
    return Array.isArray(parsed) ? parsed as ProtonRelease[] : [];
  } catch {
    return [];
  }
}

function writeCachedReleases(repository: ProtonRepository, releases: ProtonRelease[]): void {
  try {
    localStorage.setItem(releaseCacheKey(repository), JSON.stringify(releases));
  } catch {
    // A full or unavailable local storage must not break the manager.
  }
}

function applyCachedUpdateState(repository: ProtonRepository, releases: ProtonRelease[]): ProtonRelease[] {
  const cachedByVersion = new Map(readCachedReleases(repository).map((release) => [release.version, release]));
  return releases.map((release) => {
    const cached = cachedByVersion.get(release.version);
    return {
      ...release,
      has_update: Boolean(
        release.installed &&
        release.download_url &&
        cached?.download_url &&
        cached.download_url !== release.download_url,
      ),
    };
  });
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = -1;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(value >= 10 ? 0 : 1)} ${units[unit]}`;
}

function formatReleaseDate(date: string): string {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) return date;
  const parsed = new Date(`${date}T00:00:00`);
  return Number.isNaN(parsed.valueOf())
    ? date
    : parsed.toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

export default function RuntimeSettings(): JSX.Element {
  const [releases, setReleases] = createSignal<ProtonRelease[]>([]);
  const [installedRuntimes, setInstalledRuntimes] = createSignal<RuntimeInstallation[]>([]);
  const [tools, setTools] = createSignal<LinuxToolInstallation[]>([]);
  const [shortcuts, setShortcuts] = createSignal<ManagedShortcut[]>([]);
  const [sessions, setSessions] = createSignal<LaunchSession[]>([]);
  const [steamStatuses, setSteamStatuses] = createSignal<[string, SteamClientStatus][]>([]);
  const [recentLog, setRecentLog] = createSignal<string | null>(null);
  const [diagnosticCommand, setDiagnosticCommand] = createSignal<string | null>(null);
  const [releaseLoading, setReleaseLoading] = createSignal(true);
  const [helperMessage, setHelperMessage] = createSignal<string | null>(null);
  const [repository, setRepository] = createSignal<ProtonRepository>("Proton-CachyOS");
  const [releaseSearch, setReleaseSearch] = createSignal("");
  const [busyRelease, setBusyRelease] = createSignal<string | null>(null);
  const [downloadProgress, setDownloadProgress] = createSignal<ProtonDownloadProgress | null>(null);
  let refreshRequestId = 0;

  async function refresh(repositoryOverride: ProtonRepository = repository()): Promise<void> {
    const requestId = ++refreshRequestId;
    setReleaseLoading(true);
    const failures: unknown[] = [];
    const isCurrent = () => requestId === refreshRequestId;
    const run = <T,>(request: Promise<T>, apply: (value: T) => void) => request
      .then((value) => {
        if (isCurrent()) apply(value);
      })
      .catch((error: unknown) => {
        if (isCurrent()) failures.push(error);
      });

    const tasks = [
      run(commands.listProtonReleases(repositoryOverride), (result) => {
        if (result.status === "ok") {
          const nextReleases = applyCachedUpdateState(repositoryOverride, result.data);
          setReleases(nextReleases);
          writeCachedReleases(repositoryOverride, nextReleases);
        } else {
          setHelperMessage(result.error);
        }
      }),
      run(commands.discoverRuntimeInstallations(), (runtimes) => {
        setInstalledRuntimes(runtimes.filter((runtime) => runtime.kind === "Proton" && runtime.available));
      }),
      run(commands.discoverLinuxTools(), setTools),
      run(commands.listManagedSteamShortcuts(), setShortcuts),
      run(commands.listLaunchSessions(), (launchSessions) => setSessions(launchSessions.slice(-10).reverse())),
      run(commands.getSteamClientStatus(), setSteamStatuses),
    ];

    await Promise.allSettled(tasks);
    if (!isCurrent()) return;
    if (failures.length > 0) {
      console.error("Some runtime settings could not be refreshed", failures);
      setHelperMessage("Some runtime information could not be refreshed. Try scanning again.");
    }
    setReleaseLoading(false);
  }

  async function importProton() {
    if (busyRelease()) return;
    try {
      const selected = await openDialog({ directory: true, multiple: false });
      if (!selected || Array.isArray(selected)) return;
      const result = await commands.importProtonRuntime(selected);
      if (result.status === "error") {
        setHelperMessage(result.error);
        return;
      }
      const discovered = await requireDiscoveredRuntime(result.data);
      announceRuntimeInstalled(discovered);
      await refresh();
      setHelperMessage(`Imported ${discovered.name}`);
    } catch (error) {
      setHelperMessage(error instanceof Error ? error.message : String(error));
    }
  }

  async function installRelease(release: ProtonRelease) {
    if (busyRelease()) return;
    setBusyRelease(release.version);
    setDownloadProgress({
      repository: release.repository,
      version: release.version,
      downloaded_bytes: 0,
      total_bytes: null,
      phase: "downloading",
    });
    setHelperMessage(`${release.installed ? "Updating" : "Installing"} ${release.version}…`);
    try {
      const result = await commands.downloadProtonRelease(
        release.repository,
        release.version,
        release.download_url,
        release.archive_name,
      );
      if (result.status === "error") {
        setHelperMessage(result.error.toLowerCase().includes("cancelled")
          ? `Cancelled ${release.version}`
          : result.error);
        return;
      }
      const discovered = await requireDiscoveredRuntime(result.data);
      announceRuntimeInstalled(discovered);
      await refresh();
      setHelperMessage(`${release.installed ? "Updated" : "Installed"} ${release.version}`);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      setHelperMessage(message.toLowerCase().includes("cancelled") ? `Cancelled ${release.version}` : message);
    } finally {
      setBusyRelease(null);
      setDownloadProgress(null);
    }
  }

  async function removeRelease(release: ProtonRelease) {
    if (!release.install_path || !window.confirm(`Remove ${release.version} from Fit Launcher?`)) return;
    const result = await commands.removeManagedRuntime(release.install_path);
    setHelperMessage(result.status === "ok" ? `Removed ${release.version}` : result.error);
    if (result.status === "ok") {
      announceRuntimeCatalogChanged();
      await refresh();
    }
  }

  async function cancelRelease(release: ProtonRelease) {
    if (busyRelease() !== release.version) return;
    const result = await commands.cancelProtonRelease(release.repository, release.version);
    setHelperMessage(result.status === "ok" ? `Cancelling ${release.version}…` : result.error);
  }

  async function openReleaseNotes(release: ProtonRelease) {
    if (!release.release_notes_url) return;
    try {
      await openInShell(release.release_notes_url);
    } catch (error) {
      setHelperMessage(error instanceof Error ? error.message : String(error));
    }
  }

  async function requireDiscoveredRuntime(runtime: RuntimeInstallation): Promise<RuntimeInstallation> {
    const discovered = await commands.discoverRuntimeInstallations();
    const installed = discovered.find((candidate) =>
      candidate.available && (
        candidate.id === runtime.id ||
        candidate.executable_path === runtime.executable_path ||
        (candidate.root_path != null && candidate.root_path === runtime.root_path)
      ),
    );
    if (!installed) {
      throw new Error(`${runtime.name} was installed, but its runtime could not be rediscovered and validated.`);
    }
    setInstalledRuntimes(discovered.filter((candidate) => candidate.kind === "Proton" && candidate.available));
    return installed;
  }

  // Never pass an async function directly to onSettled. Solid 2 interprets
  // its returned Promise as a cleanup value and throws during route mount.
  onSettledAsync(async () => {
    const unlisten = await listen<ProtonDownloadProgress>("fit-launcher:proton-download-progress", (event) => {
      setDownloadProgress(event.payload);
    });
    setReleases(readCachedReleases(repository()));
    await refresh();
    return unlisten;
  });

  const filteredReleases = createMemo(() => {
    const query = releaseSearch().trim().toLowerCase();
    if (!query) return releases();
    return releases().filter((release) => release.version.toLowerCase().includes(query));
  });

  const repositoryExplanation = createMemo(() => repository() === "GE-Proton"
    ? "GE-Proton is a Proton variant created by GloriousEggroll. It is intended to be used with umu and includes community fixes for newer games."
    : "Proton-CachyOS is maintained by the CachyOS team and includes additional patches and tools such as DXVK-Sarek and D7VK.");

  const releaseCounts = createMemo(() => ({
    installed: releases().filter((release) => release.installed).length,
    updates: releases().filter((release) => release.has_update).length,
  }));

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

  async function openRuntimeFolder(path: string) {
    try {
      await openInShell(path);
    } catch (error) {
      setHelperMessage(error instanceof Error ? error.message : String(error));
    }
  }

  return (
    <div class="flex flex-col gap-6">
      <section class="flex flex-col gap-5">
        <div class="flex flex-wrap items-start justify-between gap-4">
          <div>
            <h2 class="text-2xl font-bold text-text">Wine Manager</h2>
            <p class="mt-1 max-w-2xl text-sm text-muted">Download and manage the Wine and Proton builds Fit Launcher can use to launch Windows games.</p>
          </div>
          <div class="flex flex-wrap items-center gap-2">
            <label class="flex min-w-56 items-center gap-2 rounded-lg border border-secondary-30 bg-background-30 px-3 py-2 md:max-w-xs">
              <Search size={16} class="text-muted" />
              <input
                class="min-w-0 flex-1 bg-transparent text-sm text-text outline-none placeholder:text-muted/60"
                value={releaseSearch()}
                onInput={(event) => setReleaseSearch(event.currentTarget.value)}
                placeholder="Search versions…"
                aria-label="Search versions"
              />
            </label>
            <button
              class="inline-flex items-center gap-2 rounded-lg border border-secondary-30 px-3 py-2 text-sm text-text hover:bg-secondary-20 disabled:cursor-not-allowed disabled:opacity-50"
              disabled={Boolean(busyRelease())}
              onClick={importProton}
              title="Import a local Proton build"
            >
              <Upload size={16} /> Import
            </button>
            <button
              class="inline-flex items-center gap-2 rounded-lg border border-secondary-30 px-3 py-2 text-sm text-muted hover:bg-secondary-20 hover:text-text disabled:cursor-not-allowed disabled:opacity-50"
              disabled={releaseLoading() || Boolean(busyRelease())}
              onClick={() => void refresh()}
              aria-label="Refresh Proton versions"
              title="Refresh Proton versions"
            >
              <RefreshCw size={16} class={releaseLoading() ? "animate-spin" : ""} />
            </button>
          </div>
        </div>

        <div class="flex flex-wrap gap-1 border-b border-secondary-20" role="tablist" aria-label="Proton repository">
          {([
            ["Proton-CachyOS", "Proton-CachyOS"],
            ["GE-Proton", "GE-Proton"],
          ] as const).map(([value, label]) => (
            <button
              class={`border-b-2 px-4 py-2 text-sm transition-colors ${repository() === value ? "border-accent text-accent" : "border-transparent text-muted hover:text-text"}`}
              role="tab"
              aria-selected={repository() === value ? "true" : "false"}
              onClick={() => {
                setRepository(value);
                setReleaseSearch("");
                setReleases(readCachedReleases(value));
                void refresh(value);
              }}
            >
              {label}
            </button>
          ))}
        </div>

        <p class="rounded-lg border border-sky-400/20 bg-sky-400/5 px-4 py-3 text-sm leading-relaxed text-muted">
          {repositoryExplanation()}
        </p>

        <Show when={helperMessage()}>
          <p class="rounded-lg border border-accent/20 bg-accent/5 px-3 py-2 text-sm text-muted">{helperMessage()}</p>
        </Show>

        <div class="overflow-x-auto rounded-xl border border-secondary-20 bg-popup-background">
          <div class="min-w-[760px]">
            <div class="flex items-center justify-between border-b border-secondary-20 bg-background-30 px-4 py-3 text-xs text-muted">
              <span>{releaseCounts().installed} installed{releaseCounts().updates > 0 ? ` · ${releaseCounts().updates} updates` : ""}</span>
              <span>{filteredReleases().length} versions</span>
            </div>
            <Show when={filteredReleases().length > 0} fallback={
              <Show when={releaseLoading()} fallback={<div class="px-4 py-14 text-center"><PackageOpen size={34} class="mx-auto text-muted" /><p class="mt-3 font-medium text-text">{releaseSearch() ? "No versions match your search." : "No versions found."}</p><p class="mt-1 text-sm text-muted">Refresh the repository list to try again.</p></div>}>
                <div class="px-4 py-12 text-center text-sm text-muted">Loading available versions…</div>
              </Show>
            }>
                <div class="grid grid-cols-[minmax(15rem,1.5fr)_minmax(9rem,0.8fr)_minmax(8rem,0.7fr)_minmax(17rem,1.4fr)] gap-4 border-b border-secondary-20 bg-background-30 px-4 py-3 text-xs font-medium uppercase tracking-wide text-muted">
                  <span>Proton version</span>
                  <span>Release date</span>
                  <span>Size</span>
                  <span class="text-right">Action</span>
                </div>
                <div class="divide-y divide-secondary-20">
                  <For each={filteredReleases()}>{(release) => {
                    const busy = () => busyRelease() === release.version;
                    const progress = () => {
                      const current = downloadProgress();
                      return current?.repository === release.repository && current.version === release.version ? current : null;
                    };
                    const progressPercent = () => {
                      const current = progress();
                      if (!current?.total_bytes) return null;
                      return Math.min(100, Math.round((current.downloaded_bytes / current.total_bytes) * 100));
                    };
                    return (
                      <div class="grid grid-cols-[minmax(15rem,1.5fr)_minmax(9rem,0.8fr)_minmax(8rem,0.7fr)_minmax(17rem,1.4fr)] items-center gap-4 px-4 py-3 transition-colors hover:bg-background-30">
                        <div class="min-w-0">
                          <Show when={release.release_notes_url} fallback={<span class="text-sm font-semibold text-text">{release.version}</span>}>
                            <button class="inline-flex max-w-full items-center gap-1 truncate text-left text-sm font-semibold text-text hover:text-accent hover:underline" onClick={() => openReleaseNotes(release)} title="Open release notes">
                              <span class="truncate">{release.version}</span><ExternalLink size={13} class="shrink-0" />
                            </button>
                          </Show>
                          <Show when={release.installed}>
                            <span class="ml-2 rounded-full bg-green-400/10 px-2 py-0.5 text-[10px] uppercase tracking-wide text-green-400">Installed</span>
                          </Show>
                        </div>
                        <span class="text-sm tabular-nums text-muted">{formatReleaseDate(release.date || "Unknown")}</span>
                        <Show when={busy() && progress()} fallback={<span class="text-sm text-muted">{release.download_size > 0 ? formatBytes(release.download_size) : "—"}</span>}>
                          <div class="flex min-w-32 flex-col gap-1">
                            <div class="h-1.5 overflow-hidden rounded-full bg-secondary-20">
                              <div class="h-full rounded-full bg-accent transition-[width]" style={`width: ${progressPercent() ?? 5}%`} />
                            </div>
                            <span class="text-xs text-muted">
                              {progress()?.phase === "extracting" ? "Extracting…" : progressPercent() == null ? "Downloading…" : `${progressPercent()}%`}
                            </span>
                          </div>
                        </Show>
                        <div class="flex flex-wrap items-center justify-end gap-2">
                          <Show when={busy()} fallback={
                            <Show when={!release.installed} fallback={<>
                              <Show when={release.install_path}>
                                <button class="inline-flex items-center gap-1 rounded-md border border-secondary-30 px-2.5 py-1.5 text-xs text-muted hover:bg-secondary-20 hover:text-text" onClick={() => openRuntimeFolder(release.install_path!)} title="Open install folder">
                                  <FolderOpen size={13} /> Open folder
                                </button>
                              </Show>
                              <Show when={release.has_update}>
                                <button class="inline-flex items-center gap-1 rounded-md bg-accent px-2.5 py-1.5 text-xs font-medium text-background hover:bg-accent/85" onClick={() => installRelease(release)}>
                                  <Download size={13} /> Update
                                </button>
                              </Show>
                              <Show when={release.managed}>
                                <button class="inline-flex items-center gap-1 rounded-md border border-red-400/30 px-2.5 py-1.5 text-xs text-red-300 hover:bg-red-400/10" onClick={() => removeRelease(release)}>
                                  <Trash2 size={13} /> Remove
                                </button>
                              </Show>
                            </>}
                          >
                            <button class="inline-flex items-center gap-1 rounded-md bg-accent px-2.5 py-1.5 text-xs font-medium text-background hover:bg-accent/85" onClick={() => installRelease(release)}>
                              <Download size={13} /> Install
                            </button>
                          </Show>}>
                            <button
                              class="inline-flex items-center gap-1 rounded-md border border-red-400/30 px-2.5 py-1.5 text-xs text-red-300 hover:bg-red-400/10"
                              onClick={() => cancelRelease(release)}
                              title="Abort download"
                            >
                              <CircleStop size={13} /> Abort
                            </button>
                          </Show>
                        </div>
                      </div>
                    );
                  }}</For>
                </div>
              </Show>
          </div>
        </div>
      </section>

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

      <Show when={installedRuntimes().length > 0}>
        <PageGroup title="Detected Proton installations">
          <ul class="flex flex-col gap-2">
            <For each={installedRuntimes()}>{(runtime) => (
              <li class="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-secondary-20 bg-popup-background px-4 py-3">
                <div class="min-w-0">
                  <p class="truncate font-medium text-text">{runtime.name}</p>
                  <p class="truncate text-xs text-muted">{runtime.root_path ?? runtime.executable_path}</p>
                  <p class="text-xs text-muted">{runtime.source === "PATH" ? "System PATH" : runtime.source.includes("compatibilitytools") ? "Steam compatibility tool" : runtime.source}</p>
                </div>
                <Show when={runtime.root_path}>
                  <button class="inline-flex items-center gap-1 rounded-md border border-secondary-30 px-2.5 py-1.5 text-xs text-muted hover:bg-secondary-20 hover:text-text" onClick={() => openRuntimeFolder(runtime.root_path!)}>
                    <FolderOpen size={13} /> Open folder
                  </button>
                </Show>
              </li>
            )}</For>
          </ul>
        </PageGroup>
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

      <button class="self-start rounded border border-secondary-30 px-4 py-2 text-sm text-text hover:bg-secondary-20" onClick={() => void refresh()}>
        Rescan Linux integrations
      </button>
    </div>
  );
}
