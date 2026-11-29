# Fit Launcher Linux-Native Transition

## Status

Core implementation is complete for the planned Linux-native transition: Bun workflow, runtime-aware library model, native/Wine launch and process lifecycle, runtime helpers, Linux installation backends, Steam discovery and managed shortcut reconciliation, per-game settings, diagnostics, and AppImage/deb/rpm packaging are implemented and verified. Protocol-handler registration remains optional packaging polish; Steam wrapper launching uses the explicit `--launch-game` entry point.

### Implemented in the initial slice

- Added `fit-launcher-runtime` with structured launch profiles and runtime kinds.
- Added native, Wine, Proton, umu, and custom command preparation primitives.
- Added PATH runtime discovery for Wine, Proton, and umu.
- Added per-game prefix path generation.
- Added stable game IDs and launch profiles to downloaded-game persistence with legacy defaults.
- Routed library/game-detail launches through launch profiles when configured.
- Made several Windows-only torrent, cache, install-queue, and executable-launch paths compile safely on Linux.
- Added typed Tauri commands for launch profiles and runtime discovery.
- Added a supervised runtime manager with stop/status commands.
- Added typed launch lifecycle events for process start and exit.
- Added runtime validation results and a Linux settings view for discovered runtimes.
- Added safe WineCFG/WineBoot helper launching with per-helper prefix initialization.
- Added native/Flatpak Steam discovery, library-folder parsing, and a desktop-wrapper fallback for Add Non-Steam Game.
- Added managed shortcut listing/removal controls in the Linux settings view.
- Added a Linux packaging override producing AppImage, deb, and rpm artifacts.
- Migrated the JavaScript workflow and CI from npm to Bun.

## Objective

Make Fit Launcher a first-class Linux desktop game launcher while preserving Windows support. Linux users should be able to:

1. Install and manage native Linux and Windows games.
2. Launch native games, Wine games, and Proton games through selectable runtime profiles.
3. Use isolated, inspectable per-game prefixes.
4. Detect and configure Wine, Proton, Proton-GE, Steam, Flatpak Steam, umu-launcher, GameMode, MangoHud, and Gamescope where available.
5. Add locally installed games to Steam as non-Steam shortcuts.
6. Launch those Steam shortcuts through Fit Launcher so the same runtime and prefix configuration is used.
7. Diagnose failures with useful logs, runtime validation, process state, and actionable errors.

The target is not to turn locally installed games into Steam-owned games. Adding a game to Steam means creating a non-Steam shortcut. Steam ownership, achievements, Steam Cloud, Steam DRM, and Steam networking are not implied.

## Guiding architecture

The launcher should be divided into five layers:

```text
Frontend
  ↓ typed Tauri commands/events
Application services
  ↓
Game library + launch profiles + install jobs
  ↓
Runtime abstraction
  ├── Native Linux
  ├── Wine
  ├── Proton
  ├── umu/Proton outside Steam
  └── Custom wrapper
  ↓
Process supervisor and platform integrations
```

The central design rule is that a game is not represented by only an executable path. It is represented by an immutable game identity plus a mutable launch profile:

```text
Game
  ├── metadata
  ├── installation location
  ├── executable selection
  ├── launch profile
  ├── runtime and prefix state
  ├── Steam shortcut state
  └── launch history
```

The runtime layer must return a prepared command rather than directly mixing process spawning, Wine environment construction, Steam integration, and UI state updates.

## Current repository assessment

### Existing reusable foundations

- Tauri 2 and SolidJS provide a suitable desktop shell and typed command boundary.
- `fit-launcher-download-manager`, `fit-launcher-torrent`, `fit-launcher-ddl`, and `fit-launcher-cache` are useful cross-platform foundations.
- `fit-launcher-library` already persists downloaded games and installation metadata.
- `fit-launcher-config` already owns persistent settings and platform-specific configuration decisions.
- `fit-launcher-ui-automation` already contains extraction and process-related utilities that can be separated from its Windows automation responsibilities.
- The generated API surface in `src/bindings.ts` gives frontend changes a single typed integration point.

