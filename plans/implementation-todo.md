# Linux-Native Transition Implementation TODO

This checklist is executed in order. A phase is checked only after its code and verification gate pass.

- [x] Phase 0 — Baseline and package workflow
  - [x] Create the detailed transition plan.
  - [x] Switch JavaScript tooling from npm to Bun.
  - [x] Install dependencies with `bun install`.
  - [x] Verify the frontend with `bun run build`.

- [x] Phase 1 — Runtime-aware library model
  - [x] Add stable game IDs.
  - [x] Add serialized launch profiles.
  - [x] Add legacy record normalization.
  - [x] Add native/Wine/Proton/umu/custom runtime kinds.
  - [x] Add structured executable and runtime command construction.

- [x] Phase 2 — Process supervision
  - [x] Track launched game processes.
  - [x] Add stop, force-stop, status, and exit handling.
  - [x] Emit typed launch-started and launch-exited payloads.
  - [x] Persist launch sessions and exit metadata.

- [x] Phase 3 — Wine, Proton, and umu management
  - [x] Discover PATH Wine, Proton, and umu installations.
  - [x] Discover common Steam Proton compatibility-tool directories.
  - [x] Create per-game prefix directories.
  - [x] Validate discovered runtime executables and expose version/error details.
  - [x] Add runtime and managed Steam shortcut settings UI.
  - [x] Add WineCFG/helper execution.

- [x] Phase 4 — Linux installation backends
  - [x] Separate Windows installer automation behind a backend boundary.
  - [x] Add native archive/manual executable discovery flow.
  - [x] Add Wine interactive installer flow.
  - [x] Rescan and configure installed executables.

- [x] Phase 5 — Steam integration
  - [x] Detect native and Flatpak Steam installations.
  - [x] Detect common Steam library paths.
  - [x] Add a managed Linux desktop-wrapper fallback for Steam's Add Non-Steam Game flow.
  - [x] Detect Steam users.
  - [x] Implement managed non-Steam shortcut listing/removal.
  - [x] Add Fit Launcher wrapper launch mode.
  - [x] Add/update/remove/reconcile Steam actions.
  - [x] Probe SteamClient CEF API and manage shortcuts directly when available.
  - [x] Keep the owned desktop-wrapper and Add Non-Steam fallback.
  - [x] Add opt-in automatic Steam enrollment after installation.

- [x] Phase 6 — Linux UX and distribution
  - [x] Add per-game runtime/prefix/Steam settings.
  - [x] Add launch logs and diagnostics UI.
  - [x] Add managed Linux desktop entries.
  - [x] Add AppImage/deb/rpm packaging.
  - [x] Update Linux documentation and CI workflow.

- [x] Phase 7 — Generated API contract
  - [x] Add headless Specta binding generation through Bun scripts.
  - [x] Normalize generated output for deterministic CI comparisons.
  - [x] Verify generated bindings in CI.
  - [x] Keep frontend compatibility with legacy records that omit launch profiles.

- [x] Final verification of the implemented slice
  - [x] `cargo check --manifest-path src-tauri/Cargo.toml`
  - [x] Focused runtime and Steam Rust tests.
  - [x] `bun run build`
  - [x] Tauri Linux debug build with AppImage/deb/rpm bundles.
  - [x] Frontend typecheck and lint.
  - [x] Packaged desktop-entry validation.

The application-side Linux-native flow is implemented and verified. Real game
launches still require a machine-specific matrix with Wine/Proton/umu, Steam
CEF debugging enabled, Flatpak permissions, and a Wayland/X11 desktop; those
checks are documented in `plans/linux-native-flow-remediation.md`.
