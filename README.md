# Catbird Chat (catmos)

Cross-platform end-to-end encrypted MLS messaging client for the AT Protocol, shipping as both a **Tauri desktop app** (native Rust `catbird-mls` over SQLCipher) and a **browser web app** (`catbird-mls-web` WebAssembly over encrypted OPFS `sqlite3mc`) from one shared SvelteKit frontend.

## Features

- **Post-quantum MLS (`0x0010`):** OpenMLS `0.10.0-rc.1` (`MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519`) 1:1 and group conversations, device approval/revocation, and OPFS storage generation `2026-12-pq0010`.
- **Encrypted group invite links (`#22`):** Create, rotate, revoke, preview, and redeem `/join` encrypted group invite links (open, admin-approval, and allowlist modes) and resolve pending join requests on both desktop and web.
- **Labyrinth E2EE history backup (`#24`):** AT Protocol Spaces message history sync and guided recovery (40-character recovery codes, Passkey PRF, and 6-digit PQ device pairing) with full OAuth mailbox Space scope support.

## Run a development build

From the `catmos` directory, use Node 24.22.1, npm 12.2.1 and the Rust version in [rust-toolchain.toml](rust-toolchain.toml). Place `catbird-mls-web` and the Rust repositories named in [the input manifest](scripts/qualified-inputs.json) alongside `catmos`. The browser package requires `wasm-pack`.

```sh
npm ci
npm run build:wasm:dev
npm run dev
```

Open the local address printed by Vite. To run the desktop app instead, stop Vite and run `npm run tauri:dev`. Tauri starts its own frontend server. When rebuilding brand tokens with Pkl and jq outside the standard workspace, point `CATBIRD_BRAND_TOKENS` at the workspace’s `docs/brand/tokens/Catbird.pkl`.

For a release build, use the qualified sibling revisions and run `npm run build:wasm`. See the [build and verification commands](AGENTS.md#build-and-check).

## Block permissions

The desktop and browser apps request permission to create block records. The CLI uses the same registered OAuth client and can also request permission to delete those records. Existing sessions keep their granted permissions. To remove a block with a CLI profile that only has creation permission, sign in again with a CLI version that requests block removal, then retry the command.

## Security

See [SECURITY.md](SECURITY.md) for vulnerability reporting and coordinated disclosure.
