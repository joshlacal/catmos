# Catbird Chat onboarding, Spaces-locked backups and rebrand (2026-11-30)

Launch target: Dec 1 2026, alongside the ATProto Spaces release. Bookmark
`claude/catbird-chat-onboarding-20261130`, ctl task #116. Research maps from the
read-only pass live in the session scratchpad (`map/{gate,copy,routes,graph,recovery,verify}.md`).

## Why

Catmos inherited the iOS App Review rule "chat off until you opt in" (ctl #2). In a
dedicated chat app it means a new user signs in to a page telling them chat is off,
then has to find a settings page full of protocol jargon (Labyrinth, PRF, epochs,
CPace). There is no onboarding, passkey setup is buried, and nothing says the app is
built on the user's Bluesky follows.

## Product decisions (Josh, 2026-11-30)

1. **Chat is on after sign-in.** No opt-in. Signing in enrolls this device.
2. **ATProto Spaces is required.** If the PDS has no Spaces support there is no chat
   (hard block with a plain explanation). No chat-without-backup mode.
3. **"Labyrinth" leaves the UI.** User-facing name: **Encrypted backups on ATProto
   Spaces** (short: "encrypted backup"). Nothing fancy.
4. **Product name: Catbird Chat.** "Catmos" stays as the code/repo/bundle name only.
5. **New logo**: the round grey bird (already committed; `static/brand/bird-*.webp`,
   app icons regenerated).
6. **Voice**: fun and cute, but a serious Signal competitor for the web with full
   Bluesky integration. Short sentences, no jargon, warm. Never "MLS", "DID", "PDS"
   in primary copy (allowed in Advanced sections and small print, where "your Bluesky
   server (PDS)" is fine).

## Never change (contracts, pinned by tests)

OAuth scope strings and `REQUIRED_LABYRINTH_OAUTH_SCOPES`; NSIDs `blue.catbird.*`;
client_id `https://catmos.catbird.blue/oauth/client-metadata.json` and redirect URIs;
deep link `catmos://`; bundle identifier `blue.catbird.catmos`; passkey rpId
`passkey.catbird.blue` and PRF prefix; storage keys (`catbird:mls_opted_in:*`,
`catmos.mls.deviceId.*`, `catmos-prefs`, `catmos_content_root_key_did:*`,
`catmos:<did>:mls_db_key`); notification tag `catmos-${convoId}`; SW cache name;
exported function names containing `Labyrinth` (identifiers stay; only copy changes);
`labyrinth-ui.ts` filename; Tauri command names; `.catmos-*` CSS classes.

## Shared interfaces (all lanes code against these exactly)

### `src/lib/stores/enrollment.ts` (lane CORE)

```ts
export type ChatEnrollmentState =
  | 'idle'            // signed out / not started
  | 'checking'        // probing Spaces support + scopes
  | 'enrolling'       // registering this device
  | 'active'          // chat usable
  | 'record_pending'  // enrolled, PDS device record still saving (web retries); chat usable
  | 'needs_restore'   // account already has devices/backup: this device must be approved
                      //   or unlock the backup (recovery code / passkey / 6-digit pairing)
  | 'blocked_spaces'  // PDS lacks ATProto Spaces: hard block
  | 'blocked_scopes'  // missing OAuth scopes: one-click re-authorize
  | 'error';          // other failure: Retry
export interface ChatEnrollment {
  did: string | null;
  state: ChatEnrollmentState;
  message?: string;               // plain-English, user-facing
  missingScopes?: string[];
  firstDevice?: boolean;          // true = no other device and no existing backup
  protected?: boolean;            // has_recovery_code || has_passkey_prf
  status?: LabyrinthBackupStatusView | null;
}
export const chatEnrollment: Readable<ChatEnrollment>;
export function chatUsable(e: ChatEnrollment): boolean; // active | record_pending
```

### `src/lib/wasm.ts` additions (lane CORE)

```ts
// Single-flight per DID. Never throws; publishes into chatEnrollment and returns it.
export function ensureChatEnrolled(did: string, grantedScopes: readonly string[]): Promise<ChatEnrollment>;
// Re-read status/pending/devices and re-classify (after restore, passkey, recovery code).
export function refreshChatEnrollment(did: string): Promise<ChatEnrollment>;
```

### `src/lib/onboarding.ts` (lane CORE)

```ts
export function isWelcomeDone(did: string): boolean;   // localStorage catbird:welcome_done:<did>
export function setWelcomeDone(did: string, done: boolean): void;
```

Cleared on sign-out (sign-out retires this device, so the next sign-in needs setup).

### `src/lib/graph.ts` + `src/lib/components/FollowsOnChat.svelte` (lane GRAPH)

```ts
export interface FollowProfile { did: string; handle: string; displayName?: string; avatar?: string }
export function getFollowsPage(actorDid: string, cursor?: string, limit?: number):
  Promise<{ follows: FollowProfile[]; cursor?: string }>;          // public AppView, no auth
export function getChatPresence(dids: string[]): Promise<Map<string, boolean>>; // batched 5/call, cached
export function loadFollowsOnChat(actorDid: string, opts?: { sample?: number;
  onProgress?: (p: { checked: number; onChat: FollowProfile[] }) => void }):
  Promise<{ follows: FollowProfile[]; onChat: FollowProfile[]; totalFollows?: number; sampled: number }>;
export function openInvite(): Promise<void>; // Bluesky compose intent with invite text
```

`FollowsOnChat.svelte` props: `{ did: string; variant: 'onboarding' | 'picker'; onSelect?: (p: FollowProfile) => void }`.
Shows avatars of followed people already on Catbird Chat, a count, a graceful empty
state ("None of the people you follow are here yet. Invite them") and an Invite button.
Presence failure must degrade to just showing follows, never an error wall.

### `src/lib/components/BrandMark.svelte` (lane BRAND)

`{ size?: number; tile?: boolean }` renders `/brand/bird-256.webp` (srcset 512 for 2x),
`alt=""` + `aria-hidden` (wordmark carries the name). `tile` puts it on the soft sky
squircle used by the app icon.

## Flow

```
sign in ──► ensureChatEnrolled (background, never blocks sign-in)
   checking ─► blocked_spaces ─────────────► /welcome "Your server can't do encrypted backups yet"
            ─► blocked_scopes ─────────────► /welcome "One more permission" → auth.upgradeScopes(missing,'/welcome')
            ─► enrolling ─► active/record_pending ─► classify
                                     firstDevice  ─► /welcome: Hello → Your people → Protect → Done
                                     needs_restore ─► /welcome: Hello → Restore your history → (Your people) → Done
            ─► error ──────────────────────► /welcome error card with Retry (and a sidebar banner)
```

Redirect rule (`+page.svelte`, lane CORE): signed in and (`!isWelcomeDone(did)` or
state ∈ {blocked_spaces, blocked_scopes, needs_restore}) → `goto('/welcome', {replaceState:true})`.
Skipped in demo mode unless the demo scenario is a welcome scenario.

Classification (lane CORE, best available signals; document the gap):
`pending_approval` → `needs_restore`. Else use `status.archive_established` /
`recovery_needs_attention` (add the Rust-serialized fields to the TS
`LabyrinthBackupStatusView`; check semantics in `../catbird-mls/src/client/mod.rs:91`)
and `listRegisteredLabyrinthDevices` (`>1` active devices and archive not unlocked →
`needs_restore`). `firstDevice` = not pending and only this device. Never call
`setupLabyrinthRecoveryCode` (genesis) on a device classified `needs_restore`.

## /welcome steps (lane WELCOME)

Self-contained full-height shell like AuthScreen. Step dots (`<ol aria-label="Setup progress">`,
`aria-current="step"`), focus the step heading on change, `role=status` live regions for
progress, 44px targets, reduced-motion respected, one `<h1>` per step. Appearance
switcher in the footer like AuthScreen.

1. **Hello** — big BrandMark, "Hi, {displayName}!" / "You're in. Catbird Chat is private
   messaging for the people you follow on Bluesky." Shows setup progress
   (`checking`/`enrolling`) inline: "Setting up encryption on this device…".
2. **Your people** (`FollowsOnChat variant="onboarding"`) — "Your Bluesky follows are
   your contacts". "No phone number, no new address book. Anyone you follow on Bluesky
   can be a chat away." Avatars of follows already here + Invite.
3. **Protect your history** (first device) — "Never lose a conversation". "Your chats
   are backed up to your own Bluesky account with ATProto Spaces, end-to-end encrypted.
   Only your devices can unlock them." Primary: **Add a passkey** (web, when
   `detectPasskeyPrfCapability` says yes; same WebAuthn ceremony as the current settings
   page — move it into a shared helper `registerBackupPasskey(did)` in
   `src/lib/backup-actions.ts` so settings and welcome share it). Secondary: **Save a
   recovery code** (shows the 40-char code grouped, Copy + Download .txt, "I saved it"
   checkbox before Continue). Desktop: recovery code is primary, plus a note "Passkeys
   work in the web app at catmos.catbird.blue." "Skip for now" allowed (sidebar keeps a
   gentle reminder until protected).
