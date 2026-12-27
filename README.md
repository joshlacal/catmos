# Catbird Chat (catmos)

Cross-platform end-to-end encrypted MLS messaging client for the AT Protocol, shipping as both a **Tauri 2 desktop app** (native Rust `catbird-mls` over SQLCipher) and a **browser web app** (`catbird-mls-web` WebAssembly over encrypted OPFS `sqlite3mc` VFS) from one shared SvelteKit frontend.

## Features

- **Post-quantum MLS (`0x0010`):** OpenMLS `0.10.0-rc.1` (`MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519`) 1:1 and group conversations, device approval and revocation, encrypted reactions, and OPFS storage generation `2026-12-pq0010`.
- **Partridge E2EE history backup (`#38`):** AT Protocol Spaces (`blue.catbird.partridge.*`) message history sync and guided recovery (40-character recovery codes, Passkey PRF on `passkey.catbird.blue`, 6-digit PQ device pairing, and post-OAuth stateless hybrid-PQ QR Partridge handoff), plus persistent device-security banners and peer safety-number re-pinning.
- **Encrypted group invite links (`#22`):** Create, rotate, revoke, preview, and redeem `/join` encrypted group invite links (open, admin-approval, and allowlist modes) and resolve pending join requests on both desktop and web.
- **Resilient sync and WCAG 2.2 AA UI (`#36`):** Explicit WebSocket lifecycle tracking with reconnect and slow background reconciliation, WCAG 2.2 AA contrast tokens, labeled dialogs and form controls, and focusable main landmarks with a visibility-aware skip link.

## Run a development build

From the `catmos` directory, use Node `24.22.1`, npm `12.2.1`, and the Rust toolchain pinned in [rust-toolchain.toml](rust-toolchain.toml). Place `catbird-mls-web` and the sibling Rust repositories named in [scripts/qualified-inputs.json](scripts/qualified-inputs.json) (`Petrel`, `PetrelCatbird`, `catbird-mls`, `catbird-atproto`, `labyrinth`) alongside `catmos`. Building the browser package requires `wasm-pack`.

```sh
npm ci
npm run build:wasm:dev
npm run dev
```

Open the local address printed by Vite. To run the native Tauri 2 desktop app instead, stop Vite and run:

```sh
export CMAKE_POLICY_VERSION_MINIMUM=3.5  # required for audiopus_sys under CMake 4.x
npm run tauri:dev
```

Tauri starts its own frontend dev server. When rebuilding brand tokens with Pkl and `jq` outside the standard monorepo layout, point `CATBIRD_BRAND_TOKENS` at `docs/brand/tokens/Catbird.pkl`.

For a release build, check out the qualified sibling revisions and run `npm run build:wasm` before bundling. See [AGENTS.md](AGENTS.md#build-and-check) for verification and Cargo-slot commands.

## Browser integration tests

Run the headless Chromium browser integration suites (`tests/browser/browser-session-callbacks.mjs`, `tests/browser/browser-session-chains.mjs`, `tests/browser/browser_key_vault.mjs`, and `tests/browser/gateway-admission.mjs`) directly from `catmos`:

```sh
npm ci
npx playwright install chromium
npm run test:browser
```

To run the gateway runtime fixture suite against a live synthetic gateway manifest, point `CATBIRD_MLS_WEB_PKG` at a built `catbird-mls-web/pkg` directory (defaults to `../catbird-mls-web/pkg`):

```sh
CATBIRD_MLS_WEB_PKG=../catbird-mls-web/pkg node tests/browser/gateway-runtime.mjs /absolute/gateway/manifest.json
```

## Block permissions

Desktop, browser, and CLI builds share the registered Catmos OAuth client (`https://catmos.catbird.blue/oauth/client-metadata.json`) and request OAuth permission to both create and delete `app.bsky.graph.block` records (`create_block`, `delete_block`, and `list_own_blocks` across Tauri and WASM). Existing sessions retain the scopes granted when they signed in; sessions authorized before unblock parity that only hold block-creation permission must re-authorize once before removing a block.

## Security

See [SECURITY.md](SECURITY.md) for vulnerability reporting and coordinated disclosure.
