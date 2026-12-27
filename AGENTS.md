# Catbird Chat maintainer guide

Catbird Chat (`catmos`) shares a single SvelteKit 3 / Svelte 5 frontend across its Tauri 2 native desktop app (`catbird-mls` + Petrel Rust SDK) and browser web app (`catbird-mls-web` WebAssembly + OPFS SQLite VFS). Both run OpenMLS `0.10.0-rc.1` (`0x0010` `MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519`). Follow the [development setup](README.md#run-a-development-build) to install dependencies and build the WebAssembly package.

## Build and check

Run these commands from the `catmos` repository. Node and npm versions are pinned in [.node-version](.node-version) and [package.json](package.json); the Rust toolchain is pinned in [rust-toolchain.toml](rust-toolchain.toml). Native Rust compilation transitively builds `audiopus_sys` via `catbird-mls`, so set `CMAKE_POLICY_VERSION_MINIMUM=3.5` under CMake 4.x and serialize Cargo jobs through the shared machine's `cargo` slot:

```sh
export CMAKE_POLICY_VERSION_MINIMUM=3.5

npm run lint                                     # ESLint across TS, JS, and Svelte 5 files
npm run format:check                             # Prettier check across frontend files
npm run check                                    # svelte-kit sync, svelte-check, and service-worker tsc
npm test                                         # Node TypeScript test suite (tests/*.spec.ts)
npx playwright install chromium                  # install headless Chromium for browser suites (once)
npm run test:browser                             # Playwright browser suites (tests/browser/*.mjs)
npm run test:e2e                                 # Playwright Chromium E2E suite against offline ?demo= harness
ctl run --slot cargo -- npm run check:rust       # locked cargo check in src-tauri
npm run build                                    # generate brand tokens and build static frontend
npm run test:e2e:prod                            # Playwright production preview smoke test (hydration, CSP, SW)
ctl run --slot cargo -- npm run tauri:build      # verify qualified inputs and bundle desktop app
```

Tracked pre-commit hooks live in `.githooks/pre-commit`. `npm install` activates them automatically via the `prepare` script, or you can enable them manually once per clone with `git config core.hooksPath .githooks`. On commit, the hook runs ESLint and Prettier on staged frontend files and runs `cargo fmt --check` plus `cargo clippy` when `src-tauri/` Rust files change.

For native backend unit and sign-in integration tests (including confidential OAuth + CAB sign-in against Petrel's Swift 6.4.2 test servers when `PETREL_E2E_SERVER_BIN_DIR` is set, as enforced in [.github/workflows/desktop-auth.yml](.github/workflows/desktop-auth.yml)), run from `src-tauri/`:

```sh
CMAKE_POLICY_VERSION_MINIMUM=3.5 ctl run --slot cargo -- cargo test --locked --lib
```

Desktop packaging and `deploy-web.sh` run `npm run verify:inputs` ([scripts/verify-qualified-inputs.py](scripts/verify-qualified-inputs.py)) to verify sibling repo revisions, `Cargo.lock`, `package-lock.json`, and release `catbird-mls-web/pkg` artifacts against [scripts/qualified-inputs.json](scripts/qualified-inputs.json) (supporting both primary checkouts and secondary `jj` workspaces). Use `npm run build:wasm` for release provenance checks and `npm run build:wasm:dev` for local debug iteration.

## Trace a desktop or browser call

Start at the feature's Svelte store in [src/lib/stores](src/lib/stores). Stores invoke the shared [runtime bridge](src/lib/wasm.ts), which dispatches to Tauri commands when `window.__TAURI_INTERNALS__` is present and to the Comlink WebAssembly worker in browser contexts. [src/lib/tauri.ts](src/lib/tauri.ts) defines the desktop command wrappers and shared DTO types.

| Responsibility | Desktop (Tauri 2) | Browser (SvelteKit + WASM) |
| --- | --- | --- |
| Dispatch | Tauri registers command handlers in [src-tauri/src/lib.rs](src-tauri/src/lib.rs); [src-tauri/src/commands.rs](src-tauri/src/commands.rs) services frontend invokes. | A dedicated [Web Worker](src/lib/mls-worker.ts) owns the WASM instance and handles calls over Comlink (coordinated across tabs via [src/lib/tab-lock.ts](src/lib/tab-lock.ts)). |
| Messaging and local history | [TauriMlsManager](src-tauri/src/mls.rs) opens native `CatbirdMlsClient` (`catbird-mls`) backed by SQLCipher (`rusqlite` `bundled-sqlcipher`). | The worker opens `WasmMlsClient` (`catbird-mls-web`) backed by encrypted SQLite (`sqlite3mc`) in the browser Origin Private File System (OPFS, generation `2026-12-pq0010`). |
| Sign-in and PDS access | [DesktopAuth](src-tauri/src/auth.rs) uses the Petrel Rust SDK (`petrel`, `petrel-core`, `petrel-api`, `petrel-spaces`) with CAB client assertions, storing encrypted session material on disk and the wrapping key in the OS keyring ([native_keyring.rs](src-tauri/src/native_keyring.rs)). | The worker uses `WasmAuthClient` with IndexedDB/WebCrypto key storage ([src/lib/webcrypto-keystore.ts](src/lib/webcrypto-keystore.ts)) for OAuth sessions and DPoP keys. |
| QR login and device linking | [AppState](src-tauri/src/lib.rs) tracks `QrRendezvousInitiator` / `QrRendezvousResponder` state via `qr_rendezvous_*` commands. | [src/lib/qr.ts](src/lib/qr.ts) drives the same post-OAuth stateless hybrid-PQ QR Partridge handoff through worker methods and `QrApprovalSheet` / `QrScannerPanel`. |
| API models | Native Rust depends on `petrel-api` and `petrel-catbird` via sibling Cargo paths. | TypeScript prefers generated declarations from `catbird-mls-web/pkg` (then `src/lib/wasm-pkg`) and falls back to the hash-verified snapshot at [src/lib/types/catbird-mls-web.d.ts](src/lib/types/catbird-mls-web.d.ts) for standalone typechecking ([tsconfig.json](tsconfig.json), [scripts/wasm-package.ts](scripts/wasm-package.ts)); run `npm run sync:wasm-types` after `npm run build:wasm` whenever `catbird-mls-web` exports change. |

UI accessibility and sync invariants are pinned by Node specs in `tests/`: WCAG 2.2 AA token contrast (`tests/contrast-tokens.spec.ts`), modal/input accessible names (`tests/dialog-and-input-a11y.spec.ts`), focusable main landmarks and skip-link visibility (`tests/skip-link-landmarks.spec.ts`), WebSocket reconnect + slow reconciliation polling (`tests/ws-reconnect-and-polling.spec.ts`), unblock parity (`tests/unblock.spec.ts`), and Partridge alerts + QR handoff (`tests/partridge-alerts-and-qr.spec.ts`).

## Partridge and Spaces gate

- **Automatic post-sign-in enrollment:** Catbird Chat (`catmos`) enrolls automatically after every sign-in or session restore on both web and desktop. `auth` calls single-flight `ensureChatEnrolled(did, grantedScopes)` ([src/lib/wasm.ts](src/lib/wasm.ts)), publishing state into `chatEnrollment` ([src/lib/stores/enrollment.ts](src/lib/stores/enrollment.ts)): `checking`, `enrolling`, `active`, `record_pending`, `needs_restore`, `blocked_spaces`, `blocked_scopes`, or `error`. The chat workspace initializes only when `chatUsable` (`active` or `record_pending`); `+page.svelte` routes first-time, blocked, or `needs_restore` sessions to `/welcome` ([src/lib/onboarding.ts](src/lib/onboarding.ts)).
- **Fail-closed Spaces requirement:** AT Protocol Spaces support on the user's PDS is mandatory. A failed PDS probe enters `blocked_spaces`, leaves the local opt-in marker unset, and never opens a WASM or SQLCipher MLS store. Missing OAuth permissions enter `blocked_scopes` and trigger `upgradeScopes` returning to `/welcome`.
- **Partridge (`blue.catbird.partridge.*`) cutover (`#38`):** Wire lexicons and required OAuth/Spaces scopes in [src/lib/labyrinth-ui.ts](src/lib/labyrinth-ui.ts) target the `blue.catbird.partridge.*` namespace (`atproto`, `blob:*/*`, `repo:blue.catbird.partridge.mailboxKeys`, `repo:blue.catbird.chat.device?action=create`, `repo:blue.catbird.chat.deviceRevocation?action=create`, `app.bsky.graph.block` create/delete, and the explicit `space:blue.catbird.partridge.mailbox` and `space:blue.catbird.partridge.conversation` scopes covering `circleOwnerState`, `readState`, `blue.catbird.partridge.mek`, and `authorRedaction`). Internal module filenames and command prefixes (`src/lib/labyrinth-ui.ts`, `commands::labyrinth_*`, sibling path `../../labyrinth`) retain their historical identifiers. Sessions holding retired `blue.catbird.labyrinth.*` or legacy wildcard Space scopes classify as `blocked_scopes` and must re-authorize; keep scope strings synchronized across `catbird-mls`, `CatbirdMLSCore`, Android, `catmos-cli`, and `nest`.
- **Post-OAuth QR Partridge handoff and P0 S4 alerts:** Secondary devices authenticate via standard AT Protocol OAuth (the experimental AS device-delegation extension is stripped) and complete archive unlock/device approval through the stateless hybrid-PQ QR Partridge rendezvous handoff (with explicit check-code verification) or 6-digit OTC / Passkey PRF (`rpId` `passkey.catbird.blue`) / 40-character recovery code. Unrecognized own-account devices, pending sibling approvals, and peer identity changes surface persistent top-level alerts via [src/lib/stores/security-alerts.ts](src/lib/stores/security-alerts.ts) and [DeviceSecurityBanner.svelte](src/lib/components/DeviceSecurityBanner.svelte).