### Current blockers

- [`src-tauri/local-crates/fit-launcher-ui-automation/src/mighty_commands.rs`](../src-tauri/local-crates/fit-launcher-ui-automation/src/mighty_commands.rs) has a Linux `start_executable` TODO.
- [`src-tauri/local-crates/fit-launcher-library/src/commands.rs`](../src-tauri/local-crates/fit-launcher-library/src/commands.rs) searches only for `.exe` files.
- [`src-tauri/local-crates/fit-launcher-library/src/structs.rs`](../src-tauri/local-crates/fit-launcher-library/src/structs.rs) stores one Windows-oriented executable path rather than a runtime-aware profile.
- [`src-tauri/local-crates/fit-launcher-download-manager/src/commands.rs`](../src-tauri/local-crates/fit-launcher-download-manager/src/commands.rs) routes installation through `InstallationManager`, while automated installation is effectively Windows-only.
- [`src-tauri/local-crates/fit-launcher-installer-controller`](../src-tauri/local-crates/fit-launcher-installer-controller) depends on Win32 UI automation, named pipes, elevation, and Windows installer behavior.
- [`src-tauri/src/bootstrap/setup.rs`](../src-tauri/src/bootstrap/setup.rs) unconditionally manages the Windows-shaped `InstallationManager` API.
- [`src-tauri/tauri.conf.json`](../src-tauri/tauri.conf.json) bundles MSI/NSIS and Windows external binaries by default.
- [`src-tauri/tauri.linux.conf.json`](../src-tauri/tauri.linux.conf.json) does not yet define a complete Linux packaging strategy.
- [`src-tauri/build.rs`](../src-tauri/build.rs) contains Windows-specific `aria2c.exe` process cleanup that needs platform separation.
- Frontend library components such as [`src/pages/Library-01/GameDownloadedItem/GameDownloadedItem.tsx`](../src/pages/Library-01/GameDownloadedItem/GameDownloadedItem.tsx) assume one executable path and expose no runtime, prefix, or Steam settings.
- Installer UI contains Windows Defender language and assumptions in files such as [`src/Pop-Ups/Download-PopUp/LastStep.tsx`](../src/Pop-Ups/Download-PopUp/LastStep.tsx).
- `README.md` describes Linux development but not Linux packaging, Wine/Proton setup, or Steam integration.

## Heroic Games Launcher findings

Heroic is useful as an architectural reference, not as a codebase to copy. Its public source and documentation show several patterns Fit Launcher should adopt.

### 1. Runner-specific launchers behind a common library

Heroic keeps store/library managers separate while routing common operations such as launch, stop, import, install-path changes, launch options, and save handling through a common backend surface. Fit Launcher should use the same principle even though it currently has one download source: runtime selection and game launching should not be embedded in SolidJS components.

Relevant reference: [`src/backend/main.ts`](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/src/backend/main.ts).

### 2. Compatibility layers are managed resources

Heroic discovers Wine, Proton, CrossOver, and custom tools from `$PATH`, Steam compatibility-tool directories, Lutris locations, system locations, and user-managed tool directories. It also provides a Wine Manager for downloading supported tool versions.

Relevant references:

- [`src/backend/wine/manager/`](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/tree/main/src/backend/wine/manager)
- [`compatibility_layers.ts`](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/src/backend/utils/compatibility_layers.ts)
- [Heroic Wine and Proton guide](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/wiki/How-To:-Wine-and-Proton)

Fit Launcher should initially discover and validate runtimes before attempting runtime downloads. Runtime downloads can be added after the launch path is reliable and the project has an update/security policy for third-party binaries.

### 3. Wine and Proton need different environment models

Heroic sets `WINEPREFIX` for Wine and uses `STEAM_COMPAT_DATA_PATH`/`STEAM_COMPAT_CLIENT_INSTALL_PATH`/`PROTONPATH` for Proton. It also sets a stable game identifier, disables unwanted Wine menu-builder behavior, and applies optional DXVK/VKD3D, EAC/BattlEye, FSR, and logging variables.

