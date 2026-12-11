# Catbird Chat maintainer guide

Catbird Chat (`catmos`) uses the same SvelteKit interface for its Tauri desktop app and browser app. Both use the Catbird Messaging Layer Security (MLS) SDK. Follow the [development setup](README.md#run-a-development-build) to install dependencies and generate the browser package.

## Build and check

Run these commands from the `catmos` repository. The Node and npm versions are pinned in [.node-version](.node-version) and [package.json](package.json). The Rust toolchain is pinned in [rust-toolchain.toml](rust-toolchain.toml).

```sh
npm run check         # Svelte, TypeScript and service worker
npm test              # Node test suite
npm run check:rust    # locked Cargo check in src-tauri
npm run build         # build the static frontend
npm run tauri:build   # verify qualified inputs and package the desktop app
```

For native backend tests, run `cargo test --locked` from `src-tauri/`. Use the shared machine's Cargo slot for Rust builds and tests.

The desktop packaging hook runs `npm run verify:inputs` before bundling. It checks the sibling revisions, Cargo and npm locks and generated WebAssembly files against [the qualified inputs](scripts/qualified-inputs.json). Build the release WebAssembly package to match this manifest. The development build with debug symbols serves local iteration.

## Trace a desktop or browser call

Start at the Svelte store for the feature in [src/lib/stores](src/lib/stores). Stores call the shared [runtime bridge](src/lib/wasm.ts), which selects desktop when the window has `__TAURI_INTERNALS__`. The [Tauri bindings](src/lib/tauri.ts) define frontend command types and desktop wrappers.

| Responsibility | Desktop | Browser |
| --- | --- | --- |
| Dispatch | Tauri registers command handlers in [lib.rs](src-tauri/src/lib.rs). [commands.rs](src-tauri/src/commands.rs) handles frontend requests. | A dedicated [worker](src/lib/mls-worker.ts) owns the WebAssembly instance and accepts calls over Comlink. |
| Messaging and local history | [TauriMlsManager](src-tauri/src/mls.rs) opens a native `CatbirdMlsClient` for the signed-in account. It uses SQLCipher for local chat storage. | The worker opens `WasmMlsClient` from the sibling `catbird-mls-web` package. Chat state uses encrypted SQLite in the browser’s origin private file system. |
| Sign-in | [Petrel OAuth](src-tauri/src/auth.rs) stores session material in the encrypted `oauth` directory. Its encryption key lives in the OS keyring. | The worker uses `WasmAuthClient` and IndexedDB for OAuth secrets and proof-of-possession keys. |
| API models | The native backend depends on Petrel and PetrelCatbird through sibling Cargo paths. | TypeScript uses the declarations generated with the WebAssembly package. |

Vite resolves the browser package with [wasm-package.ts](scripts/wasm-package.ts). Production requires the sibling `catbird-mls-web/pkg` JavaScript and WebAssembly. In development the resolver can use a local standalone copy when the sibling JavaScript is absent. [tsconfig.json](tsconfig.json) lists both declaration paths. To find the current command set, start at the exported bridge function and follow its desktop handler and browser worker method.

## Labyrinth and Spaces gate

- Catbird Chat (codename catmos) enrolls automatically after every sign-in (login or restore, web or Tauri). The auth store calls `ensureChatEnrolled(did, grantedScopes)` (`src/lib/wasm.ts`) once per sign-in; it is single-flight, never throws and never blocks sign-in. Its outcome is published in the `chatEnrollment` store (`src/lib/stores/enrollment.ts`): `checking`, `enrolling`, `active`, `record_pending`, `needs_restore`, `blocked_spaces`, `blocked_scopes`, `error`. Chat UI initializes only when `chatUsable` (active or record_pending); `+page.svelte` sends new, blocked and needs-restore accounts to `/welcome` (`src/lib/onboarding.ts` keeps the per-account welcome-seen flag, UI only).
- Spaces support on the PDS is required: the direct PDS probe fails closed, and `blocked_spaces` leaves the marker unset and never initializes WASM. `evaluateSpacesGateForUi(pdsSupportsSpaces, grantedScopes)` returns `missingScopes` and a message; missing scopes give `blocked_scopes` and open no client; the default `upgradeScopes` return target is `/welcome`.
- The opt-in marker is now only an internal "enrolled on this device" flag, not a user choice: `isMlsOptedInForDid` / `setMlsOptedInForDid` (`src/lib/labyrinth-ui.ts`) on web, `<data_dir>/mls-opt-in/<sha256(normalized_did)>.enabled` on desktop (`src-tauri/src/mls.rs`). Marker set and nothing owed means no `enrollUnifiedDevice` call; a failed PDS device-record write keeps the marker and retries (`record_pending`); a hard failure clears it. Sign-out and account delete clear the marker, welcome flag and store.
- `REQUIRED_LABYRINTH_OAUTH_SCOPES` in `src/lib/labyrinth-ui.ts` lists the required `nest` + `catbird_mls` Labyrinth/device scopes: `atproto`, `blob:*/*`, `repo:blue.catbird.labyrinth.mailboxKeys`, `repo:blue.catbird.chat.device?action=create`, `repo:blue.catbird.chat.deviceRevocation?action=create`, and the explicit Labyrinth Space scopes (`space:blue.catbird.labyrinth.mailbox?action=...&manage=delete` including `circleOwnerState` + `readState`, and `space:blue.catbird.labyrinth.conversation?action=...&collection=blue.catbird.labyrinth.mek` including `authorRedaction`). A session granted only the retired `space:...mailbox?manage=create&manage=delete` and `space:...conversation?authority=*` forms reports the Space scopes missing and must re-authorize; `tests/labyrinth-ui.spec.ts` pins this. Change the strings only together with `catbird-mls`, CatbirdMLSCore, Android and nest.
