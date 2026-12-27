# Catmos desktop visual review · 23 December 2026

This pass brings the tighter conversation from study 2 into the existing Mac window. It keeps the 292 pt sidebar, translucent surfaces and 15 pt message text. Each incoming group of messages has one name above the first bubble, with a portrait beside it. The running app fits the same four messages into 340 pt, freeing 261.5 pt for earlier history. Use the Names page of the comparison to check a group, a quoted reply and a direct conversation together.

## Evidence and scale

The review uses the native Rust desktop app with its offline fixture. Local evidence paths below are relative to `~/Documents/Codex/2026-12-23/catmos-design/native/`. The design brief is `../hybrid/Catmos-hybrid.md` with the additional requirement that sender names sit outside the bubbles.

| Evidence | File | Pixels | Scale at a 1200 × 800 pt window |
| --- | --- | --- | --- |
| Approved visual reference with name placement | `target.png` | 1536 × 1024 | 1.28 px/pt |
| Previous native app at `6680b282` | `iterations/baseline.png` | 2400 × 1600 | 2 px/pt |
| Final native app | `workspace-dim.png` | 2400 × 1600 | 2 px/pt |

The primary view is Catbird Lounge in Dim with the default Catbird accent, the conversation list visible, Details closed and the thread at the bottom. The renderer uses logical points. For a common coordinate system equivalent to 1200 × 800 CSS pixels, divide the reference coordinates by 1.28 and native coordinates by 2. This is an AppKit window with GPUI rendering. There is no browser or CSS layout. Some secondary captures include an extra point of window height. Exact pixel dimensions and checksums are in `verified.txt`.

- `reference-check.pdf` page 1 compares the full windows at the same scale. Page 2 aligns crops of the same messages, including the sender line, link, reactions, outgoing timestamp and voice note.
- `Catmos-before-and-after.pdf` lets the reader switch between native builds and inspect Names, Details, Narrow, Light and True Black. The Names page is also available as `Catmos-names.png`.
- `measure.py` reads the native captures. `measurements.json` records the distance from the center of the Today divider to the bottom of Bob’s voice note. Extra demo history above Today is excluded.

| Native measurement | Before | After |
| --- | ---: | ---: |
| Four messages under Today | 601.5 pt | 340 pt |
| Alice’s one-line follow-up | 65.5 pt | 30 pt |
| Default sidebar width | 292 pt | 292 pt |

The four-message sample is 43.5% shorter. The reference estimated about 331 pt. The extra 9 pt preserves readable spacing around the names, preview and controls. Consecutive bubbles from one sender are 4 pt apart. A new group has 10 pt of separation. The reply arrow and author sit above the bubble while the excerpt stays clickable inside. The direct conversation uses its header to identify the other person.

## Comparison history

| Finding | Change | Post-fix evidence |
| --- | --- | --- |
| The original link duplicated its address. Separate status rows, large insets and a wrapped voice player left little room for history in `iterations/baseline.png`. | Align timestamps and receipts with the message where they fit. Show a matching trailing URL once in a titled preview, preserve the original for copying and keep playback controls together. | `workspace-dim.png`, `reference-check.pdf` page 2 |
| The first compact pass in `iterations/first.png` still used initials and thin demo history. Group and reply attribution needed separate checks. | Use available portraits with initials as fallback. Seed previous messages, a quoted exchange and a direct conversation. Keep sender and quoted author above the bubble. | `workspace-dim.png`, `reply-thread.png`, `direct.png`, `back-to-lounge.png` |
| The bright outgoing fill and colored text needed more contrast across themes. | Adjust both gradient ends, incoming links and the encryption label. Test those color pairs at 4.5:1 or better across all seven accents and three appearances. | `workspace-light.png`, `workspace-black.png`, `workspace-sunrise.png`, theme tests |
| Opening Details at 720 × 520 pt shortened the room title and collapsed the security section in `iterations/detailsmin.png`. The app title was clipped at the intermediate width in `iterations/split.png`. | Keep at least 400 pt for chat. Let Details take the sidebar’s place when needed. Preserve scrollable sections, simplify the compact header and show the sidebar again when space allows. | `details-minimum.png`, `narrow-sidebar.png`, `split-light.png` at 960 × 660 pt, `details-dim.png` |
| A side action bar competed with message content at minimum width. | Open actions below the selected message and keep reactions and the reply draft accessible. | `narrow-menu.png`, `narrow-reactions.png`, `narrow-reply.png` |
| Search used initials for rooms with available artwork in `iterations/search-initials.png`. | Reuse the same cached pictures and fallback as the sidebar. | `search.png` shows matching portraits and the Release Ops initials. |