Relevant reference: [`setupWineEnvVars` in `launcher.ts`](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/src/backend/launcher.ts).

Fit Launcher must not treat Proton as merely `wine /path/game.exe`. It needs a Proton-specific environment builder and an explicit decision between Steam-managed Proton and standalone Proton/umu execution.

### 4. umu-launcher is an important standalone Proton path

Heroic documents umu-launcher as the preferred way to use Proton outside Steam on Linux. It resolves `umu-run`, passes a game ID, and lets umu apply Proton fixes and Steam Runtime behavior.

Fit Launcher should support umu as a first-class optional backend instead of implementing every Proton runtime detail itself. Direct Proton invocation remains useful as a fallback and for advanced users, but umu should be preferred when available and appropriate.

### 5. Game tools are part of game settings

Heroic exposes WineCFG, Winetricks/Protontricks-like operations, executable overrides, launch options, environment variables, DXVK/VKD3D management, MangoHud, GameMode, Gamescope, runtime logs, and prefix selection from per-game settings.

Fit Launcher should implement the safe core first, then expose advanced settings behind an expandable section. Every advanced option needs validation, a reset path, and a log representation.

### 6. Shortcuts use a launcher protocol rather than direct game commands

Heroic creates Linux `.desktop` files whose `Exec` invokes a custom `heroic://launch?...` protocol. It also creates Steam non-Steam shortcuts for non-Steam runners.

Fit Launcher should use a stable wrapper entry point such as:

```text
fit-launcher --launch-game <stable-game-id>
```

The wrapper must work when the main UI is already open and when it is launched by Steam with no existing UI process. The Tauri single-instance handler should route the request to the game-launch service and focus the UI only when appropriate.

Relevant reference: [`shortcuts.ts`](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/src/backend/shortcuts/shortcuts/shortcuts.ts).

### 7. Logs and status are launch features, not debugging extras

Heroic prepares launch state, logs system information, records game settings, reports status transitions, and presents useful failure information. Fit Launcher should make launch sessions observable from the first runtime implementation.

## Data model implementation

### New identifiers

Add stable IDs to downloaded games. Do not use the title as the primary key because titles change, collide, and are unsafe for filesystem/Steam identifiers.

Recommended fields:

```rust
GameId = UUID or stable hash of source URL plus installation identity
InstallationId = UUID
LaunchProfileId = UUID
```

Use a migration-safe representation so existing `downloaded_games.json` records can be loaded without data loss.

### Launch profile

Add a serializable model similar to:

```text
LaunchProfile {
  id
  executable_path
  working_directory
  arguments: Vec<String>
  runtime: RuntimeSelection
  environment: Vec<EnvironmentVariable>
  wrapper: Vec<String>
  prefix: PrefixSelection
  steam: SteamLaunchSettings
  before_launch_script
  after_exit_script
}
```

`RuntimeSelection` should distinguish:

```text
Native
Wine { installation_id }
Proton { installation_id, mode }
Umu { installation_id or auto }
Custom { executable, arguments }
```

`PrefixSelection` should distinguish:

```text
None
WinePrefix { path }
ProtonCompatData { path }
SteamManaged { library, app_id }
```

Do not serialize shell command strings as the primary representation. Store argument arrays and environment key/value pairs so paths with spaces are safe.

### Migration

Implement a one-time migration for existing records:

1. Read `executable_info.executable_path`.
2. Infer native versus Windows executable from file extension and ELF detection.
3. Create a default launch profile.
4. Preserve the old fields for backward compatibility during one release cycle.
5. Write a migration version into the persisted library data.
6. Back up the old file before rewriting it.
7. Show a recoverable migration error rather than silently discarding malformed records.

### Storage locations

Keep user data under platform conventions and separate mutable runtime state from game installation files:

