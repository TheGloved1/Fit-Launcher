# Linux-Native Flow Remediation Plan

## Goal

Make Fit Launcher feel like a polished Linux game launcher in the complete user
journey: installation, desktop integration, runtime selection, launching,
Steam handoff, failure recovery, diagnostics, and package installation.

This plan is based on the current Fit Launcher implementation and established
patterns in Heroic Games Launcher. Heroic should be treated as an architectural
reference, not copied wholesale: Fit Launcher remains a Tauri/Rust application,
must preserve Windows behavior, and must keep its own library and installer
model.

## Verified current gaps

The current artifacts and source were inspected after a successful Linux build.

### Desktop integration

- The deb package contains a desktop entry and icons.
- The generated desktop entry has an empty `Categories=` value.
- No `fitlauncher://` protocol registration exists in the Tauri configuration
  or runtime.
- The Steam wrapper uses `--launch-game`, which is useful as a fallback but is
  not equivalent to native desktop protocol integration.

### Steam integration

- Steam and Flatpak Steam discovery exists.
- Managed `.desktop` wrapper creation, removal, and reconciliation exists.
- Steam's Add Non-Steam Game dialog is still part of the user flow.
- At baseline, native Steam shortcut/client API integration was not implemented;
  the current implementation now includes the SteamClient API path and fallback.

### Wrapper behavior

- An invalid `--launch-game` ID prints an error but currently exits with status
  zero. Steam and desktop callers should receive a failure status.

### Packaging

- AppImage, deb, and rpm artifacts build.
- Debian metadata currently contains duplicate WebKit/GTK dependencies.
- Package metadata has not yet been tested with a clean install/upgrade/remove
  matrix on real distributions.

### Runtime validation

- Runtime discovery, Wine helpers, Proton/umu profiles, and prefixes exist.
- No real Wine/Proton/Steam/Flatpak/Wayland game launch has been validated in
  the current environment.

## Heroic reference architecture

The following Heroic patterns should guide implementation:

1. Protocol-first shortcuts: Heroic desktop shortcuts launch a protocol URL,
   allowing the same launch routing to work from menus and other integrations.
2. Central launch orchestration: Heroic resolves a game, runner, runtime,
   environment, prefix, and launch options through one launcher path instead of
   duplicating command construction in UI actions.
3. Runtime discovery as a subsystem: Heroic scans PATH, Lutris locations,
   Steam compatibility-tool directories, and managed runtimes, then validates
   the selected installation.
4. umu outside Steam: Heroic treats umu as the preferred way to apply Steam
   Runtime behavior to Proton games outside Steam and supplies game-specific
   metadata/environment.
5. Steam API plus fallback: Heroic uses SteamClient API support when Steam is
   running and retains a fallback for environments where direct Steam access is
   unavailable.
6. Visible diagnostics: Heroic exposes logs, runtime settings, per-game Wine
   options, and launch-related errors instead of hiding failures in a generic
   dialog.

Reference sources:

- Heroic launch orchestration: https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/src/backend/launcher.ts
- Heroic backend initialization and protocol handling:
  https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/src/backend/main.ts
- Heroic Linux desktop shortcuts:
  https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/src/backend/shortcuts/shortcuts/shortcuts.ts
- Heroic runtime and umu guidance:
  https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/blob/main/.github/copilot-instructions.md
- Heroic Steam API integration release reference:
  https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/releases
- Heroic log-size and runtime compatibility fixes:
  https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher/releases

## Phase 1 — Correct wrapper exit behavior

### Backend

- Change wrapper-mode startup in `src-tauri/src/main.rs` to return a
  `Result`/process exit code rather than always returning successfully.
- Return non-zero for:
  - Missing game ID.
  - Missing executable.
  - Invalid runtime profile.
  - Runtime startup failure.
  - Child process failure, unless explicitly configured otherwise.
- Preserve the normal GUI process behavior and Tauri event loop.
- Log the failure with game ID, executable, runtime, and error category.

### Tests

- Run the binary with an invalid ID and assert a non-zero status.
- Run with a valid temporary native test executable and assert the wrapper
  waits for it and returns its exit status.
- Test malformed argument combinations.

### Acceptance criteria

- Steam receives a meaningful failure when Fit Launcher cannot launch a game.
- The GUI path is unchanged.

## Phase 2 — Desktop entry and protocol integration

### Desktop metadata

- Add explicit Linux categories such as `Game;Utility;` or the project’s chosen
  standard category.
- Add a stable `fitlauncher.desktop` entry name and icon mapping.
- Add `MimeType=x-scheme-handler/fitlauncher;`.
- Ensure the desktop entry is present in AppImage, deb, and rpm outputs.
- Avoid spaces in generated desktop filenames where package tooling or scripts
  expect conventional names.
- Add `StartupWMClass` only if it matches the actual Tauri window class.

