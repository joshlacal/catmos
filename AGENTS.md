# Catbird Chat maintainer guide

Catbird Chat (`catmos`) shares a single SvelteKit 3 / Svelte 5 frontend across its Tauri 2 desktop app (`src-tauri/`, held until the native app has passed production sign-in and cross-client interop) and browser web app (`catbird-mls-web` WebAssembly + OPFS SQLite VFS). The native Rust GPUI desktop app lives in `crates/catmos-gpui`. Both desktop apps are thin shells over the `crates/catmos-desktop-core` engine (`catbird-mls` + Petrel Rust SDK). All targets run OpenMLS `0.10.0-rc.1` (`0x0010` `MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519`). Follow the [development setup](README.md#run-a-development-build) to install dependencies and build the WebAssembly package.

## Build and check

Run these commands from the `catmos` repository. Node and npm versions are pinned in [.node-version](.node-version) and [package.json](package.json); the Rust toolchain is pinned in [rust-toolchain.toml](rust-toolchain.toml). Native Rust compilation transitively builds `audiopus_sys` via `catbird-mls`, so set `CMAKE_POLICY_VERSION_MINIMUM=3.5` and `LIBOPUS_NO_PKG=1` under CMake 4.x and serialize Cargo jobs through the shared machine's `cargo` slot:

```sh
export CMAKE_POLICY_VERSION_MINIMUM=3.5
export LIBOPUS_NO_PKG=1

npm run check                                    # svelte-kit sync, svelte-check, and service-worker tsc
npm test                                         # Node TypeScript test suite (tests/*.spec.ts)
ctl run --slot cargo -- npm run check:rust       # locked cargo check in src-tauri
npm run build                                    # generate brand tokens and build static frontend
ctl run --slot cargo -- npm run tauri:build      # verify desktop inputs and bundle the Tauri app
```

For native backend unit and sign-in integration tests (including confidential OAuth + CAB sign-in against Petrel's Swift 6.4.2 test servers when `PETREL_E2E_SERVER_BIN_DIR` is set, as enforced in [.github/workflows/desktop-auth.yml](.github/workflows/desktop-auth.yml)), run:

```sh
CMAKE_POLICY_VERSION_MINIMUM=3.5 LIBOPUS_NO_PKG=1 ctl run --slot cargo -- cargo test --locked -p catmos-desktop-core --lib
```

### GPUI desktop app

```sh
export CMAKE_POLICY_VERSION_MINIMUM=3.5 LIBOPUS_NO_PKG=1
ctl run --slot cargo -- cargo build --locked -p catmos-gpui
ctl run --slot cargo -- cargo clippy --locked -p catmos-desktop-core -p catmos-gpui --all-targets -- -D warnings
ctl run --slot cargo -- cargo test --locked -p catmos-desktop-core -p catmos-gpui

# Opt-in offline demo for visual QA (isolated TempDir; never touches the live data_dir)
CATMOS_GPUI_DEMO=1 CATMOS_GPUI_DEMO_SCREEN=workspace CATMOS_GPUI_DEMO_THEME=dim \
  ./target/debug/catmos-gpui --demo
# Screens: auth | welcome | workspace | inspector | command_palette | settings | backup
# Themes:  light | dim | true_black    Accents: catbird | twilight | lavender | sunrise | aurora | dusk | midnight

# Installers, via cargo-packager 0.11.8 (automated in .github/workflows/desktop-gpui.yml)
cargo packager --config crates/catmos-gpui/Packager.toml --formats app,dmg --release      # macOS
cargo packager --config crates/catmos-gpui/Packager.toml --formats deb,appimage --release # Linux (no WebKitGTK/GTK3)
cargo packager --config crates/catmos-gpui/Packager.toml --formats nsis,wix --release     # Windows
```

A backend change belongs in `crates/catmos-desktop-core`; `src-tauri/src/commands.rs` only forwards to `DesktopEngine`.

### Qualified inputs

Desktop packaging runs [scripts/verify-qualified-inputs.py](scripts/verify-qualified-inputs.py) with `--target desktop` and `deploy-web.sh` runs it with `--target web`. The two targets pin different sibling revisions, so check out the siblings for the one you are building. The script verifies sibling repo revisions, `Cargo.lock`, `package-lock.json`, and release `catbird-mls-web/pkg` artifacts against [scripts/qualified-inputs.json](scripts/qualified-inputs.json) (supporting both primary checkouts and secondary `jj` workspaces). Use `npm run build:wasm` for release provenance checks and `npm run build:wasm:dev` for local debug iteration.

## Trace a desktop or browser call

Start at the feature's Svelte store in [src/lib/stores](src/lib/stores). Stores invoke the shared [runtime bridge](src/lib/wasm.ts), which dispatches to Tauri commands when `window.__TAURI_INTERNALS__` is present and to the Comlink WebAssembly worker in browser contexts. [src/lib/tauri.ts](src/lib/tauri.ts) defines the desktop command wrappers and shared DTO types.

| Responsibility | Desktop (Tauri 2) | Browser (SvelteKit + WASM) |
| --- | --- | --- |
| Dispatch | Tauri registers command handlers in [src-tauri/src/lib.rs](src-tauri/src/lib.rs); [src-tauri/src/commands.rs](src-tauri/src/commands.rs) forwards frontend invokes to [DesktopEngine](crates/catmos-desktop-core/src/service.rs). | A dedicated [Web Worker](src/lib/mls-worker.ts) owns the WASM instance and handles calls over Comlink (coordinated across tabs via [src/lib/tab-lock.ts](src/lib/tab-lock.ts)). |
| Messaging and local history | [DesktopMlsManager](crates/catmos-desktop-core/src/mls.rs) opens native `CatbirdMlsClient` (`catbird-mls`) backed by SQLCipher (`rusqlite` `bundled-sqlcipher`). | The worker opens `WasmMlsClient` (`catbird-mls-web`) backed by encrypted SQLite (`sqlite3mc`) in the browser Origin Private File System (OPFS, generation `2026-12-pq0010`). |
| Sign-in and PDS access | [DesktopAuth](crates/catmos-desktop-core/src/auth.rs) uses the Petrel Rust SDK (`petrel`, `petrel-core`, `petrel-api`, `petrel-spaces`) with CAB client assertions, storing encrypted session material on disk and the wrapping key in the OS keyring ([native_keyring.rs](crates/catmos-desktop-core/src/native_keyring.rs)). | The worker uses `WasmAuthClient` with IndexedDB/WebCrypto key storage ([src/lib/webcrypto-keystore.ts](src/lib/webcrypto-keystore.ts)) for OAuth sessions and DPoP keys. |
| QR login and device linking | [DesktopEngine](crates/catmos-desktop-core/src/service.rs) tracks `QrRendezvousInitiator` / `QrRendezvousResponder` state via `qr_rendezvous_*` commands. | [src/lib/qr.ts](src/lib/qr.ts) drives the same post-OAuth stateless hybrid-PQ QR Partridge handoff through worker methods and `QrApprovalSheet` / `QrScannerPanel`. |
| API models | Native Rust depends on `petrel-api` and `petrel-catbird` via sibling Cargo paths. | TypeScript consumes the generated declarations from `catbird-mls-web/pkg` ([scripts/wasm-package.ts](scripts/wasm-package.ts)). |

UI accessibility and sync invariants are pinned by Node specs in `tests/`: WCAG 2.2 AA token contrast (`tests/contrast-tokens.spec.ts`), modal/input accessible names (`tests/dialog-and-input-a11y.spec.ts`), focusable main landmarks and skip-link visibility (`tests/skip-link-landmarks.spec.ts`), WebSocket reconnect + slow reconciliation polling (`tests/ws-reconnect-and-polling.spec.ts`), unblock parity (`tests/unblock.spec.ts`), and Partridge alerts + QR handoff (`tests/partridge-alerts-and-qr.spec.ts`).

## Partridge and Spaces gate

- **Automatic post-sign-in enrollment:** Catbird Chat (`catmos`) enrolls automatically after every sign-in or session restore on both web and desktop. `auth` calls single-flight `ensureChatEnrolled(did, grantedScopes)` ([src/lib/wasm.ts](src/lib/wasm.ts)), publishing state into `chatEnrollment` ([src/lib/stores/enrollment.ts](src/lib/stores/enrollment.ts)): `checking`, `enrolling`, `active`, `record_pending`, `needs_restore`, `blocked_spaces`, `blocked_scopes`, or `error`. The chat workspace initializes only when `chatUsable` (`active` or `record_pending`); `+page.svelte` routes first-time, blocked, or `needs_restore` sessions to `/welcome` ([src/lib/onboarding.ts](src/lib/onboarding.ts)).
- **Fail-closed Spaces requirement:** AT Protocol Spaces support on the user's PDS is mandatory. A failed PDS probe enters `blocked_spaces`, leaves the local opt-in marker unset, and never opens a WASM or SQLCipher MLS store. Missing OAuth permissions enter `blocked_scopes` and trigger `upgradeScopes` returning to `/welcome`.
- **Partridge (`blue.catbird.partridge.*`) cutover (`#38`):** Wire lexicons and required OAuth/Spaces scopes in [src/lib/labyrinth-ui.ts](src/lib/labyrinth-ui.ts) target the `blue.catbird.partridge.*` namespace (`atproto`, `blob:*/*`, `repo:blue.catbird.partridge.mailboxKeys`, `repo:blue.catbird.chat.device?action=create`, `repo:blue.catbird.chat.deviceRevocation?action=create`, `app.bsky.graph.block` create/delete, and the explicit `space:blue.catbird.partridge.mailbox` and `space:blue.catbird.partridge.conversation` scopes covering `circleOwnerState`, `readState`, `blue.catbird.partridge.mek`, and `authorRedaction`). Internal module filenames and command prefixes (`src/lib/labyrinth-ui.ts`, `commands::labyrinth_*`, sibling path `../../labyrinth`) retain their historical identifiers. Sessions holding retired `blue.catbird.labyrinth.*` or legacy wildcard Space scopes classify as `blocked_scopes` and must re-authorize; keep scope strings synchronized across `catbird-mls`, `CatbirdMLSCore`, Android, `catmos-cli`, and `nest`.
- **Post-OAuth QR Partridge handoff and P0 S4 alerts:** Secondary devices authenticate via standard AT Protocol OAuth (the experimental AS device-delegation extension is stripped) and complete archive unlock/device approval through the stateless hybrid-PQ QR Partridge rendezvous handoff (with explicit check-code verification) or 6-digit OTC / Passkey PRF (`rpId` `passkey.catbird.blue`) / 40-character recovery code. Unrecognized own-account devices, pending sibling approvals, and peer identity changes surface persistent top-level alerts via [src/lib/stores/security-alerts.ts](src/lib/stores/security-alerts.ts) and [DeviceSecurityBanner.svelte](src/lib/components/DeviceSecurityBanner.svelte).