No unresolved high or medium priority visual findings remain in the reviewed states. The sign-in, welcome, settings and backup screens are captured in `auth.png`, `welcome.png`, `settings.png` and `backup.png`.

## Artwork

The Catbird artwork comes from the main branch’s `Catbird/Resources/AppIcon.icon` at Catbird change `24b0715f0`. The desktop assets include two WebP portrait sizes, four PNGs, ten macOS icon renditions and seven Windows icon sizes. The seven generated demo images in `crates/catmos-gpui/assets/demo/` only illustrate offline fixtures. Normal conversations use their own available images or initials.

## Reproduce and verify

From this repository with the shared build coordinator identity set, use the pinned Rust toolchain.

```sh
export PATH="$(dirname "$(rustup which rustc)"):$PATH"
export CMAKE_POLICY_VERSION_MINIMUM=3.5 LIBOPUS_NO_PKG=1
~/.cargo/bin/ctl run --slot cargo -- cargo fmt --all -- --check
~/.cargo/bin/ctl run --slot cargo -- cargo clippy --locked --workspace --all-targets -- -D warnings
~/.cargo/bin/ctl run --slot cargo -- cargo test --locked -p catmos-desktop-core -p catmos-gpui
~/.cargo/bin/ctl run --slot cargo -- cargo run --locked -p catmos-gpui -- --demo
```

Select Film Club to check a quoted reply, Alice to check direct messages, then Catbird Lounge to check grouping. Open search and compare the portraits. Open Details, narrow the window, hover the voice note and open its actions. The reaction picker and Reply each have a separate capture. To start directly at minimum size, set `CATMOS_GPUI_DEMO_SCREEN=inspector` and `CATMOS_GPUI_DEMO_SIZE=720x520` on the demo command. Use `CATMOS_GPUI_DEMO_THEME=light` or `true_black` to compare appearances.

The format check and workspace Clippy passed. All 51 desktop-core tests, 78 GPUI library tests and 9 integration tests passed. The headless tests in [integration_headless.rs](crates/catmos-gpui/tests/integration_headless.rs) check label and bubble bounds, grouping, conversation switching, long content, delivery failure, a growing draft and voice controls with a synthetic clip. The final debug build and the copy used for all 19 Retina captures have matching SHA-256 hashes. The capture logs contain no panic or error entries.

The existing Apple debug linker warning about the size of `__eh_frame` appeared on both builds. This review covers the offline macOS demo. Live profile downloads, signed-in messaging, installers and other operating systems were outside the review.

final result: passed

## Unread conversations · 26 December 2026

Select **Unread** under the sidebar search field to catch up without closing the current thread. The number beside Unread counts chats that match the search, including muted chats. The badge beside each row counts individual messages. Opening a chat clears its unread count through the existing selection behavior, leaving the thread open while its row leaves the filtered list.

To reproduce in the offline workspace demo, start in **All chats** and check that Catbird Lounge stays pinned. Select **Unread** and check that Alice and the muted Release Ops room appear, with badges of 2 and 5. Searching for “Lounge” should offer **Clear search**. Clearing the search should return to those two unread chats. Open both chats and use **Show all chats** to restore the sidebar without switching away from the last room. Release Ops deliberately shows the demo’s paused conversation banner.

Press **⌘F** on macOS or **Ctrl+F** on Windows and Linux to find chats. Add **Shift** to toggle Unread. Use the arrow keys to highlight Alice or Release Ops without clearing either badge, then press **Enter** to open the highlighted chat. Press **Escape** in the search field to clear a query. In a 720 × 520 pt window with Details open, Find should reveal the sidebar. Open Release Ops and confirm that its paused notice stays inside the chat pane. Pressing Enter again should leave Alice unread.

The native macOS captures are in the local review workspace under `artifacts/polish/`. Compare `all.png` and `unread.png` in Dim, then `empty.png` in Light. Check the control at 720 × 520 pt in True Black in `small.png`. These checks use seeded data and do not exercise live delivery or read receipts.