### Protocol format

Use a small versioned protocol surface:

```text
fitlauncher://launch/<game-id>
fitlauncher://open/library
fitlauncher://open/settings/runtime
```

- Reject unknown actions and malformed IDs.
- Never accept an arbitrary executable path from a protocol URL.
- Parse and validate IDs before touching the process manager.
- Reuse the same launch service as normal UI and Steam wrapper launches.

### Tauri routing

- Add protocol registration using the Tauri deep-link capability/plugin suitable
  for the current Tauri 2 setup.
- Handle cold-start arguments before showing the main window.
- Handle warm-start protocol events through the single-instance flow.
- Focus the existing window and navigate to the relevant game/settings view.
- Keep `--launch-game` as a non-protocol fallback for Steam wrappers and scripts.

### Linux verification

- Test `xdg-open fitlauncher://open/library`.
- Test `xdg-open fitlauncher://launch/<valid-id>`.
- Test malformed and unknown URLs.
- Test protocol launch while the application is closed.
- Test protocol launch while the application is already running.
- Inspect desktop registration using `desktop-file-validate` and
  `xdg-mime query default x-scheme-handler/fitlauncher`.

### Acceptance criteria

- The launcher can be started from a desktop menu, protocol URL, and Steam
  wrapper while reaching one central routing path.
- The package desktop entry has non-empty categories and protocol metadata.

## Phase 3 — Native Steam shortcut path with safe fallback

### Architecture

Create a `SteamShortcutService` with two implementations:

```text
SteamShortcutService
  ├── SteamClientApiBackend
  └── DesktopWrapperBackend
```

The service owns add, update, remove, list, and reconcile operations. UI code
must not write VDF or desktop files directly.

### SteamClient API backend

- Detect whether Steam is running and its client IPC/debug API is reachable.
- Follow Heroic’s approach of using the SteamClient API when available.
- Add a feature-gated integration so systems without Steam headers/tools still
  build.
- Set non-Steam shortcut fields:
  - App name.
  - Target executable.
  - Start directory.
  - Launch options.
  - Icon.
  - Fit Launcher ownership marker.
- Refresh/reload Steam library state after mutation where supported.
- Return a typed “Steam unavailable” result rather than silently falling back.

### Wrapper backend

- Keep the `.desktop` wrapper path for Steam-closed, Flatpak, and unsupported
  environments.
- Add an ownership marker such as:
  `X-FitLauncher-Managed=true`.
- Reconcile only owned entries.
- Detect manually modified entries and offer repair.
- Use protocol URLs for desktop menu shortcuts once Phase 2 is complete.
- Keep `--launch-game` for Steam wrapper execution if protocol forwarding is
  unavailable.

### Acceptance criteria

- Add/update/remove/reconcile are idempotent.
- Unrelated user shortcuts are never touched.
- Steam-running and Steam-closed flows are both clear to the user.
- Flatpak Steam produces an actionable sandbox/path message when access is
  unavailable.

## Phase 4 — Linux runtime and tool UX hardening

### Discovery

- Use a central runtime registry modeled after Heroic’s runtime manager.
- Discover and validate:
  - Wine.
  - Proton.
  - Proton-GE.
  - umu-run.
  - Gamescope.
  - MangoHud/mangoapp.
  - GameMode.
- Parse versions and retain validation messages.
- Refresh discovery on demand and after installation changes.
- Add a managed-runtime directory setting.

### Launch command construction

- Keep executable, runtime, prefix, working directory, arguments, and
  environment structured until the final spawn.
- Add explicit wrapper layers:

```text
gamescope → gamemoderun → mangohud → umu/wine/proton → game
```

- Validate allowed options and reject unsafe shell fragments.
- Show the prepared command in diagnostics with secrets redacted.
- Use umu’s game-specific metadata/environment model for Proton outside Steam,
  following Heroic’s handling rather than treating umu as plain Wine.

### Acceptance criteria

- Optional tools can be unavailable without breaking native/Wine launches.
- A user can see exactly which runtime and wrapper tools will run.
- Runtime errors identify missing binary, invalid version, bad prefix, or bad
  arguments separately.

## Phase 5 — Installer and executable-selection polish

### Installer interface

- Define a typed installer backend interface with prepare/start/status/cancel/
  finish/recover operations.
- Keep Windows controller code behind the Windows backend.
- Keep native extraction behind the portable backend.
- Keep Wine setup behind the Wine backend.
- Standardize progress events and error categories across all backends.

### Wine flow

- Show installer executable and selected prefix before launch.
- Provide prefix selection/creation.
- Support cancellation and process-group cleanup.
- Capture installer stdout/stderr to the session log where safe.
- Detect successful completion and rescan the installation directory.
- Display all executable candidates when confidence is low.
- Allow manual executable selection and persist the selected profile.

