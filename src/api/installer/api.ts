import { message } from "@tauri-apps/plugin-dialog";
import { GlobalSettingsApi } from "../settings/api";
import { commands, Job, LaunchProfile, Result, RuntimeKind } from "../../bindings";
import { listen, emit } from "@tauri-apps/api/event";
import { LibraryApi } from "../library/api";
import { handleInstallerError } from "../../helpers/installer-error";
import { load, Store } from "@tauri-apps/plugin-store";

type InstallationJournalState =
  | "pending"
  | "running"
  | "success"
  | "cancelled"
  | "failed"
  | "interrupted"
  | "recoverable";

type InstallationRecoveryState = "recoverable" | null;

type InstallationCleanupStatus = "pending" | "preserved" | "deleted" | "failed";

type InstallationJournalEntry = {
  downloadId: string;
  gameTitle: string;
  state: InstallationJournalState;
  originalDownloadDirectory: string;
  selectedInstaller: string | null;
  installerProcessId: number | null;
  installerRuntime: { kind: string; executablePath: string } | null;
  intendedInstallDirectory: string | null;
  finalInstallDirectory: string | null;
  detectedExecutable: string | null;
  cleanupStatus: InstallationCleanupStatus;
  recoveryState: InstallationRecoveryState;
  error: string | null;
  updatedAt: string;
};

const INSTALLATION_JOURNAL_STORE = "installation-journal.json";
const INSTALLATION_JOURNAL_KEY = "entries";

/**
 * Event-driven installer service using installation lifecycle hooks.
 * Flow: setup::hook::started -> setup::hook::stopped (success: true/false)
 */
class InstallerService {
  private started = false;
  private installedGames = new Set<string>();
  private activeInstalls = new Map<string, Job>();
  private pendingJobs = new Map<string, Job>();
  private failedInstalls = new Set<string>();
  private installingJobs = new Set<string>();
  private lastErrors = new Map<string, string>();
  private journalStore: Store | null = null;
  private journalEntries = new Map<string, InstallationJournalEntry>();
  private journalReady: Promise<void> | null = null;
  private journalWrite: Promise<void> = Promise.resolve();

  private async ensureJournal(): Promise<void> {
    if (!this.journalReady) {
      this.journalReady = (async () => {
        try {
          this.journalStore = await load(INSTALLATION_JOURNAL_STORE, {
            autoSave: false,
            defaults: { [INSTALLATION_JOURNAL_KEY]: {} },
          });
          const stored = await this.journalStore.get<Record<string, InstallationJournalEntry>>(
            INSTALLATION_JOURNAL_KEY,
          );
          for (const [downloadId, rawEntry] of Object.entries(stored ?? {})) {
            // Normalize journals written by the earlier frontend-only
            // implementation, which called the in-flight state "installing".
            const legacyEntry = rawEntry as InstallationJournalEntry & {
              state?: InstallationJournalState | "installing";
            };
            const persistedState = (legacyEntry as { state?: string }).state;
            const entry: InstallationJournalEntry = {
              ...legacyEntry,
              recoveryState: legacyEntry.recoveryState ?? null,
              state:
                persistedState === "installing"
                  ? "running"
                  : (persistedState as InstallationJournalState | undefined) ?? "failed",
            };
            this.journalEntries.set(downloadId, entry);
            if (entry.state === "success") this.installedGames.add(downloadId);
            if (
              entry.state === "failed" ||
              entry.state === "cancelled" ||
              entry.state === "interrupted" ||
              entry.state === "recoverable"
            ) {
              this.failedInstalls.add(downloadId);
            }
            if (entry.state === "pending" || entry.state === "running") {
              const interrupted = {
                ...entry,
                error: "Installation was interrupted by application shutdown or restart",
                recoveryState: "recoverable" as const,
                state: "interrupted" as const,
                updatedAt: new Date().toISOString(),
              };
              this.journalEntries.set(downloadId, interrupted);
              this.failedInstalls.add(downloadId);
            }
          }
          await this.persistJournal();
        } catch (error) {
          // A journal failure must never prevent downloads or navigation. Keep
          // the in-memory lifecycle functional and make the loss observable.
          console.error("[Installer] Failed to load installation journal:", error);
        }
      })();
    }
    await this.journalReady;
  }