## Finding messages in the current chat · 26 December 2026

Choose the magnifying glass in the conversation header or press **⌥⌘F** on macOS or **Ctrl+Alt+F** on Windows and Linux. This searches the messages already loaded in the current chat, including voice transcripts, image descriptions and link previews. To look across chats, use the command palette with **⌘K** or **Ctrl+K**.

In the offline Catbird Lounge demo, type “voice” to find three messages. Starting at the end of the chat should highlight the voice transcript, the most recent match. Press **Enter** for the next result and **Shift+Enter** to go back. The arrows beside the count do the same thing. Press **Enter** to wrap to Bob’s earlier question. Click **×** or press **Shift+Escape** to stay there, or press **Escape** to return to your original reading position. Repeat with a draft in the composer and confirm the draft still has focus afterward.

Open Details at 720 × 520 pt and repeat the search. The finder should fit beside Details and leave the sidebar hidden. Type “vioce” to check the empty result, then reopen the finder to replace the selected text. Switch chats and verify that the finder closes.

## Reading image descriptions · 26 December 2026

A photo’s description appears in the conversation above the image. The sender’s text stays visible while the image loads or if it cannot be opened. A blank description leaves the photo on its own.

In the offline demo, open Details at 720 × 520 pt. Press **⌘F** or **Ctrl+F**, type “Walks” and press **Enter**. Check that the composer has focus in Weekend Walks. Press **⌘I** or **Ctrl+I** to reopen Details, then **⌥⌘F** or **Ctrl+Alt+F** and type “lamppost”. This word appears only in the photo description. Check for one match and verify that the description wraps inside the chat, above the photo. **Escape** should return focus to the composer.

## Reviewing a photo before sending · 26 December 2026

In the message field, choose **Attach image** or press **⌘O** on macOS or **Ctrl+O** on Windows and Linux. Check that the whole photo fits in the preview. A long filename should shorten on screen and remain available by hovering over the thumbnail. The description field takes focus so you can describe the image separately from your caption. **Tab** returns to the message and **Shift+Tab** goes back to the description. **Esc** or **Remove image** removes the attachment and its description while keeping the message draft.

Set `CATMOS_GPUI_DEMO_SCREEN=attachment` when launching with `--demo` to review the bundled winter photo and a caption offline. Repeat at `CATMOS_GPUI_DEMO_SIZE=720x520`. Type a description, switch between the fields and cancel the file picker while choosing a replacement. The first photo and description should still be there. Remove the image and check that the caret returns to the original caption. The offline sample cannot send images.

## Reviewing Bluemoji as a private image · 26 December 2026

Run the desktop app with `--demo` and open a chat. Choose the smile button next to Attach Image, or focus the message field and press **⇧⌘E** on macOS or **Ctrl+Shift+E** on Windows and Linux. Type **catbird** and check that the picker waits for **Search** or **Enter**. The demo uses only a bundled sample. A different query should show an empty state.

With a result selected, press **Enter** or choose its image. The normal photo preview opens with an editable description and the message draft remains separate. Press **Tab** to go to the message, **Shift+Tab** to edit the description or **Esc** to remove the image. To cancel before selecting, press **Esc** inside the picker. Changing chats or accounts discards the query and results.

Outside demo mode, submitting a query makes an anonymous public read from moji.blue and shows up to four static images. The client accepts PNG or WebP and re-encodes the pixels as PNG. The search term is visible to that service. The app does not send the conversation, caption or account credentials with the search. It checks the source item, aliases, labels returned by the service, content identifiers and image limits before displaying results. The picker shows the source account identifier, including for historical records whose imported key differs from the displayed name. It discards unsupported or unverifiable results. **Cancel** stops pending work, but cannot retract a query already sent. **Retry** resubmits only when you choose it or press Enter. A selection is staged for the existing encrypted image flow. There is no public emoji upload or custom sticker message format.

At 720 × 520 pt, try a word other than **catbird**, then replace it with **catbird**. The button changes from **Search** to **Review** after you submit a match. Check that the source reads **Bundled sample**, press **Review**, and cancel with **Esc**. Verify that the original caption is unchanged. The same keyboard shortcut toggles the picker from the search field. Find the shortcut in Settings under Shortcuts.
