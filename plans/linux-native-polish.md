# Fit Launcher Linux-Native Polishing Plan

## Purpose

This plan covers the remaining production-hardening and feature-depth work after
the core Linux-native transition. The current implementation already provides
native/Wine/Proton/umu launch profiles, process supervision, Wine helpers,
portable and Wine installation paths, Steam wrapper integration, runtime
settings, diagnostics, Bun tooling, and Linux AppImage/deb/rpm packaging.

This phase should improve correctness, discoverability, interoperability, and
distribution quality without weakening existing Windows support.

## Completion standard

The polish phase is complete when:

1. Linux desktop integration works from application menus, Steam, and the
   `fitlauncher://` protocol.
2. Launch history records accurate duration, exit state, runtime, and errors.
3. Steam integration reconciles managed shortcuts safely and uses official Steam
   APIs when available, with the desktop-wrapper flow as a reliable fallback.
4. Users can configure common Linux gaming tools such as Proton-GE, Gamescope,
   MangoHud, GameMode, and umu without editing JSON.
5. Installer operations provide cancellation, progress, logging, and recovery.
6. AppImage, deb, and rpm artifacts are tested on supported desktop/runtime
   combinations.
7. Generated bindings, Rust checks, frontend builds, package builds, and
   integration tests pass in CI.

## Phase 0 — Baseline and compatibility matrix

### Tasks

- Document the supported baseline distributions and versions.
- Define test targets for Ubuntu/Debian, Fedora, and Arch-based systems.
- Record desktop environments and display systems to test:
  - GNOME and KDE.
  - X11 and Wayland.
  - Native Steam and Flatpak Steam.
- Record runtime combinations:
  - Native executable.
  - System Wine.
  - Proton and Proton-GE.
  - umu-launcher.
  - Optional Gamescope, MangoHud, and GameMode.
- Define which features are best-effort when the external tool is unavailable.
- Add a support matrix to the Linux documentation.

### Acceptance criteria

- Every supported combination has an explicit expected result.
- Missing optional tools produce actionable UI messages rather than launch
  failures with no explanation.

## Phase 1 — Desktop protocol and application entry points

### Protocol design

Use a versioned URL format:

```text
fitlauncher://launch/<game-id>
fitlauncher://install/<job-id>
fitlauncher://open/library
```

Only `launch` is required initially. Unknown actions, malformed IDs, and
unsupported versions must be rejected safely.

### Backend tasks

- Add a desktop-entry protocol declaration for `fitlauncher://`.
- Add Linux protocol registration to AppImage/deb/rpm outputs.
- Parse protocol arguments before the normal UI startup path.
- Route protocol requests through the same launch-profile service used by the
  main UI.
- Handle a protocol request when another Fit Launcher process is already open:
  - Forward the request through the single-instance channel.
  - Focus the existing window.
  - Do not start a second launcher process.
- Keep `--launch-game <id>` as a stable non-protocol fallback for Steam wrappers.
- Add structured protocol errors to logs and user notifications.

### Frontend tasks

- Navigate to the requested game when the protocol targets a library item.
- Show a launch confirmation only when policy requires it.
- Show a clear error for missing, uninstalled, or invalid game IDs.

### Acceptance criteria

- `xdg-open fitlauncher://launch/<id>` reaches the same launch path as the UI.
- Repeated protocol requests reuse the existing process.
- Package metadata registers the protocol in all Linux package formats.

## Phase 2 — Accurate launch history, playtime, and recovery

### Data model

Extend launch sessions with:

- Session ID.
- Game ID and title snapshot.
- Runtime kind and runtime path.
- Prefix path.
- Start timestamp.
- End timestamp.
- Duration in seconds.
- Exit code and signal, where available.
- Startup failure message.
- Whether the process was stopped by the user.
- Child-process/group information where available.

Preserve backward compatibility with existing session JSON.

### Process supervision

- Record a session before spawning the process.
- Record startup failures as completed failed sessions.
- Capture exit status from the supervisor rather than relying only on frontend
  polling.
- Calculate duration using monotonic time internally and wall-clock timestamps
  for display.
- Handle launcher crashes by marking stale sessions as interrupted at startup.
- Add process-group termination on Linux so Wine/Proton child processes do not
  remain orphaned after stop.