  private async persistJournal(): Promise<void> {
    if (!this.journalStore) return;
    const write = this.journalWrite.then(async () => {
      await this.journalStore?.set(
        INSTALLATION_JOURNAL_KEY,
        Object.fromEntries(this.journalEntries.entries()),
      );
      await this.journalStore?.save();
    });
    this.journalWrite = write.catch(() => undefined);
    await write;
  }

  private async updateJournal(
    downloadId: string,
    patch: Partial<InstallationJournalEntry>,
  ): Promise<void> {
    await this.ensureJournal();
    const current = this.journalEntries.get(downloadId);
    if (!current) return;
    this.journalEntries.set(downloadId, {
      ...current,
      ...patch,
      updatedAt: new Date().toISOString(),
    });
    await this.persistJournal();
  }

  private async beginJournal(job: Job): Promise<void> {
    await this.ensureJournal();
    const existing = this.journalEntries.get(job.id);
    const entry: InstallationJournalEntry = {
      cleanupStatus: "pending",
      detectedExecutable: existing?.detectedExecutable ?? null,
      downloadId: job.id,
      error: null,
      finalInstallDirectory: existing?.finalInstallDirectory ?? null,
      gameTitle: job.game.title,
      installerProcessId: null,
      installerRuntime: job.installer_runtime
        ? {
            executablePath: job.installer_runtime.executable_path,
            kind: job.installer_runtime.kind,
          }
        : existing?.installerRuntime ?? null,
      intendedInstallDirectory: existing?.intendedInstallDirectory ?? null,
      originalDownloadDirectory: job.job_path,
      recoveryState: null,
      selectedInstaller: existing?.selectedInstaller ?? null,
      state: "pending",
      updatedAt: new Date().toISOString(),
    };
    this.journalEntries.set(job.id, entry);
    this.failedInstalls.delete(job.id);
    await this.persistJournal();
  }