### Acceptance criteria

- A failed installer explains whether Wine startup, installer exit, extraction,
  or executable discovery failed.
- Cancellation does not leave an untracked Wine process.
- Reconfiguration does not create duplicate games.

## Phase 6 — Diagnostics, launch history, and user-facing recovery

- Add a per-game diagnostics panel with:
  - Prepared command.
  - Runtime validation.
  - Prefix.
  - Environment summary with secrets removed.
  - Session history.
  - Exit code/signal.
  - Log excerpt.
- Record monotonic duration and wall-clock timestamps.
- Mark stale sessions as interrupted after launcher restart.
- Add clear history and export diagnostics actions.
- Limit displayed log size, following Heroic’s practice of reading a bounded
  tail instead of loading unbounded logs.
- Add actionable recovery buttons:
  - Select executable.
  - Select runtime.
  - Initialize prefix.
  - Open logs.
  - Repair Steam shortcut.
  - Retry launch.

### Acceptance criteria

- A user can diagnose a failed launch without opening a terminal.
- Exported diagnostics redact tokens, cookies, and credential-like values.

## Phase 7 — Package metadata and release correctness

- Remove duplicate Debian dependencies at the source configuration level.
- Ensure dependency lists are deduplicated for every package generator.
- Add `desktop-file-validate` to CI.
- Add package inspection tests for desktop entry, icons, categories, and protocol
  MIME type.
- Test clean install, upgrade, and uninstall for deb and rpm.
- Test AppImage execution from a directory without write access to its source.
- Keep updater signing disabled for local/debug packaging.
- Enable updater artifacts only in signed release jobs.
- Add package architecture checks.

## Phase 8 — Real Linux environment matrix

Run the following on real systems or dedicated CI runners:

### Desktop and packaging

- Ubuntu/Debian GNOME Wayland.
- Ubuntu/Debian GNOME X11.
- Fedora KDE Wayland.
- Arch-based desktop.
- AppImage, deb, and rpm install paths.

### Runtime and launcher

- Native Linux game.
- System Wine game.
- Proton/Proton-GE game.
- umu game outside Steam.
- WineCFG and WineBoot.
- Gamescope, MangoHud, and GameMode enabled/disabled.

### Steam

- Native Steam running.
- Native Steam closed.
- Flatpak Steam with permitted library path.
- Flatpak Steam without permitted library path.
- Add/update/remove/reconcile shortcut.
- Launch through Steam and verify Fit Launcher routes to the correct profile.

### Failure recovery

- Invalid game ID.
- Missing executable.
- Missing runtime.
- Invalid prefix.
- Installer cancellation.
- Runtime crash.
- Launcher restart while a game is running.
- Steam unavailable.

Capture distro, desktop, display server, GPU driver, Steam mode, runtime
version, logs, and package version for every test.

## Phase 9 — Code quality and generated API contracts

- Add a reproducible Bun binding-generation command.
- Generate `src/bindings.ts` from Rust commands/events in CI.
- Fail CI when generated bindings differ from the committed file.
- Add migration tests for launch profiles and launch sessions.
- Remove unused workspace dependencies.
- Resolve Linux dead-code and unused-import warnings.
- Add Rust formatting and Clippy checks with explicit platform allowances.
- Add frontend typecheck/lint checks.

## Final verification gate

```text
bun install --frozen-lockfile
bun run build
cargo check --manifest-path src-tauri/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml -p fit-launcher-runtime
cargo test --manifest-path src-tauri/Cargo.toml -p fit-launcher-steam
git diff --check
desktop-file-validate <packaged desktop entry>
CARGO_BUILD_JOBS=1 bun run tauri build --config src-tauri/tauri.linux.conf.json --debug
```

The plan is complete only after the package metadata checks and real-environment
matrix pass. A successful Rust/frontend build alone is not sufficient evidence
that the Linux user flow feels native.

## Recommended execution order

```text
Phase 1 → Phase 2 → Phase 3 → Phase 4 → Phase 5
       → Phase 6 → Phase 7 → Phase 8 → Phase 9 → final verification
```

Phase 1 should land first because both Steam shortcuts and desktop entries can
then use one canonical protocol route. Phase 3 should follow before claiming
Steam-native parity. Phase 8 is mandatory before release-quality claims.

## Implementation record

The application-side remediation completed in this repository is:

- [x] Wrapper failures return non-zero exit codes.
- [x] `fitlauncher://launch`, `fitlauncher://open/library`, and
  `fitlauncher://open/settings/runtime` are registered and routed through the
  single-instance Tauri flow.
- [x] Linux packages declare the `Game` category and protocol MIME type.
- [x] Managed Steam desktop entries use protocol URLs, include an ownership
  marker, and reconcile only entries owned by Fit Launcher.