- Distinguish graceful stop from force kill.

### Frontend tasks

- Show total playtime per game.
- Show last launch and last exit state.
- Add recent-session filtering by game and runtime.
- Add a clear-history action with confirmation.
- Add exportable diagnostics for a selected session.

### Acceptance criteria

- A game launched for a known duration reports the expected duration within a
  small tolerance.
- Crashed and force-stopped sessions are distinguishable.
- Restarting the launcher does not lose completed sessions.

## Phase 3 — Steam interoperability and shortcut quality

### Official Steam API path

- Detect whether Steam is running.
- Detect the Steam IPC/client API availability.
- Add a feature-gated Steam client integration layer.
- Use the official client API when available to:
  - Add non-Steam shortcuts.
  - Update shortcut names, icons, launch options, and executable paths.
  - Remove only shortcuts owned by Fit Launcher.
- Never represent locally installed games as Steam-owned games.

### Wrapper fallback

- Keep the managed desktop-wrapper fallback for systems where Steam IPC is not
  available.
- Generate stable IDs and stable `.desktop` filenames.
- Include icon metadata and working directory metadata.
- Escape desktop-entry values according to the desktop-entry specification.
- Use an explicit ownership marker in generated files.
- Reconcile only files containing the ownership marker.
- Detect externally modified wrappers and offer repair rather than overwriting
  silently.

### Steam library and user handling

- Improve VDF parsing with a proper parser or robust tokenizer.
- Support multiple Steam roots and duplicate library paths.
- Read user names when available while retaining numeric Steam IDs.
- Handle Flatpak path translation between host paths and sandbox paths.
- Detect Steam startup/shutdown state and refresh integration status.

### Acceptance criteria

- Add, update, remove, and reconcile operations are idempotent.
- Unrelated Steam shortcuts are never removed.
- Native and Flatpak Steam paths are tested.
- The fallback works when Steam is closed and becomes visible after Steam starts.

## Phase 4 — Runtime ecosystem integration

### Runtime discovery

- Add robust version parsing for Wine, Proton, Proton-GE, and umu.
- Discover Proton-GE through common compatibility-tool directories.
- Detect Steam Runtime and pressure-vessel availability.
- Detect 32-bit runtime dependencies where meaningful.
- Cache discovery results with explicit refresh support.
- Store validation diagnostics separately from availability.

### Gamescope

- Discover `gamescope` and validate its version.
- Add per-game enable/disable setting.
- Support safe options for resolution, fullscreen, integer scaling, and nested
  mode.
- Validate arguments before process construction.

### MangoHud

- Discover `mangohud` and `mangoapp`.
- Add a toggle and a controlled option editor.
- Prefer environment-based configuration where possible.
- Redact sensitive environment values from logs.

### GameMode

- Detect `gamemoderun`.
- Add a per-game toggle.
- Report unavailable or rejected GameMode integration clearly.

### Proton-GE and umu

- Add runtime family/version labels in the settings UI.
- Prefer umu for non-Steam Proton launches when configured.
- Preserve Steam compatibility-data path semantics.
- Validate prefix ownership and avoid silently reusing a prefix from another
  game.

### Acceptance criteria

- Each optional tool can be enabled independently.
- Missing tools never prevent native or basic Wine launches.
- Generated commands are visible in diagnostics before launch.

## Phase 5 — Installer UX and recovery

### Backend architecture

- Define a common installer backend interface with:
  - `prepare`.
  - `start`.
  - `cancel`.
  - `status`.
  - `finish`.
  - `recover`.
- Keep the Windows controller implementation behind the Windows backend.
- Keep native portable extraction behind the native backend.
- Keep Wine interactive setup behind the Wine backend.
- Return typed installer states instead of platform-specific strings.

### Wine installer improvements

- Show the selected installer and prefix before launch.
- Allow users to choose or create a prefix.
- Support cancellation and process-group cleanup.
- Detect installer completion and timeout conditions.
- Rescan the installation directory after completion.
- Let users manually choose the installed executable when discovery is
  ambiguous.
- Preserve installer logs and exit status.

### Native installation improvements

- Support common archive formats through the existing extraction layer.
- Improve executable scoring and ignore more helper binaries.
- Detect launchers versus primary game executables.
- Show all candidate executables when confidence is low.
- Add a rescan action from the game configuration UI.