```text
Config:
  ~/.config/com.fitlauncher.carrotrub/

Data:
  ~/.local/share/com.fitlauncher.carrotrub/

Prefixes:
  ~/.local/share/com.fitlauncher.carrotrub/prefixes/<game-id>/

Proton compatdata:
  ~/.local/share/com.fitlauncher.carrotrub/compatdata/<game-id>/

Logs:
  ~/.local/state/com.fitlauncher.carrotrub/logs/
```

Use the `directories` crate rather than hard-coding `$HOME`, and account for Flatpak paths when the application itself is sandboxed.

## Runtime subsystem

Create a new crate:

```text
src-tauri/local-crates/fit-launcher-runtime/
├── Cargo.toml
└── src/
    ├── lib.rs
    ├── model.rs
    ├── errors.rs
    ├── discovery.rs
    ├── launcher.rs
    ├── process.rs
    ├── environment.rs
    ├── native.rs
    ├── wine.rs
    ├── proton.rs
    ├── umu.rs
    ├── prefix.rs
    └── tests/
```

### Runtime discovery

Discovery should return structured installations:

```text
RuntimeInstallation {
  id
  kind
  name
  version
  root_path
  executable_path
  architecture
  source
  validation_status
  validation_message
}
```

Search in this order:

1. User-configured paths.
2. `$PATH` (`wine`, `wine64`, `umu-run`, `gamemoderun`, `mangohud`, `gamescope`).
3. Native Steam paths.
4. Flatpak Steam paths and exported compatibility tools.
5. `~/.steam/root/compatibilitytools.d`.
6. `~/.local/share/Steam/compatibilitytools.d`.
7. Steam library `steamapps/common` Proton directories.
8. Lutris and Heroic tool directories where readable.
9. `/usr/share/steam` and distro-specific system locations.
10. A user-selected custom path.

Do not assume that a directory name proves a runtime is valid. Validate expected files such as `proton`, `proton`, `files/bin/wine`, `bin/wine`, or `umu-run`, depending on the runtime kind.

### Native launching

Implement native launching with `std::process::Command`:

- Set `current_dir` to the configured working directory.
- Pass arguments as an array.
- Apply environment changes explicitly.
- Capture stdout/stderr into the launch session log.
- Track the root PID and descendants.
- Return a launch session ID immediately.
- Emit started, running, exited, failed, and stopped events.

### Wine launching

Prepare:

```text
WINEPREFIX=<game prefix>
WINEDLLOVERRIDES=winemenubuilder.exe=d;...
```

Run the selected Wine binary with the executable path and arguments. Provide commands for:

- prefix initialization
- `wineboot`
- WineCFG
- running a selected helper executable inside the prefix
- prefix directory opening

Do not automatically run Winetricks or download DLLs during normal launch. Those operations should be explicit and logged.

### Proton launching

Support two modes:

#### Standalone Proton

Use the selected Proton installation with a per-game compatdata directory and the required Proton environment. Validate the Proton root before launch.

#### umu-backed Proton

Prefer `umu-run` when enabled and available. Give it a stable game ID, executable, working directory, prefix/compatdata location, and environment. Store whether the game was launched by umu so troubleshooting can reproduce the exact command.

### Launch environment

Build environments in layers:

1. Sanitized inherited environment.
2. Runtime-required environment.
3. Prefix/Steam environment.
4. Optional graphics translation settings.
5. User-defined variables.
6. Wrapper variables such as GameMode/MangoHud/Gamescope.

User variables must not be allowed to overwrite safety-critical process-control fields without a visible warning. Never log secret values.

### Optional Linux tools

Add optional integrations for:

- GameMode
- MangoHud
- Gamescope
- `prime-run`
- `gamemoderun`
- `mangohud`

Each integration should have:

- binary detection
- enabled/disabled state
- a launch-command representation
- missing-dependency warning
- a way to disable it for one game

## Process supervision and playtime

Implement a `ProcessSupervisor` instead of treating a launched process as fire-and-forget.

Required behavior:

- Track the root process and descendants.
- Detect the actual game process when Wine or Proton spawns wrappers.
- Prevent duplicate launches unless the user explicitly permits them.
- Support stop and force-stop.
- Record start time, end time, exit code, signal, and launch mode.
- Continue tracking after the Tauri window is hidden.
- Recover stale sessions after restart.
- Use platform-specific process-group behavior on Unix and retain the existing Windows implementation behind `cfg(windows)`.

Playtime should be calculated from launch sessions rather than filesystem access times. Keep the existing metadata fields as a compatibility view until the frontend migration is complete.

## Installation subsystem

### Backend boundary

Introduce an installer trait or service interface:

```text
InstallerBackend
├── WindowsAutomatedInstaller
├── NativeArchiveInstaller
├── WineInteractiveInstaller
└── ManualInstaller
```

The current Win32 implementation remains available only on Windows. The shared download manager should no longer call a Windows-specific controller directly.

### Linux install flow

1. Download and verify the job.
2. Extract supported archives natively.
3. Scan for Linux binaries, Windows installers, and candidate game executables.
4. If an installer executable is found, ask the user which runtime to use.
5. Create or select a prefix.
6. Run the installer interactively under Wine or Proton.
7. Let the user complete arbitrary installer UI manually for the first implementation.
8. Rescan the destination.
9. Let the user confirm the game executable and working directory.
10. Create the launch profile.

Do not attempt to automate arbitrary installer buttons on Linux. The Windows installer controller is based on Win32 window titles and controls and cannot be made portable by adding more `cfg` branches.

### Windows compatibility

Keep the Windows automation path functional, but move its public API behind the installer backend boundary. Remove Windows Defender language and controls from Linux UI paths.

## Steam integration

Create a dedicated crate:

```text
src-tauri/local-crates/fit-launcher-steam/
├── Cargo.toml
└── src/
    ├── lib.rs
    ├── discovery.rs
    ├── accounts.rs
    ├── libraries.rs
    ├── vdf.rs
    ├── shortcuts.rs
    ├── artwork.rs
    ├── launch.rs
    └── errors.rs
```

### Steam discovery

Detect:

- native Steam installation
- Flatpak Steam installation
- Steam root
- Steam libraries from `libraryfolders.vdf`
- Steam user data directories
- active Steam user where detectable
- compatibility tools and Proton installations

Allow manual path selection and persist the selected installation when automatic discovery is ambiguous.

### Steam shortcut model

Represent a shortcut independently of the VDF format:

```text
SteamShortcut {
  stable_id
  title
  executable
  start_dir
  launch_options
  icon
  grid_artwork
  fit_launcher_game_id
  managed_by_fit_launcher
}
```

The VDF serializer should be a focused module with round-trip tests. It must:

- preserve unrelated shortcuts
- preserve unknown fields where practical
- write atomically
- make a backup before the first mutation
- avoid duplicate managed shortcuts
- detect an existing matching shortcut
- support multiple Steam user accounts
- survive paths containing spaces, quotes, backslashes, and non-ASCII characters

### Shortcut launch target

Use a Fit Launcher wrapper entry point instead of placing a long Wine/Proton command directly into Steam:

```text
fit-launcher --launch-game <game-id> --source steam
```

Steam should be able to launch this when the main UI is closed. The application must:

1. Start or connect to the background/main Tauri instance.
2. Resolve the stable game ID.
3. Launch the saved profile.
4. Return control to Steam while tracking the game process.
5. Keep the tray/background process alive until the game exits if necessary.

### Steam lifecycle actions

Implement:

- Add to Steam
- Update managed shortcut
- Remove from Steam
- Reconcile all managed shortcuts
- Rebuild a shortcut after a game path changes
- Detect a shortcut manually removed by the user
- Open Steam
- Explain when Steam must be restarted or refreshed

Only remove shortcuts marked as Fit Launcher-managed. Never delete arbitrary non-Steam shortcuts.

### Artwork

Start with existing Fit Launcher game images. Add a stable local artwork cache and generate the image sizes Steam expects. Artwork provider integration can be a later feature and must not block shortcut creation.