  start() {
    if (this.started) return;
    this.started = true;
    void this.ensureJournal();

    listen("setup::hook::started", (event) => {
      const payload = event.payload as {
        id: string;
        download_id?: string;
        setup_path?: string;
        install_path?: string;
        runtime_kind?: string;
        runtime_path?: string;
      };
      const job = payload.download_id
        ? this.pendingJobs.get(payload.download_id)
        : undefined;
      if (!job) {
        if (payload.download_id) {
          void this.updateJournal(payload.download_id, {
            installerRuntime:
              payload.runtime_kind && payload.runtime_path
                ? { executablePath: payload.runtime_path, kind: payload.runtime_kind }
                : null,
            intendedInstallDirectory: (payload as { install_path?: string }).install_path ?? null,
            recoveryState: null,
            selectedInstaller: (payload as { setup_path?: string }).setup_path ?? null,
            state: "running",
          });
        }
        return;
      }

      this.activeInstalls.set(payload.id, job);
      this.installingJobs.add(job.id);
      this.pendingJobs.delete(job.id);
      void this.updateJournal(job.id, {
        installerRuntime:
          payload.runtime_kind && payload.runtime_path
            ? { executablePath: payload.runtime_path, kind: payload.runtime_kind }
            : job.installer_runtime
              ? { executablePath: job.installer_runtime.executable_path, kind: job.installer_runtime.kind }
              : null,
        intendedInstallDirectory: payload.install_path ?? null,
        recoveryState: null,
        selectedInstaller: payload.setup_path ?? null,
        state: "running",
      });
      void emit("installer::state::changed", {
        jobId: job.id,
        state: "installing",
      });
    });

    listen("download::job_completed", async (event) => {
      await this.ensureJournal();
      const job = event.payload as Job;
      if (
        !job.id ||
        this.installedGames.has(job.id) ||
        !job.status ||
        job.status.total_length <= 0 ||
        job.status.completed_length <= 0
      )
        return;

      this.installedGames.add(job.id);
      await this.handle(job);
    });

    listen<number>("setup::progress::wine_installer", (event) => {
      for (const job of this.activeInstalls.values()) {
        void this.updateJournal(job.id, { installerProcessId: event.payload });
      }
    });

    // Listen for error messages from the controller
    listen<string>("setup::progress::error", (event) => {
      for (const [hookId, job] of this.activeInstalls.entries()) {
        this.lastErrors.set(job.id, event.payload);
      }
    });

    listen("setup::hook::stopped", async (event) => {
      const payload = event.payload as {
        id: string;
        download_id?: string;
        success: boolean;
        install_path?: string;
        download_path?: string;
        error?: string;
        executable_path?: string;
        runtime_kind?: string;
        runtime_path?: string;
      };

      const job =
        this.activeInstalls.get(payload.id) ??
        (payload.download_id
          ? this.pendingJobs.get(payload.download_id)
          : undefined);
      if (!job) return;

      this.activeInstalls.delete(payload.id);
      this.pendingJobs.delete(job.id);

      console.log(
        `[Installer] Hook stopped: ${job.game.title}, success=${payload.success}`
      );
      this.installingJobs.delete(job.id);
      const cancelled = (payload.error ?? "").toLowerCase().includes("cancel");
      void this.updateJournal(job.id, {
        detectedExecutable: payload.executable_path ?? null,
        error: payload.success ? null : payload.error ?? this.lastErrors.get(job.id) ?? "Installation failed",
        finalInstallDirectory: payload.install_path ?? null,
        installerRuntime:
          payload.runtime_kind && payload.runtime_path
            ? { executablePath: payload.runtime_path, kind: payload.runtime_kind }
            : null,
        state: payload.success ? "success" : cancelled ? "cancelled" : "failed",
      });

      if (payload.success) {
        try {
          console.log(
            "[Installer] Processing successful installation:",
            job.game.title
          );

          const settings = await GlobalSettingsApi.getInstallationSettings();
          const lib_api = new LibraryApi();
          const dwlnd_game = lib_api.gameToDownloadedGame(job.game);
          const launchProfile: LaunchProfile = dwlnd_game.launch_profile ?? {
            arguments: [],
            environment: [],
            executable_path: "",
            game_id: null,
            gamemode: false,
            gamescope: false,
            mangohud: false,
            prefix_path: null,
            runtime: "Native",
            runtime_path: null,
            working_directory: null,
          };
          dwlnd_game.launch_profile = launchProfile;

          dwlnd_game.installation_info = {
            download_folder: payload.download_path ?? job.job_path,
            file_list: [],
            output_folder: payload.install_path ?? "",
          };

          if (payload.install_path) {
            try {
              const exePath = await commands.findGameExecutable(
                payload.install_path
              );
              if (exePath) {
                const execInfo = await commands.executableInfoDiscovery(
                  exePath,
                  payload.install_path
                );
                if (execInfo) {
                  dwlnd_game.executable_info = execInfo;
                }
              }
            } catch (err) {
              console.error("[Installer] Error finding game executable:", err);
            }
          }

          if (payload.runtime_kind && payload.runtime_path && payload.runtime_kind !== "Native") {
            const runtime = payload.runtime_kind as RuntimeKind;
            launchProfile.runtime = runtime;
            launchProfile.runtime_path = payload.runtime_path;
            const prefix = await commands.getDefaultPrefixPath(dwlnd_game.game_id);
            if (prefix) {
              launchProfile.prefix_path = prefix;
              await commands.initializeRuntimePrefix(prefix);
            }
          }
          if (dwlnd_game.executable_info.executable_path) {
            launchProfile.executable_path = dwlnd_game.executable_info.executable_path;
            launchProfile.working_directory =
              dwlnd_game.executable_info.executable_path.split("/").slice(0, -1).join("/") || null;
          }

          const addedGame = await lib_api.addDownloadedGame(dwlnd_game);

          if (settings.auto_add_to_steam && addedGame.status === "ok") {
            const steamResult = await commands.createManagedSteamShortcut(
              addedGame.data,
              dwlnd_game.title,
            );
            if (steamResult.status === "error") {
              console.warn("[Installer] Automatic Steam enrollment failed:", steamResult.error);
              await message(
                `The game was installed, but Fit Launcher could not add it to Steam.\\n\\n${steamResult.error}\\n\\nYou can retry from the game's Steam button or repair the shortcut in Linux Runtimes & Steam settings.`,
                { kind: "warning", title: "Steam enrollment" },
              );
            }
          }

          if (settings.auto_clean) {
            await commands.dmRemove(job.id, true);
            await this.updateJournal(job.id, { cleanupStatus: "deleted" });
          } else {
            await this.updateJournal(job.id, { cleanupStatus: "preserved" });
          }
          await commands.dmCleanJob(job.id, payload.id);

          console.log("[Installer] Complete:", job.game.title);
          emit("installer::state::changed", {
            jobId: job.id,
            state: "success",
          });
        } catch (err) {
          console.error("[Installer] Error in success handler:", err);
          const messageText = err instanceof Error ? err.message : String(err);
          this.failedInstalls.add(job.id);
          await this.updateJournal(job.id, {
            cleanupStatus: "failed",
            error: messageText,
            state: "failed",
          });
          await emit("installer::state::changed", {
            error: messageText,
            jobId: job.id,
            state: "failed",
          });
        }
      } else {
        this.failedInstalls.add(job.id);
        const errorMsg = payload.error ?? this.lastErrors.get(job.id);
        emit("installer::state::changed", {
          error: errorMsg,
          jobId: job.id,
          state: "failed",
        });
        this.lastErrors.delete(job.id);
        void this.updateJournal(job.id, {
          error: errorMsg ?? "Installation failed",
          state: cancelled ? "cancelled" : "failed",
        });
      }
    });
  }

