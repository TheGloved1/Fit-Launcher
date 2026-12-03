# [0.2.3] - 2026-12-03

## Changed

- parallelize Linux release workflow


# [0.2.2] - 2026-12-03

## Added

- add Linux Proton runtime management
- stream detail page content while loading
- add client performance diagnostics
- complete Linux-native launcher integration

## Changed

- remove Windows-only Linux UI features
- align detail hooks with Solid 2 effects

## Fixed

- keep navigation inside memory router
- persist game detail navigation target
- launch Proton through Linux compatibility environment
- validate Proton runtimes and load game resources
- diagnose game detail loading failures
- stabilize Solid 2 reactive navigation
- keep detail page effects within Solid 2 ownership
- unblock game detail caching and Solid diagnostics
- track filter range updates in Solid effects
- trace game detail loading timings
- add backend game detail timing logs
- prevent detail navigation reactivity stalls
- prevent Solid cleanup scope crashes
- initialize async resources as loading
- call detail resource loading accessor
- keep navigation responsive during image loading
- serialize visible image loading
- remove IPC wait from game navigation
- prevent image and resource request deadlocks

## Other

- mark AppImage runner executable


# [0.2.1] - 2026-11-29

## Fixed

- load release history and game pages safely

## Other

- add AppImage build and run command


# [0.2.0] - 2026-11-29

## Added

- update Linux launcher dependencies

## Other

- cache bun and rust builds


# [0.1.1] - 2026-11-29

## Added

- add per-session app log retention

## Changed

- use fitlauncher application identifier

## Fixed

- handle inherited release command output

## Other

- classify prerelease tags correctly
- mark only beta tags as prereleases
- use stable Linux asset names
- port complete release helper workflow