## Frontend implementation

### New settings screens

Add a Linux Runtime section under Settings:

- discovered runtimes
- runtime validation
- default native/Wine/Proton/umu choices
- default prefix directory
- Steam installation and account
- optional GameMode/MangoHud/Gamescope settings
- log directory
- reset/re-scan controls

### Per-game settings

Add a launch configuration panel containing:

- executable picker
- working-directory picker
- runtime selector
- runtime version selector
- prefix selector
- launch arguments
- environment variables
- before/after scripts
- graphics wrappers
- Proton/compatdata mode
- Steam shortcut status
- test launch button
- open prefix/logs buttons

Advanced settings should be collapsed by default. Invalid paths and unavailable runtimes should be shown inline before launch.

### Library actions

Replace the current executable-only actions in [`GameDownloadedItem.tsx`](../src/pages/Library-01/GameDownloadedItem/GameDownloadedItem.tsx) with:

- Play
- Stop
- Configure launch
- Select executable
- Add/update Steam shortcut
- Open installation folder
- Open prefix
- View logs

The same launch service must be used from the library, game detail page, desktop shortcut, and Steam wrapper.

### Event model

Add typed events for:

```text
runtime::discovery::started
runtime::discovery::completed
runtime::validation::changed
install::state::changed
launch::started
launch::output
launch::state::changed
launch::exited
steam::shortcut::changed
```

Avoid page-specific event names for runtime behavior.

## Tauri and packaging changes

### Commands

Replace `start_executable(path)` with commands that express intent:

```text
launch_game(game_id)
stop_game(game_id)
get_launch_profiles(game_id)
save_launch_profile(game_id, profile)
discover_runtimes()
validate_runtime(runtime_id)
initialize_prefix(game_id, runtime)
run_runtime_tool(game_id, tool)
steam_detect()
steam_add_shortcut(game_id, account)
steam_remove_shortcut(game_id, account)
```

Keep a compatibility wrapper temporarily for old frontend code, but route it through the new service.

### Single-instance and CLI arguments

Extend startup argument handling so these cases are supported:

```text
fit-launcher --launch-game <id>
fit-launcher --open-game <id>
fit-launcher --steam-launch <id>
```

The single-instance callback must forward arguments to the primary process rather than only focusing the window.

### Tauri configuration

Separate platform bundle configuration cleanly:

- Windows: MSI/NSIS and Windows service binaries.
- Linux: AppImage, Debian package, RPM, and desktop entry.
- Linux: no `FitLauncherService.exe` or Windows-only external binary.
- Linux: use system `aria2` where possible or provide a correctly targeted native binary.
- Add a Linux icon set and updater artifacts.

Update [`src-tauri/tauri.conf.json`](../src-tauri/tauri.conf.json), [`src-tauri/tauri.linux.conf.json`](../src-tauri/tauri.linux.conf.json), and the GitHub workflow separately rather than relying on Windows defaults.

### Desktop entry and protocol

Register a Linux desktop entry and, if the project chooses protocol-based shortcuts, register a private protocol such as:

```text
x-scheme-handler/fit-launcher
```

The protocol handler must validate IDs and reject arbitrary command execution. It should only resolve known game records.

## Security and reliability requirements

- Never concatenate user paths into shell command strings.
- Use argument arrays and `Command` APIs.
- Validate every executable path before launch.
- Do not execute files merely because they were found during recursive scanning.
- Mark installer executables separately from game executables.
- Redact tokens, API keys, cookies, and secret environment variables from logs.
- Keep Steam shortcut writes atomic and backed up.
- Never delete unmanaged Steam shortcuts.
- Require confirmation before deleting prefixes or game files.
- Treat downloaded runtime binaries as untrusted until checksum/signature policy is defined.
- Do not silently install system packages or invoke `sudo`.
- Make Flatpak filesystem limitations visible rather than attempting unsafe workarounds.
- Ensure protocol and CLI launch modes cannot be used as arbitrary shell execution surfaces.

## Phased delivery plan