  async startTrackedInstall<TError>(
    job: Job,
    start: () => Promise<Result<string, TError>>,
  ): Promise<Result<string, TError>> {
    if (this.pendingJobs.has(job.id) || this.installingJobs.has(job.id)) {
      return {
        error: "Installation is already pending for this download" as TError,
        status: "error",
      };
    }

    await this.beginJournal(job);
    this.pendingJobs.set(job.id, job);
    try {
      const result = await start();
      if (result.status === "error") {
        this.pendingJobs.delete(job.id);
        this.failedInstalls.add(job.id);
        await this.updateJournal(job.id, { error: String(result.error), state: "failed" });
      }
      return result;
    } catch (error) {
      this.pendingJobs.delete(job.id);
      this.failedInstalls.add(job.id);
      await this.updateJournal(job.id, { error: String(error), state: "failed" });
      throw error;
    }
  }

  async handle(job: Job) {
    const settings = await GlobalSettingsApi.getInstallationSettings();
    if (!settings.auto_install) return;

    try {
      let result;

      if (job.source === "Torrent") {
        result = await this.startTrackedInstall(job, () =>
          commands.dmRunAutomateSetupInstall(job),
        );

        if (result.status === "error") {
          this.pendingJobs.delete(job.id);
          await handleInstallerError(result.error);
          return;
        }
      } else {
        result = await this.startTrackedInstall(job, () =>
          commands.dmExtractAndInstall(job, settings.auto_clean),
        );

        if (result.status === "error") {
          this.pendingJobs.delete(job.id);
          await handleInstallerError(result.error);
          return;
        }
      }
    } catch (err) {
      this.pendingJobs.delete(job.id);
    }
  }

  isInstallFailed(jobId: string): boolean {
    return this.failedInstalls.has(jobId);
  }

  isInstalling(jobId: string): boolean {
    return this.installingJobs.has(jobId);
  }

  clearFailedState(jobId: string): void {
    this.failedInstalls.delete(jobId);
    emit("installer::state::changed", { jobId, state: "cleared" });
  }

  async retryInstall(job: Job): Promise<void> {
    this.clearFailedState(job.id);
    this.installedGames.delete(job.id);
    await this.handle(job);
  }
}

export const installerService = new InstallerService();