3b. **Restore your history** (needs_restore) — "Welcome back". Choices: **Use your
   passkey** (web), **Enter recovery code**, **Pair with another device** (6-digit code
   shown here; "On your other device open Settings → Encrypted backup → Link a device and
   enter this code" — use live OTC start/complete), and a plain note about approving from
   the Catbird iPhone app. After success → `refreshChatEnrollment` → restore progress
   (backfill label) → Done.
4. **Done** — "You're all set", tiny celebratory bird moment (CSS only, reduced-motion
   safe), primary "Start chatting" → `/`. Sets `setWelcomeDone(did, true)`.

Blocked states render a single card with sign-out:
- `blocked_spaces`: "Your Bluesky server can't store encrypted backups yet" / "Catbird Chat
  keeps your history in ATProto Spaces on your own server. Yours ({pds host}) doesn't
  support Spaces yet. Once it does, sign in again and you're good to go."
- `blocked_scopes`: "One more permission" / "Catbird Chat needs permission to keep your
  encrypted backup in your Bluesky account." → Continue to Bluesky.

## Copy deck (shared vocabulary)

| old | new |
|---|---|
| Catmos (product) | Catbird Chat |
| Encrypted Chat & Labyrinth Backup | Encrypted backup |
| Labyrinth 1.1 Spaces history | encrypted backup on ATProto Spaces |
| Register Passkey PRF / Restore with Passkey PRF | Add a passkey / Restore with passkey |
| Generate 40-Character Recovery Code | Create a recovery code |
| 6-Digit Post-Quantum Device Pairing (CPace + ML-KEM-768) | Link a device (6-digit code); crypto names only in Advanced |
| Authorized Labyrinth Devices | Your devices |
| Mailbox Space / Mailbox Epoch | (Advanced only) Backup space / Backup version |
| Sync History Now | Sync now |
| Encrypted ready / Not set up for Catmos | On Catbird Chat / Not on Catbird Chat yet |
| older cached version of Catmos | older cached version of Catbird Chat |
| Spaces-enabled PDS | a Bluesky server with ATProto Spaces |

Sign-in screen: wordmark "Catbird Chat" with BrandMark; h1 "Private messages for the
people you follow"; subtitle "End-to-end encrypted chat that runs on your Bluesky
account. No phone number. No new contact list."; label "Your Bluesky handle"; button
"Continue with Bluesky"; three small trust points: "End-to-end encrypted" · "Backups
in your own account" · "Built on the AT Protocol".

Settings route moves to `/settings/backup` (old `/settings/labyrinth` redirects).

## Lanes and file ownership

| lane | owns |
|---|---|
| CORE | `src/lib/stores/enrollment.ts` (new), `src/lib/onboarding.ts` (new), `src/lib/wasm.ts` (all except `checkOptInStatus`), `src/lib/stores/auth.ts`, `src/routes/+layout.svelte`, `src/routes/+page.svelte`, `tests/device-record-retry.spec.ts`, `tests/wave2-stage2.spec.ts`, `tests/multi-device-and-security.spec.ts`, new `tests/enrollment.spec.ts`, `AGENTS.md` |
| WELCOME | `src/routes/welcome/**` (new), `src/lib/components/welcome/**` (new), `src/lib/backup-actions.ts` (new), `src/lib/dev/demo-harness.ts`, `src/lib/dev/fixtures.ts`, `src/routes/oauth/permission-callback/+page.svelte` |
| GRAPH | `src/lib/graph.ts` (new), `src/lib/components/FollowsOnChat.svelte` (new), `wasm.ts` `checkOptInStatus` only, `src/lib/mls-worker.ts` (presence only), `src-tauri/src/commands.rs` `check_opt_in_status` only, `src/lib/components/UserSearch.svelte`, `src/lib/components/NewConversationDialog.svelte`, new `tests/graph.spec.ts` |
| BRAND | `src/lib/components/BrandMark.svelte` (new), `AuthScreen.svelte`, `Sidebar.svelte`, `EmptyWorkspace.svelte`, `SettingsDialog.svelte`, `TabBlockedMessage.svelte`, `src/routes/settings/**` (move to `/settings/backup`), `src/routes/auth/callback/+page.svelte`, `src/lib/labyrinth-ui.ts`, `src/lib/chat-errors.ts`, `src/lib/notifications.ts`, `src/app.html`, `static/manifest.json`, `static/oauth/client-metadata.json` (client_name + logo_uri only), `src-tauri/tauri.conf.json` (productName, window title, bundle.icon list), user-facing strings in `src-tauri/src/commands.rs`/`mls.rs` (strings only, not `check_opt_in_status`), `tests/labyrinth-ui.spec.ts` |