### Acceptance criteria

- Cancellation does not leave an untracked installer process.
- Failed installs explain whether the failure was extraction, runtime startup,
  installer exit, or executable discovery.
- Re-running configuration does not duplicate library records.

## Phase 6 — Per-game configuration and diagnostics UX

### Per-game profile editor

Add an advanced launch profile editor for:

- Executable path.
- Working directory.
- Arguments.
- Runtime family and selected installation.
- Prefix path.
- Environment variables.
- Gamescope, MangoHud, and GameMode toggles.
- Steam shortcut state.

Provide reset-to-detected-values and validate-before-save actions.

### Diagnostics view

- Show the prepared command without secrets.
- Show runtime validation results.
- Show prefix paths and disk locations.
- Show recent session history and exit details.
- Show current process tree when available.
- Add copy-to-clipboard and export-to-file actions.
- Add log-level controls for troubleshooting builds.
- Add a redaction pass for tokens, cookies, and credentials.

### Acceptance criteria

- A user can configure a game entirely from the UI.
- A failed launch produces a useful next action.
- Exported diagnostics do not contain credentials.

## Phase 7 — Bindings, API stability, and code quality

- Make `bun run generate-bindings` a real reproducible command.
- Generate `src/bindings.ts` from the Rust command/event schema in CI.
- Fail CI when generated bindings differ from committed bindings.
- Remove manual binding additions once generation covers all new commands.
- Add stable versioning for persisted JSON records.
- Add migration tests for every prior launch-profile/session shape.
- Remove unused workspace dependencies.
- Resolve Linux-only dead-code and unused-import warnings.
- Add Rust formatting and Clippy checks with platform-appropriate allowances.
- Add TypeScript lint/typecheck if not already present.

## Phase 8 — Distribution and release hardening

### Packaging

- Verify desktop files and protocol metadata inside AppImage, deb, and rpm
  outputs.
- Add architecture checks and explicit dependency documentation.
- Add release signing configuration without making local debug builds depend on
  signing secrets.
- Enable updater artifacts only in release workflows with signing keys.
- Test installation, upgrade, and removal for deb/rpm.
- Test AppImage execution from a clean directory.

### CI matrix

- Bun lockfile validation.
- Frontend build.
- Rust check/test.
- Linux packaging.
- Windows compatibility build.
- Optional integration jobs for Wine/Steam when runners provide them.
- Artifact smoke tests that inspect package metadata.

### Acceptance criteria

- Release builds are signed when secrets are present.
- Debug/package verification remains possible without signing secrets.
- Windows builds remain unaffected by Linux-only dependencies.

## Phase 9 — Real-environment validation

Run a manual test matrix on real Linux systems:

1. Native game launch and stop.
2. Windows game through system Wine.
3. Proton game with isolated prefix.
4. umu game outside Steam.
5. WineCFG and WineBoot.
6. Native portable installation.
7. Wine interactive installation.
8. Native Steam shortcut reconciliation.
9. Flatpak Steam shortcut flow.
10. Steam-wrapper relaunch with `--launch-game`.
11. Protocol launch through `xdg-open`.
12. Process crash, force-stop, and launcher restart recovery.
13. AppImage, deb, and rpm installation and uninstall.

Record logs, screenshots, package versions, display server, GPU driver, and
runtime versions for every failure.

## Final verification gate

Run:

```text
bun install --frozen-lockfile
bun run build
cargo check --manifest-path src-tauri/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml -p fit-launcher-runtime
cargo test --manifest-path src-tauri/Cargo.toml -p fit-launcher-steam
git diff --check
CARGO_BUILD_JOBS=1 bun run tauri build --config src-tauri/tauri.linux.conf.json --debug
```

Then inspect the generated AppImage, deb, and rpm artifacts and update the
implementation checklist with evidence from the real-environment matrix.

## Recommended order

```text
Phase 0 → Phase 1 → Phase 2 → Phase 3 → Phase 4 → Phase 5
       → Phase 6 → Phase 7 → Phase 8 → Phase 9 → final verification
```

Do not begin release signing or broad distro claims until protocol handling,
launch recovery, package metadata, and real-environment tests have passed.
