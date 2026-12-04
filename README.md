# catmos

Cross-platform end-to-end encrypted MLS messaging client for the AT Protocol, shipping as both a **Tauri desktop app** (native Rust `catbird-mls` over SQLCipher) and a **browser web app** (`catbird-mls-web` WebAssembly over encrypted OPFS `sqlite3mc`) from one shared SvelteKit frontend.

## Features

- **Post-quantum MLS (`0x0010`):** OpenMLS `0.10.0-rc.1` (`MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519`) 1:1 and group conversations, device approval/revocation, and OPFS storage generation `2026-12-pq0010`.
- **Encrypted group invite links (`#22`):** Create, rotate, revoke, preview, and redeem `/join` encrypted group invite links (open, admin-approval, and allowlist modes) and resolve pending join requests on both desktop and web.
- **Labyrinth E2EE history backup (`#24`):** AT Protocol Spaces message history sync and guided recovery (40-character recovery codes, Passkey PRF, and 6-digit PQ device pairing) with full OAuth mailbox Space scope support.

## Quickstart

See [AGENTS.md](AGENTS.md) for Node, Rust, and `wasm-pack` toolchain requirements:

```bash
npm install
npm run dev          # SvelteKit web dev server
npm run tauri dev    # Tauri desktop app (Rust IPC + SvelteKit)
npm run check        # TypeScript + Svelte type check
```

## Block permissions

The desktop and browser apps request permission to create block records. The CLI uses the same registered OAuth client and can also request permission to delete those records. Existing sessions keep their granted permissions. To remove a block with a CLI profile that only has creation permission, sign in again with a CLI version that requests block removal, then retry the command.

## Security

See [SECURITY.md](SECURITY.md) for vulnerability reporting and coordinated disclosure.