- [x] Steam shortcut launch routes preserve and URL-encode arbitrary stable game
  IDs across wrapper and direct SteamClient backends.
- [x] Managed Steam wrappers report manual edits and expose a repair action
  without touching unrelated desktop entries.
- [x] SteamClient CEF shortcut API adds/updates/removes Fit Launcher entries
  when Steam exposes `SharedJSContext`, with a visible restart/setup status.
- [x] Wine, Proton, and umu profiles support optional Gamescope, MangoHud, and
  GameMode layers with explicit missing-tool errors.
- [x] Proton launch preparation uses Proton's `run` subcommand and has a
  regression test covering the final argument structure.
- [x] Runtime discovery supports an optional managed-runtime directory setting
  and validates Proton installations found there.
- [x] Runtime discovery parses and displays version information from runtime
  `--version` output.
- [x] Launch sessions persist duration, update on normal exit/stop, and mark
  orphaned sessions as interrupted after restart.
- [x] Prepared launch commands are available from the diagnostics UI.
- [x] Prepared command arguments and bounded recent log excerpts redact
  credential-like values before they reach diagnostics UI/export surfaces.
- [x] Runtime diagnostics include regression coverage for token, API-key, and
  authorization redaction.
- [x] Launch history can be cleared from the runtime settings UI.
- [x] Wine installer cancellation terminates the tracked installer process.
- [x] Linux runtime launches use dedicated process groups so stop/cancel cleanup
  also terminates Wine/Proton descendants.
- [x] Runtime supervision rejects duplicate launches for the same game while
  retaining independent process tracking.
- [x] Linux runtime-tool discovery exposes Gamescope, MangoHud, MangoApp, and
  GameMode availability.
- [x] Installation settings provide opt-in automatic Steam enrollment after a
  successful install, returning the assigned stable game ID from the library
  command so enrollment cannot race an ID assignment.
- [x] Automatic Steam-enrollment failures are surfaced to the user with retry
  and repair guidance instead of being console-only.
- [x] Installer backend selection and preparation use a typed boundary for
  Windows controller, native archive, Wine interactive, and manual flows,
  including typed candidate paths and lifecycle stages.
- [x] Post-install executable discovery recognizes executable-bit native Linux
  binaries as well as Windows `.exe` files.
- [x] Installer backends expose typed start, status, cancel, finish, and
  recovery transitions while retaining the existing platform-specific workers.
- [x] Wine installer stdout/stderr is captured with a bounded reader,
  redacted, and exposed through the setup progress diagnostics event.
- [x] Frontend typecheck/lint and packaged desktop metadata validation are in
  the Bun/CI workflow.
- [x] TypeScript bindings have a reproducible Bun export/check command and CI
  drift validation.
- [x] Rust Clippy passes across all workspace targets with warnings denied and
  is enforced by the Linux CI job.
- [x] The full Cargo workspace test suite passes on Linux without attempting to
  compile the Windows-only elevated installer binary. Windows packaging is
  intentionally outside the Linux release workflow.
- [x] Unused workspace dependencies reported by Cargo were removed.
- [x] Bun frontend build, Rust checks/tests, desktop validation, wrapper smoke
  test, and AppImage/deb/rpm debug bundling pass.
- [x] The complete Cargo workspace test suite, including doctests and existing
  Windows-facing crate coverage that is portable to Linux, passes locally.
- [x] Linux CI runs frontend lint/type checks, generated-binding drift checks,
  Rust workspace checks, full workspace tests, Clippy, and package architecture
  checks.
- [x] Linux bundle validation verifies desktop metadata, protocol registration,
  packaged icons, architecture, and executable AppImage output.
- [x] Linux CI is configured to smoke-test Debian package install,
  reinstall/upgrade, and removal using the generated artifact.
- [x] The release workflow publishes only Linux AppImage, Debian, and RPM
  bundles.

The remaining release gates are environment-dependent: direct SteamClient
IPC/API mutation, real Steam and Flatpak sandbox flows, real Wine/Proton/umu
game launches, multi-distro install matrices, and signed updater artifacts.
The implementation retains the Add Non-Steam Game and desktop-wrapper fallback
for environments where those integrations are unavailable.

### Current environment validation evidence

The available machine is Wayland/niri with native Steam installed and running,
but Steam exposes `--remote-debugging-pipe` rather than the opt-in HTTP CEF
debugger, so the SteamClient mutation path cannot be exercised until Steam is
restarted after enabling the flag. A temporary Wine prefix initialized
successfully with Wine 11.22; umu-launcher 1.4.4, Gamescope 3.17.0, and
GameMode probes are available; MangoHud and Proton on PATH are absent. Package
metadata, protocol registration, application builds, Steam shortcut unit tests,
Linux process-group cleanup, and duplicate-launch rejection tests were
validated locally.
No installed game executable was launched or altered during this validation.