### Phase 0 — Architecture and compatibility inventory

Deliverables:

- Finalize launch-profile schema.
- Define migration versioning.
- Define runtime and installer traits.
- Inventory all frontend calls to `startExecutable`, executable fields, installer events, and Windows-only text.
- Define Linux support policy: native Steam, Flatpak Steam, Proton, umu, and supported distributions.
- Establish fixture files for old library JSON and Steam VDF examples.

Exit criteria:

- No implementation depends on title strings as identity.
- Every planned Tauri command has a typed request/response shape.
- Existing Windows records have a documented migration path.

### Phase 1 — Data model and library migration

Deliverables:

- Add stable game and installation IDs.
- Add launch profiles and runtime types.
- Add migration and backup logic.
- Add native/Windows executable discovery.
- Update generated TypeScript types and frontend model types.

Exit criteria:

- Existing libraries load unchanged.
- A Linux ELF executable can be selected.
- A Windows `.exe` remains selectable.
- Paths with spaces and non-ASCII characters round-trip correctly.

### Phase 2 — Native Linux process launching

Deliverables:

- Add runtime crate.
- Implement native adapter.
- Implement process supervisor.
- Add launch session persistence and typed events.
- Replace fire-and-forget launch behavior in the library.

Exit criteria:

- Native Linux game starts from the library.
- Stop/force-stop works.
- Exit status and playtime are recorded.
- Relaunching the app does not leave an unknowable running session.

### Phase 3 — Wine support

Deliverables:

- Wine discovery and version validation.
- Per-game prefix creation.
- Wine launch environment.
- WineCFG and helper execution.
- Wine logs and diagnostics.
- Frontend runtime and prefix settings.

Exit criteria:

- A Windows game launches through a selected Wine binary.
- Two games use separate prefixes by default.
- A missing Wine binary produces an actionable error.
- The exact effective command/environment can be inspected with secrets redacted.

### Phase 4 — Proton and umu support

Deliverables:

- Proton discovery from Steam and custom paths.
- Proton compatibility-data management.
- umu detection and launch adapter.
- Proton-specific environment construction.
- Runtime tool and prefix validation.
- Per-game Proton/umu selection.

Exit criteria:

- A game can launch with Proton outside Steam where supported.
- A game can launch through umu when available.
- Prefix and runtime changes are explicit and reversible.
- Direct Proton and umu failures are distinguishable in logs.

### Phase 5 — Linux installation flow

Deliverables:

- Native archive installer backend.
- Manual installer backend.
- Wine interactive installer flow.
- Post-install executable scan and confirmation.
- Removal of Linux reliance on Windows installer controller.

Exit criteria:

- Linux can download, extract, configure, and launch a supported game without the Windows service.
- Arbitrary installer UI remains user-controlled.
- Windows automation behavior remains unchanged behind its backend.

### Phase 6 — Steam discovery and shortcuts

Deliverables:

- Steam/native and Flatpak discovery.
- VDF parser/writer.
- Steam account and library selection.
- Stable managed shortcut identity.
- Add/update/remove/reconcile commands.
- Fit Launcher wrapper CLI.

Exit criteria:

- A game appears in Steam as a non-Steam shortcut.
- Existing Steam shortcuts remain intact.
- Duplicate managed shortcuts are not created.
- Steam can launch the game when Fit Launcher is initially closed.
- Runtime and prefix settings remain consistent between direct and Steam launch.

### Phase 7 — Linux UX and packaging

Deliverables:

- Linux runtime settings UI.
- Per-game launch settings UI.
- Steam shortcut actions and status.
- Desktop entries and protocol handling.
- AppImage/deb/rpm CI artifacts.
- Linux installation and troubleshooting documentation.

Exit criteria:

- A new Linux user can discover dependencies and configure a game without editing JSON.
- Package installation creates a usable desktop entry.
- Updates do not overwrite game data, prefixes, or Steam metadata.

### Phase 8 — Runtime management and polish

Deliverables:

- Optional Wine/Proton runtime downloader.
- Checksums/signatures and rollback behavior.
- DXVK/VKD3D management where justified.
- GameMode/MangoHud/Gamescope integrations.
- Save synchronization only after path detection is reliable.
- Known-fixes and compatibility notes.

Exit criteria:

- Runtime upgrades are safe and reversible.
- Optional tools can be disabled per game.
- Logs provide enough data for reproducible bug reports.

## Testing plan

### Unit tests

- Launch-profile serialization and migration.
- Runtime discovery path normalization.
- Version parsing.
- Environment merge precedence.
- Windows and Unix path handling.
- Executable classification.
- Steam VDF parsing, writing, escaping, and round trips.
- Stable shortcut ID generation.
- Duplicate detection.
- Prefix path generation.
- Argument preservation.

### Integration tests

- Native executable launch fixture.
- Fake Wine executable that records arguments/environment.
- Fake Proton/umu wrapper that records arguments/environment.
- Process tree and stop behavior.
- Steam shortcut write against a temporary Steam userdata tree.
- CLI wrapper forwarding to an existing primary instance.
- Migration of representative legacy `downloaded_games.json` files.

### Manual matrix

Test at minimum on:

- Ubuntu/Debian
- Fedora
- Arch
- SteamOS if Steam Deck support is a goal
- X11 and Wayland
- native Steam
- Flatpak Steam
- multiple Steam libraries
- multiple Steam accounts
- system Wine
- Proton Experimental
- Proton-GE
- umu-launcher available and unavailable
- paths containing spaces, Unicode, and apostrophes

Test game cases:

- native ELF game
- simple Windows executable
- installer-based Windows game
- multiple candidate executables
- game requiring a working directory
- game requiring launch arguments
- game that spawns child processes
- game that exits immediately
- game that crashes
- game launched from Steam while Fit Launcher is closed

## Observability and support

Every launch should produce a session log containing:

- launcher version
- OS and architecture
- runtime name/version/path
- prefix/compatdata path
- executable and working directory
- arguments
- non-secret environment variables
- wrapper tools
- Steam source, if applicable
- process IDs
- start/end/exit state

Add a “Copy diagnostic information” action that redacts secrets and user-specific tokens while retaining paths where useful.

## Documentation updates

Update [`README.md`](../README.md) with:

- supported Linux distributions
- native package installation
- AppImage usage
- Wine/Proton prerequisites
- Steam and Flatpak caveats
- non-Steam shortcut explanation
- prefix locations
- log locations
- troubleshooting steps
- how to report a runtime failure

Add dedicated docs:

```text
doc/linux-support.md
doc/runtime-troubleshooting.md
doc/steam-integration.md
doc/launch-profile-schema.md
```

## Definition of done

The transition is complete when:

- Linux is a supported production target, not only a development target.
- Native Linux games launch and are tracked correctly.
- Windows games can use Wine, Proton, or umu through explicit profiles.
- Prefixes are isolated, discoverable, and removable with confirmation.
- The Windows-only installer controller is not required on Linux.
- Steam can add, update, launch, and remove managed non-Steam shortcuts.
- Direct, desktop, and Steam launches use one shared launch service.
- Existing Windows libraries and Windows installation behavior remain supported.
- Linux packages are generated in CI and documented.
- Runtime failures produce actionable logs and errors.
- No command path turns user-controlled game metadata into arbitrary shell execution.

## Reference links

- [Heroic Games Launcher repository](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher)
- [Heroic backend entry point](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/src/backend/main.ts)
- [Heroic launch preparation and Wine environment](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/src/backend/launcher.ts)
- [Heroic runtime compatibility-layer utilities](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/src/backend/utils/compatibility_layers.ts)
- [Heroic shortcut implementation](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/src/backend/shortcuts/shortcuts/shortcuts.ts)
- [Heroic Wine and Proton guide](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/wiki/How-To:-Wine-and-Proton)
- [Heroic project development notes on Wine/Proton and umu](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/.github/copilot-instructions.md)
