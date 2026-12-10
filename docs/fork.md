# WeeChatRS fork

The fork reads Matrix room, thread and message metadata through the WeeChat Relay API. The Matrix plugin advertises capabilities and identity in buffer local variables and line tags. On Matrix, notify level 3 can supply a highlight unless the line carries `self_msg`, `no_highlight`, or `notify_none`. The relay's explicit highlight flag is authoritative.

## Layout

- `src/fork/mod.rs` holds the fork state attached to `WeeChatApp`.
- `src/fork/matrix/keys.rs` defines connection- and account-scoped keys. `meta.rs` decodes tags and local variables and keeps metadata alongside the app's retained buffer and line IDs. `relay.rs` applies Matrix line changes.
- `src/fork/ui/` dispatches sidebar, nicklist, chat row, composer and side panel extensions. The default dispatchers leave the upstream widgets and actions in place.
- `src/fork/read_state.rs` resolves saved read positions against retained rows after relay reconnects.
- `src/fork/session.rs` stores durable fields in eframe's `fork` settings object. The first load imports the previous fork's read markers and last chat. It ignores the old list of cleared buffer names.
- `src/fork/tests/` provides relay fixtures and the hook inventory.

Settings import skips individual malformed legacy read markers. If the stored settings still cannot be read, the session leaves the original value untouched and disables app settings saves. A dismissible notice shows the path to the timestamped copy of the raw value beside `app.ron`, or reports a backup failure.

Use `RoomKey` and `ThreadKey` when resolving a conversation across relay reconnects. Relay IDs identify the current buffer or row only. An event lookup can return several rows from the same event. Room and thread lookups use the Matrix `server` local variable and the own MXID advertised as `nick` by its server buffer. A thread can find its parent room and roster in that account. When a different MXID appears under the same alias, the previous user's drafts stay with their original login. Read positions written for a verified MXID follow that login. Older Matrix markers without a login are kept in storage and are only used for buffers without a verified MXID.

### Added files outside src/fork/

- `docs/fork.md`

## Credentials

Autoconnect and **Connect** check the wallet regardless of the Save password boxes. On KDE the lookup tries KWallet 6, then KWallet 5 if the first endpoint is unavailable. For WeeChat relay profiles it checks `label@host` before the shared legacy `host:port` key. After both miss, it reads Secret Service in the same order as a read-only fallback. A hit uses the password directly and leaves both stores untouched. When both wallet keys miss and no Secret Service is present on the bus, lookup confirms the miss and connects without a password.

Lookups retry in the background after 1, 2, 4, 8 and 16 seconds, then every 16 seconds. After 12 seconds, a provider call that is still pending counts as busy. The next tick checks the same request, and both session connection choices are available while waiting. KWallet retries also reuse its outstanding unlock request. A declined KWallet unlock is shared across profiles until an explicit retry or a new wallet service takes over. Dismissing a Secret Service unlock ends that profile’s attempt and leaves the session actions available. Connect starts a new attempt. An unavailable wallet shows a short reason in Connections and in an empty chat view. The tooltip and log carry the provider detail.

**Enter password for this session…** opens a separate modal for that connection. The action is disabled while a connection form or another password prompt is open. **Connect without a password** starts the connection immediately. Either action cancels the current retry. Session passwords stay in memory until app exit or profile deletion. Renaming a connection keeps its session password. Changing the backend, address, TLS settings, login identity, or active SSH route clears it. SSH passwords also depend on the SSH server and its login settings.

Edit opens with empty masked password fields. When a Save password box is checked, Save writes a password entered in that form as the raw value under the connection’s own key. Saving edits with untouched fields leaves the wallet alone unless you clear a previously checked Save password box. If the form changes the saved key and the last lookup found the password under that key, a note under the password field tells you whether the password stays under the old key or Save will remove it. A label change still uses the shared legacy `host:port` password.

Opening Edit suspends that profile’s pending lookup. Cancel and closing Connections resume it. Save resumes the lookup if the full route is unchanged. An autoconnect lookup resumes only if Auto-connect is still checked. A pending manual Connect retains its intent.

Clearing a previously checked box removes that profile’s wallet entry. For SSH it clears both the split and combined address keys when a migration was interrupted. The shared relay `host:port` key is kept until deletion of the last profile for that endpoint. Save completes all requested writes before running deletions. It rolls back its attempted writes if the provider reports a failure and leaves the edit form open with the error.

Legacy SSH profiles keep their old address fields until the saved secret has moved. If the app stops before saving settings, its next lookup also checks the new key. Profile deletion waits for the store's reply. A later deletion failure restores earlier entries and keeps the profile available for retry.

Jirafeau resumes a waiting upload when its credentials arrive and the original destination is still current. A read error is logged and the affected password defaults to empty. The result is cached for the session.

## Text

Matrix message rendering keeps emoji graphemes whole across ANSI styles and uses the complete Twemoji asset key. The fork also works around an upstream egui wrapping defect in styled messages. An oversized token can make a continuation reuse the first line’s indent and move later rows left. The affected text run falls back to character breaks. This fix also applies to IRC and is a candidate for upstream. Matrix authors and nick lists use the same styled name renderer. It reserves the image's space while it loads and reveals the full name on hover when it is elided. Call `fork::ui::text::layout_name` with a styled job and a width, then paint the returned layout with `NameLayout::show`. On the first Matrix view, the frame dispatcher checks installed system fonts for missing glyphs and can append one face to the Matrix chat font stack. The selected font and bundled fallbacks retain their order.

Matrix names use the line's sender tag and room roster, with short qualifiers for duplicate names and IRC bridge networks. The sender column measures the same styled spans used to draw each name. Long names wrap inside a responsive cap that also respects the prefix limit. Grouped rows reuse the column and require the same resolved sender. The room timeline, reply cards with a retained target, and the thread pane use the same room identity model.

## Matrix replies and threads

Pending replies resolve the original room and event when sent. Thread drafts follow their thread keys and the pane only appears beside the parent room. If an older settings file remembers a thread, startup selects its parent room. A replaced room keeps the draft and displays why sending is unavailable. Enter submits the focused composer and Shift+Enter inserts a newline. Multiline drafts require the relay buffer to advertise multiline input. The thread composer supports WeeChat’s default `weechat.look.command_chars` setting only.

The room and thread timelines share a cached reply-card projection for their visible lines. The thread pane measures its transcript when the content or layout changes and draws only the groups in the viewport. The thread clears its activity when the newest thread message is visible in a focused window. While the thread composer has focus, pasted images and dropped files use that thread. The pane’s **Attach file…** button uses the same destination. A missing thread shows a reason and keeps the room untouched. The two timelines share the inline media cache, and the thread row menu supports deleting your own Matrix messages. Click a reply card to jump to the quoted message when its row is available.

## Edit menus

The room and thread composers route menu paste through their keyboard paste handlers. A reply accepts multiline text in its own draft. Pasting an image shows a preview for the targeted room or thread and requires an explicit Send. The room command picker yields to both those flows. The thread composer keeps its edit menu and does not offer commands.

Escape first goes to the focused editor if IME composition is active. Otherwise it dismisses the quick switcher first, then the active mention or command picker, then the foremost remaining chat control such as a context menu, member profile, or pending reply. Then Escape closes the visible thread pane and returns focus to the room composer. Reopening the thread restores its draft. When no chat control handles Escape, upstream shortcuts still apply.

## Chat layout

The buffer list, nick list and thread pane share one width budget. The chat keeps at least 45% of the window up to a 480-point minimum, with a 360-point floor where the window permits. At narrow widths the side panels shrink for the current frame and the nick list hides below 1,000 points when the buffer list is visible. The saved widths return on wider windows. Compact rows reserve at least 55% for messages and give them room for 40 monospace characters where space permits. The thread pane has priority among the side panels and stays open in memory when it loses its slot, keeping its draft. Panels wait for 24 points of extra space before returning. Compact chat rows keep reply cards, image previews, author rendering and the row menu.

On startup the remembered chat can replace the interim selection until its connection supplies the first complete buffer list. Typing in the composer or selecting a chat dismisses the pending restore. The buffer list reveals a restored chat once. If needed, it opens the chat’s network group.

## Send follow

A local send resumes bottom-follow in its own transcript. Matrix composed messages resume following when the relay accepts the input. Focused, painted rows determine when this flow advances the read position.

Buffer-addressed WeeChat relay requests use the socket generation that supplied the displayed buffer map. Requests queued for an earlier socket are dropped. If the GUI still has the previous map when you submit a message, the composer keeps your draft.

Queued WeeChat relay events belong to the connection handle that forwarded them. Reconnecting a profile discards events from its superseded handle, including a late disconnect or buffer response. Relay payloads and paging deadlines also use the same authenticated socket generation as writes, so late history markers cannot complete a request on a newer socket.

Closing a relay buffer or reconnecting cancels pending paste actions, generic file shares, and `/np` and `/sysinfo` results for that destination.

## Read positions

A WeeChat relay chat becomes read when its newest relay row is visible in a focused window in the normal timeline. Opening or restoring the chat, scrolling the sidebar, staying scrolled up, or seeing the tail in text search leaves the badge alone until the tail is painted in focus in the normal timeline. Day separators, paging labels and local notices do not count as relay rows. WeeChat-filtered rows you choose to hide are skipped. The thread pane marks its own thread read. The unread divider keeps its starting position for the visit so you can scroll back to it. WeeChat can also report a read position directly. When the tail is read, the chat’s Mentions badge clears even if older highlights have dropped out of the retained history.

With **Sync read state with WeeChat** enabled, a read chat with unread activity earns one hotlist clear. The clear can still go out after you switch chats or lose focus. Before sending it, the GUI checks that the painted tail is still current and that the relay socket is the same. Visiting an already-read chat with no hotlist entry avoids the clear.

With **Follow in WeeChat** enabled, WeeChat switches to the selected chat after you see its newest row in a focused window. The switch travels with the hotlist clear when one is due. Relative commands such as `/buffer +1` and `/print -current` act on WeeChat’s current buffer, which follows the GUI once the chat has been seen.

Saved read markers expire after 180 days without seeing their buffer, with a maximum of 4,096 markers. Deleting a connection profile drops its saved positions and remembered chat.

## Matrix history

Paging stops when a room reaches WeeChat's retained line limit or a fetch confirms that older history displaced previously retained events. The durable fix for gaps at the retention limit belongs in the Matrix plugin. An unanswered paging command expires after 20 seconds. **Retry** refreshes the retained lines before paging is available again. The paging command, tagged refresh and deadlines use the socket that supplied the buffer map. A reconnect retires those requests. The plugin broadcasts completion markers without a request ID. A marker can trigger a retained-line refresh, and that tagged snapshot can show that older rows arrived. If no older rows arrive, the request waits out its deadline and offers **Retry**. Failed or malformed line refreshes leave the current messages in place. With `matrix_smart_filter` disabled, completion markers can appear in WeeChat's hotlist because the plugin controls their notification tags.

An upgraded Matrix room remains available until its successor is listed in the same account and visible under the current hidden-buffer setting. Navigation then shows the current room with activity from its predecessors. Automatic follow waits when a draft, reply, paste, upload, or completion belongs to the open room. The upgrade banner opens the successor explicitly while retaining the original room's draft. Room drafts keep their accepted mention ranges, reply target and Undo history when switching rooms. Switching closes the active picker.

The sidebar and chat title show the short canonical alias when it is unique among visible rooms in the account. A collision with another short alias or a room’s fallback name shows the full alias. Matrix direct chats use the same peer name in the sidebar and title.

The current room shows retained predecessor messages above its own history. Archived rows use the room's compact layout and support text selection, search and jumps. Their sender names, mention accents and profile actions use the source room. Mention insertion is disabled from an archived profile. Reply, deletion, editor actions and command completion stay with their active composers and current-room rows. **Next unread** can open the predecessor’s unread divider, which stays at the start of unread history for that visit. Seeing the current room’s live tail in focus clears unread activity for the whole chat. Each unread predecessor earns its own hotlist clear, checked against that room’s tail and relay socket. If a predecessor’s history is still unloaded, the GUI requests its retained rows once per visit and relay target, then waits for a focused view of the live tail. Seeing a predecessor’s own tail in the archive also clears that source. Each predecessor has its own paging control, so it can load independently of the current room and other predecessors. The transcript shows the gap at a capped source and keeps the reader's position when earlier rows arrive.

## Matrix media

File selection, drops and image paste use the Matrix plugin’s native upload capability. A destination that lacks that capability shows a reason. Pasted Matrix images require an explicit Send from the preview. In other chats the upstream editor receives the clipboard event. The composer offers Cancel before commit. An open file picker wakes the chat when it returns. A same-name attachment is shown as an observation because the plugin does not link event IDs to upload transfer IDs.

After the relay socket accepts a thread upload commit, the upload stays submitted while WeeChat moves the thread. The original thread or its exact continuation on the same account can confirm the attachment. When no matching live echo arrives, the composer shows “Attachment sent, not confirmed.”

The `fork::matrix::upload::send_exact_input` function sends one input to a full Matrix buffer ID. Resolve the destination by its `RoomKey` or `ThreadKey` and pass the generation from `MatrixStore::input_session`. Matrix composed messages clear the submitted text after a successful response with the matching request ID. A rejection keeps the draft and shows WeeChat's reason. All Matrix composed messages share the 8 MiB limit on the serialized request.

The Matrix relay and GUI must share the media cache filesystem. With **Inline image previews** enabled, visible Matrix images start loading automatically in groups of up to four active requests. With it disabled, **Load Matrix image** starts the request. The plugin fetches the whole original. Once the relay accepts an avatar or image download, the interface waits for the relay message or the download deadline. Timed-out avatars retry after their cooldown. Download lines for a path in the GUI cache shape are hidden from chat history, including those an earlier run left in the room; only a path this run signed for that buffer is accepted as a result. In a snapshot, the media hook filters them before timeline normalization. History then removes its tagged control rows after metadata decoding. Live adds and slot rewrites consume both kinds before unread tracking or upload echo matching. Neither kind participates in history continuity or viewport anchors, though both occupy WeeChat retention slots and can still bump the WeeChat hotlist.

Known plugin limitation: redactions in Matrix room versions 11 and later can panic the WeeChat Matrix plugin when it expects the target event ID at the top level.

## Mention emphasis

Highlighted Matrix rows from other people have a soft background and an accent bar. The Mentions jump still fades independently. A full MXID or an unambiguous display name with `@` can emphasize a message visually when the Matrix account has advertised its own MXID. This fallback leaves notification and unread state untouched.

## Composer mentions

Type `@` in a Matrix room or IRC relay buffer to find a member. Use the arrow keys, Tab or Enter, or click a result. In a Matrix room, accepted mentions retain their precise ranges through edits and Undo. Mentions of departed members are sent as plain text. When a label is also typed or pasted elsewhere in the draft, that label stays plain text because the relay links by label rather than by range. Pending replies send the full draft with plain mention labels. The thread picker uses the parent room’s roster and sends the inserted labels as plain text through the thread composer. The command picker owns drafts that start with a command. Cut and Paste in the edit menu update the accepted ranges. IRC sends the displayed text.

## Member profiles

Click a room or thread author, or a nick-list entry, to see the member’s identity and role. The stacked room view uses the same author action. Profile actions use the originating buffer. Mention from a thread profile inserts a plain label into that thread’s draft. A Matrix direct chat uses the exact MXID. The GUI prefers a newly listed private room on the source account with exactly the two participants, including invited members. After the query window it can select the most recently active verified room already listed. An upgraded direct chat is eligible only while its successor is unavailable. A quoted Matrix MXID or IRC nick in a typed `/query` is unwrapped before sending.

## Intended changes for non-Matrix buffers

- Startup can restore the last chat for every backend. While the saved target is pending, the first available chat can serve as the selection. Text input in the focused composer cancels the restore.
- The buffer list defaults to the measured natural width of its rows.
- Relay line snapshots with a non-2xx response or a row missing a string message are discarded.
- When the last buffer on a connection closes, its retained close state is cleared.
- WeeChat's command matches open a popup at the caret. A single result still requires acceptance. Enter selects a popup result while the popup owns the composer.
- Read tracking covers WeeChat relay channel and private buffers as well as Matrix. It waits for focused paint of the tail. The direct IRC, Soju and Injected backends retain their existing read paths.
- WeeChat resolves its own aliases for both IRC and Matrix relay buffers. Client-side aliases still apply to direct IRC, Soju, ZNC and Injected connections.
- On WeeChat IRC, a typed or profile-driven `/query` follows the matching private buffer on the originating connection. The command keeps ordinary IRC send and echo behavior.
- Standard edit menus, viewport-aware layout and guarded deferred actions also apply to other backends where their UI or transport is shared. The credential lookup and explicit connection choices apply to all backends.
- A malformed whole relay buffer list leaves the previous map intact. The client refetches on the same authenticated socket after 1 second for the first rejection and 2 seconds for the second. An accepted list resets the retry sequence. On the third consecutive rejection, the upstream parser applies the usable entries. The connection log records these steps without including buffer data.
- IRC image-only paste reaches the existing editor with the original clipboard event.

## One-way actions

The legacy SSH migration copies the secret under the new key before deleting the old entry and adopting the combined address in settings.

## Upstream behaviour left as is

The client sends the WebSocket origin `weechatrs://app`. A relay that restricts `relay.network.websocket_allowed_origins` must allow it; otherwise the handshake is refused with 403 and the window stays empty.

- Saving a stored password on the Connections form waits for the keychain to answer. Linux runs the keychain call on a helper thread and the UI waits for its result.
- WeeChat applies `/buffer set hotlist -1` to the hotlist at execution time. A message arriving between GUI dispatch and command execution can be cleared too. With `weechat.look.hotlist_remove=merged`, the command can also clear merged sibling buffers.
- The standard composer can still handle Enter before the quick switcher on the frame that opens it. Matrix room and thread composers give the switcher priority.
- PrivateBin completion and due paced paste lines are processed before the paste dialog's Cancel or Stop buttons. A generic file share can also complete while its Cancel is being handled. Closing the relay buffer or reconnecting invalidates those actions.

- The front end drains the upstream relay event queue before drawing each frame. A backlog can delay paint and input if events keep arriving while the queue is draining.
- A legacy single-connection configuration with `host: "localhost"` and an empty `connections` list is skipped by profile migration, even when the port or saved-password setting differs from the default. The next save clears the legacy host and port. Existing entries in the Connections window use the current profile format.

## Known limits

- A relay profile’s own wallet key is the upstream `label@host` key. Name and host edits can leave the password under the previous key. Port, login and SSH route are absent from the key. Session passwords still follow the full route.
- Two instances can overwrite each other's settings when saving. eframe writes `app.ron` by truncating the existing file, so an interrupted write can leave it incomplete.
- Native Matrix downloads and avatars can fail on Windows when the relay path validator rejects backslashes in the canonical cache path.

- The relay loop awaits a Matrix batch write for up to 30 seconds. A native upload is capped at 10 MiB of raw file data, with 32 KiB base64 chunks. While the batch awaits socket sends, the relay reader, ping and IRC traffic on that socket wait too. A timeout drops the connection because a partial WebSocket send can leave queued bytes whose delivery is uncertain. Interleaving reads with batch writes needs a relay-loop change that keeps one writer, preserved command order and correct receipts across cancellation and reconnect.

## Rebase runbook

The upstream base is `0146580df3e9807c94da8e408a8169c5676eda96`.
The moving local tag is `fork-base`. The maintained series is the `master`
branch of the fork. If the tag is missing, set `base` to the recorded SHA
and run `git tag fork-base "$base"`.
Keep the object reachable. Upstream can rewrite its history again.

1. Resolve and save `old_base=$(git rev-parse fork-base^{commit})`,
   `old_fork=$(git rev-parse master^{commit})` and
   `new_base=$(git rev-parse upstream/master^{commit})` after the maintainer
   has fetched the desired upstream revision. Verify
   `git merge-base --is-ancestor "$old_base" "$old_fork"` and
   `git log --oneline "$old_base..$old_fork"`. Check that
   `src/fork/tests/hooks/footprint.rs` pins the same old SHA.
2. Replay the maintained series above `fork-base`. It has area commits
   adding files under `src/fork/`, one documentation commit, and one final
   wiring commit containing every upstream-file edit. A promoted series has
   no `fixup!` subjects. Check this shape in the log before making the
   review worktree. Choose a fresh `review_branch` and `review_checkout` and
   run `git worktree add -b "$review_branch" "$review_checkout" "$old_fork"`.
   In that checkout run `git rebase --onto "$new_base" "$old_base"`.
   An unattended run stops at the first conflict and retains the candidate
   and logs. Resolve against the new upstream code using the table below,
   stage the resolution and run `git rebase --continue`.
   `git rebase --abort` discards the interrupted replay in that checkout.
3. From the clean rebased checkout root, run
   `python3 src/fork/tests/hooks/refresh.py --write "$old_base" "$old_fork" "$new_base"`.
   On success it updates `footprint.tsv`, `FORK_BASE` in `footprint.rs` and
   the base SHA above, leaving the edits unstaged. Exit 2 leaves the checkout
   untouched for review of upstream edits, missing reasons or changes in the
   mirrored functions below. After review, run without `--write`, adding
   `--accept PATH` for each approved upstream edit. Capture stdout outside
   the checkout or in its ignored `target/` directory. Fill in any missing
   reasons, replace `footprint.tsv` with the reviewed table and update both
   base pins to the full new SHA.

   Review every marker move and update `hooks.rs` and the hook table together.
   Match the lines after the marker through the statement's terminating
   token. For an enclosing block pinned by a digest, hash its left-trimmed
   lines joined by newlines, with no final newline.
4. Run `cargo test --offline --locked --bin weechat-rs` and
   `cargo build --offline --locked`. Read the test totals and compile warnings.
   Compare `git diff --numstat "$new_base"` with the previous footprint. Run
   the IRC and relay lifecycle controls listed below. Commit the verified base
   metadata in the candidate branch.
5. After the maintainer accepts and promotes that exact candidate, move the
   local base tag with `git tag -f fork-base "$new_base"`. Keep the old tip or
   SHA available for rollback. Verify the promoted tip, the recorded SHA
   and `git rev-parse fork-base^{commit}` together. A failed candidate leaves
   the promoted branch and tag available for the next run.

### How to read conflicts

| Upstream file | What to check |
| --- | --- |
| `src/main.rs` | Keep the module declaration and the legacy viewport size lookup at window construction. |
| `src/relay/backend.rs`, `src/relay/models.rs`, `src/relay/irc/mod.rs` | Keep relay generation data in process and verify exhaustive backend forwarding. |
| `src/relay/weechat/mod.rs` | Recheck socket and buffer-map generation ordering. A guarded write must use the socket that provided its buffer map. Keep upstream connection, ping and reconnect control flow. |
| `src/relay/weechat/event_handler.rs` | Match hooks to the new response and event shapes. Snapshot validation and lifecycle cleanup precede ingestion. Read positions are recorded after row installation. Preserve upstream's empty buffer-list guard and explicit buffer close. |
| `src/ui/app.rs` | Retain upstream widgets, row loops and frame order. Move hooks to the corresponding data boundary. The composer needs the actual editor result, and read observation needs the final painted rectangle before relay read sync. |
| `src/ui/input.rs` | Preserve upstream completion, history and command paths. The fork claims only addressed sends, targeted queries and picker keys it owns. |
| `src/ui/settings.rs`, `src/ui/secure_storage.rs` | Keep OS providers and upstream widget actions in place. KDE and deferred retries belong at their gates. The blocking SSH test lookup runs on the test worker. |
| `src/ui/paste.rs`, `src/ui/scripts.rs`, `src/ui/topic_editor.rs`, `src/ui/read_sync.rs` | Check that a result or deferred action still carries and validates the captured destination and socket before writing. |
| `src/ui/fonts.rs`, `src/ui/mod.rs`, `src/ui/channel_list.rs`, `src/ui/mentions.rs`, `src/ui/fset.rs`, `src/ui/quick_switcher.rs` | Keep upstream layout and actions. Reconnect visibility and edit-menu hooks to the appropriate widget or setting. |
| `Cargo.toml`, `Cargo.lock` | Start with the new upstream lock graph and check the fork dependencies below. |

### Dispatcher boundaries

The relay dispatchers validate and scope the payload before the upstream
update. Snapshot, timeline and read reconciliation run after ingestion.
The row dispatcher prepares the context before the loop, reads the Matrix
projection before painting, and records attention and read position from the
finished egui response. Composer hooks surround upstream multiline paste and
TextEdit. The after-editor dispatcher claims the picker or addressed keys
before the original upstream handling. Frame hooks run after event drain,
before paint, and after paint. Read earning runs before read sync.

### Upstream behavior mirrored in fork code

Check these upstream locations even when Git reports a clean replay.

| Fork code | Upstream code to compare |
| --- | --- |
| `credentials::StartupCredentials::begin` and `credentials::poll` | The seam in `src/ui/app.rs::new` routes all autoconnect profiles through the worker. Autoconnect and manual Connect retry unavailable, busy or locked stores. Unavailability also offers the two session connection actions. |
| `credentials::manual::record_connect` and `credentials::manual::queue` | Retained Connect, Edit and Delete blocks in `src/ui/settings.rs::connections_contents`, and the separate session modal. Check Save and opt-out against `src/ui/settings.rs::save_edited_profile`. |
| `credentials::fileshare::ready_to_upload` and `credentials::fileshare::poll` | Retained password loads in `src/ui/app.rs::ensure_jirafeau_passwords_loaded` and the original upload in `src/ui/app.rs::start_upload`. Credential completion revalidates the destination before resuming the upload. |
| `matrix/history.rs` and the tagged fetch | Request URL in `src/relay/weechat/mod.rs::fetch_lines` and retention limit in `src/relay/weechat/event_handler.rs::handle_buffer_lines`. |
| `ui/sidebar.rs` and `ui::panels::auto_buffer_width` | Sidebar labels, visibility, spacing and the retained width formula in `src/ui/app.rs::ui`. |
| `ui/row.rs`, `ui/sender_layout.rs` and `matrix/upgrades/archive.rs` | Main transcript prefix and retained rows in `src/ui/app.rs::ui`. |
| `ui/link_click.rs` | egui's Label link rectangles and the open-URL action in `src/ui/app.rs::ui`. |
| `ui/command_picker.rs` and `ui/composer.rs` | `src/ui/input.rs::perform_completion`, `src/ui/input.rs::request_remote_completion`, `src/ui/input.rs::apply_remote_completion`, `src/ui/input.rs::send_current_message` and the composer in `src/ui/app.rs::ui`. |
| Relay composer command routing | `src/ui/input.rs::alias_commands` excludes WeeChat connections. Keep server-side aliases verbatim through the guarded relay send. |
| `ui/profile_card.rs` | JOIN and QUERY target parsing in `src/ui/input.rs::send_input` and `src/ui/input.rs::send_command`. |
| `ui/edit_menu.rs` and `matrix/mentions.rs` | egui TextEdit cursor, Undo and paste behavior. |
| `matrix::relay::accept_buffer_list` | Buffer validation and tolerant fallback in `src/relay/weechat/event_handler.rs::parse_buffer_obj`. |
| `timeline.rs`, `matrix/relay.rs` and `read_state.rs` | Event insertion and retention in `src/relay/weechat/event_handler.rs::handle_line_obj`, `src/relay/weechat/event_handler.rs::handle_line_changed` and `src/relay/weechat/event_handler.rs::handle_buffer_lines`. Hotlist and debounce flow in `src/ui/read_sync.rs::read_sync_tick`. |

### Upstream data and call contracts

- `AppSettings` carries the persisted `fork` object and two deserialize-only legacy fields. Its Default, constructor and save literals must agree. `WeeChatApp` carries `ForkState`.
- The shared queue keeps its upstream string and event types. Relay route strings resolve to the registered connection handle in fork state. `WeeChatResponse` carries a runtime-only socket generation. `BackendEvent` adds `_WeeChatSocket` and `BackendClient` adds session, guarded enqueue and tagged fetch methods with defaults.
- `WeeChatClient` carries a relay session and `ClientCommand` carries a socket-bound text wrapper and a Matrix input batch.
- `select_buffer` has a shared selection implementation with User and Program origin. Selection calls from the relay must retain their origin so startup restore and draft ownership remain correct.
- `request_remote_completion` reads the picker’s character offset from fork state. `record_history`, `fetch_image` and `jirafeau_keychain_key` are visible within the crate. The upstream Jirafeau loader sees a checked cache hit.
- `read_sync_due` is still `Option<Instant>`. Tracked relay chats use the fork's per-target earned updates. Upstream timers and polling remain for other paths.
- The paste dialog, paced queue, topic editor and script prompts carry captured destinations through deferred actions. The `/np`, `/sysinfo` and file-share workers record their guarded destinations in fork state in the same order they send results.

### Dependencies and verification

The direct dependencies added by the fork are `ron` for settings recovery,
`unicode-segmentation` for graphemes and Unix `libc` for native platform
operations. Move `ttf-parser` out of `[dev-dependencies]` into runtime
`[dependencies]` for font coverage.
The lockfile adds the new direct edges to `weechat-rs`; those crate versions
were already available in the upstream graph. If a new upstream lockfile needs
versions or index entries missing from the Cargo cache, offline resolution
fails even when the source replay succeeds. An authorized preparation job must
populate that cache with `cargo fetch --locked` against the resolved lockfile.
Rerun the two locked verification commands in the offline job. Keep dependency
fetching outside the unattended rebase.

The IRC relay controls include
`irc_relay_buffer_keeps_its_text_links_and_change_behavior`,
`irc_relay_noop_seams_keep_the_row_jump_and_keyboard_send`,
`irc_relay_send_passes_composer_hook_and_preserves_local_echo`,
`irc_relay_composer_preserves_draft_until_the_new_socket_map_arrives`,
`irc_relay_and_plain_matrix_authors_keep_upstream_selection`,
`irc_relay_image_paste_is_left_for_the_upstream_editor` and
`empty_relay_buffer_list_keeps_matrix_and_irc_buffers`. Run the entire suite
for paste, completion and thread coverage. Relay lifecycle controls include
`startup_restore_does_not_redirect_text_queued_with_the_remembered_list`,
`malformed_buffer_lists_recover_on_the_third_reply_without_crossing_sockets`
and `replaced_relay_cannot_disconnect_the_successor_or_remove_its_buffers`. The ignored
network integration tests remain outside the offline gate.

### Hook table

Rows follow file and source order. The heading supplies the file for every
row in its table. A declaration names the containing type in place of a function.

#### `src/main.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `module-root` | `Module declarations` | Register the fork module |
| `restore-legacy-window-size` | `run` | Read the legacy viewport size at window construction |

#### `src/relay/backend.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `matrix-io-session-event` | `BackendEvent` | Deliver the authenticated socket generation to the UI |
| `matrix-io-session-api` | `matrix_input_session` | Expose the generation currently usable for Matrix input |
| `relay-event-session-api` | `relay_event_session` | Expose the identity of the forwarding relay handle |
| `relay-write-observe-api` | `observe_relay_map` | Record which generation supplied the UI buffer map |
| `matrix-io-queue-api` | `queue_matrix_input` | Allow a backend to accept a socket-bound Matrix batch |
| `backend-first-lines` | `fetch_first_lines` | Allow a caller to request rows from the start of a buffer |
| `backend-tagged-lines` | `fetch_tagged_lines` | Allow a caller to correlate a line fetch with a paging request |
| `relay-buffer-list-retry-api` | `refetch_buffer_list` | Retry a rejected whole buffer list on its original socket |

#### `src/relay/irc/mod.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `matrix-io-irc-event` | `network_event` | Preserve exhaustiveness of backend event forwarding |

#### `src/relay/models.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `relay-response-generation` | `WeeChatResponse` | Carry the socket generation alongside a decoded payload |

#### `src/relay/weechat/event_handler.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `relay-connected` | `handle_event` | Reset connection-scoped metadata before a new relay lifecycle |
| `relay-disconnected` | `handle_event` | Retire connection-scoped actions and metadata |
| `relay-fallback-disconnect` | `handle_event` | Resolve the assigned fallback after disconnect |
| `matrix-io-session-observed` | `handle_event` | Bind the buffer map and input acknowledgments to the authenticated socket |
| `relay-program-open` | `handle_event` | Mark the first announced buffer as a program selection |
| `session-buffer-opened` | `handle_event` | Check for the remembered chat after an individual backend announcement |
| `relay-fallback-close` | `handle_event` | Resolve the assigned fallback after a backend close |
| `session-buffers-loaded` | `handle_event` | Resolve startup selection and expire it for the owning whole list |
| `session-backend-unhidden` | `handle_event` | Reconsider a remembered chat after backend visibility changes |
| `relay-composed-response` | `process_response` | Correlate the response with a pending composed message |
| `relay-accept-completion` | `process_response` | Discard a stale completion reply |
| `relay-buffer-type-changed` | `process_response` | Invalidate the old timeline before a buffer changes type |
| `relay-line-removed` | `process_response` | Remove metadata for the same retained row |
| `sidebar-alias-buffer-hidden` | `process_response` | Invalidate alias collisions after hiding a buffer |
| `sidebar-alias-buffer-unhidden` | `process_response` | Invalidate alias collisions after showing a buffer |
| `session-relay-unhidden` | `process_response` | Reconsider startup selection after a relay unhide |
| `relay-nick-removing` | `process_response` | Close a profile tied to a departing roster entry |
| `relay-buffer-cleared` | `process_response` | Retire retained chat state and pending work on clear |
| `relay-matrix-localvars` | `weechat_lag_only` | Keep Matrix local-variable deltas on the full buffer event path |
| `relay-buffer-list-validate` | `handle_buffer_list` | Validate the list atomically and log a rejected response |
| `relay-buffer-list-accounts` | `handle_buffer_list` | Resolve account identity before parsing buffer objects |
| `session-relay-whole-list` | `handle_buffer_list` | End pending restore after the owning relay's accepted whole list |
| `relay-buffer-delta-account` | `handle_buffer_event` | Apply login changes before parsing a single buffer delta |
| `relay-buffer-closed` | `handle_buffer_closed` | Retire the closed buffer's fork state |
| `relay-last-buffer-closed` | `handle_buffer_closed` | Remove the final buffer by its explicit close event |
| `relay-buffer-object` | `parse_buffer_obj` | Decode and install buffer metadata before returning the upstream Buffer |
| `relay-buffer-list` | `apply_conn_buffers` | Prune metadata for omitted buffers before replacing a whole list |
| `relay-program-nearest` | `apply_conn_buffers` | Mark the nearest surviving buffer as a program selection |
| `session-relay-buffers` | `apply_conn_buffers` | Resolve startup selection and import the listed read positions |
| `relay-program-first` | `apply_conn_buffers` | Mark the first listed buffer as a program selection |
| `relay-hotlist-painted-tail` | `handle_hotlist` | Skip activity already earned by a focused view of the current tail |
| `relay-hotlist-bounded-counts` | `handle_hotlist` | Bound each count before upstream sums it |
| `relay-history-accept-snapshot` | `handle_buffer_lines` | Validate and scope the snapshot before filtering and ordering its rows |
| `relay-snapshot-highlight` | `handle_buffer_lines` | Override the upstream highlight only for Matrix |
| `relay-read-snapshot-tracked` | `handle_buffer_lines` | Distinguish paint-tracked snapshots from upstream read bookkeeping |
| `relay-line-snapshot` | `handle_buffer_lines` | Decode metadata for the retained portion of the snapshot |
| `relay-history-hide-markers` | `handle_buffer_lines` | Remove the plugin's paging control rows before publishing the deque |
| `relay-read-snapshot-save` | `handle_buffer_lines` | Remember paint-tracked read state before upstream bookkeeping |
| `relay-read-snapshot-restore` | `handle_buffer_lines` | Restore paint-tracked read state after upstream bookkeeping |
| `relay-history-snapshot-applied` | `handle_buffer_lines` | Complete paging and observe read metadata after the rows are installed |
| `relay-buffer-info` | `handle_buffer_info` | Refresh Matrix identity for the existing buffer |
| `relay-read-buffer-info` | `handle_buffer_info` | Import the relay's reported read position |
| `upgrade-buffer-info` | `handle_buffer_info` | Re-evaluate automatic follow after an upgrade delta |
| `relay-nick-roster` | `handle_nick_list` | Revalidate profile actions against the new roster |
| `relay-live-highlight` | `handle_line_obj` | Override the upstream highlight only for Matrix |
| `relay-live-control` | `handle_line_obj` | Consume history and media control rows before upload echo handling |
| `relay-read-live-tracked` | `handle_line_obj` | Observe the wire tail before upstream echo and activity handling |
| `relay-line-added` | `handle_line_obj` | Decode tags and index the incoming event |
| `relay-timeline-echo` | `handle_line_obj` | Keep ordering and metadata aligned when the relay confirms a local echo |
| `relay-read-live-echo` | `handle_line_obj` | Leave paint-tracked echoes to the read tracker |
| `relay-repeat-highlight` | `handle_line_obj` | Refresh the highlight of a repeated Matrix slot |
| `relay-timeline-reprint` | `handle_line_obj` | Update timeline order when a retained slot is rewritten |
| `relay-timeline-live` | `handle_line_obj` | Reposition the appended Matrix row before retention |
| `relay-live-eviction` | `handle_line_obj` | Drop the matching metadata before evicting the oldest row |
| `relay-read-live-counter` | `handle_line_obj` | Keep upstream immediate read behavior for untracked selections |
| `relay-read-live-notification` | `handle_line_obj` | Keep the selected tracked chat's unread activity until focused paint |
| `relay-read-live-sync` | `handle_line_obj` | Keep eager upstream read sync for untracked buffers |
| `relay-line-change` | `handle_line_changed` | Consume and normalize Matrix slot changes before the upstream path |
| `relay-response-fixture` | `response test helper` | Initialize the socket generation in the upstream response fixture |

#### `src/relay/weechat/mod.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `relay-write-tests` | `Test module declaration` | Register the socket-bound relay write tests |
| `relay-write-command` | `ClientCommand` | Carry socket scope alongside an ordinary text request |
| `matrix-io-command` | `ClientCommand` | Queue a batch with its weak destination and receipt |
| `matrix-io-relay-session` | `WeeChatClient` | Store the live socket and observed map generation |
| `matrix-io-relay-init` | `new` | Initialize connection generation tracking |
| `relay-write-enqueue` | `send_api` | Keep the normal text request as an unbound command |
| `matrix-io-relay-capture` | `connect` | Share the relay session with the connection task |
| `matrix-io-socket-open` | `connect` | Start a fresh generation after authentication |
| `matrix-io-socket-event` | `connect` | Publish the generation before delivering its payloads |
| `relay-stamp-response` | `connect` | Attach the source socket generation to incoming responses |
| `relay-write-socket` | `connect` | Drop a request queued for a replaced socket |
| `matrix-io-write` | `connect` | Write the current socket's Matrix batch and resolve its receipt |
| `matrix-io-session` | `matrix_input_session` | Return the generation currently usable for Matrix input |
| `relay-event-session` | `relay_event_session` | Let the UI identify the current forwarding handle |
| `relay-write-observe` | `observe_relay_map` | Record the generation that supplied the current map |
| `matrix-io-queue` | `queue_matrix_input` | Send the guarded Matrix batch through the existing command queue |
| `relay-write-guarded` | `queue_matrix_input` | Bind buffer-addressed writes to the observed map |
| `relay-first-lines` | `fetch_first_lines` | Request the first retained rows on the mapped relay socket |
| `relay-tagged-lines` | `fetch_tagged_lines` | Request a retained-line refresh with the paging request ID |
| `relay-buffer-list-retry-send` | `refetch_buffer_list` | Queue the buffer-list retry with its socket generation |
| `matrix-io-test-session` | `native_otr_is_probed_before_commands_are_delegated` | Seed the mock relay session |
| `relay-write-test-observe` | `native_otr_is_probed_before_commands_are_delegated` | Associate the relay test's map with its socket |

#### `src/ui/app.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `chat-row-frame-extension` | `Module imports` | Extend existing frames with a mention accent margin |
| `name-emoji-image-loader` | `fetch_image` | Share upstream image loading with styled sender names |
| `credentials-defer-legacy-ssh` | `migrate_ssh_server` | Keep the legacy address while its credential move is pending |
| `event-queue-forward-context` | `spawn_event_forwarder` | Take the context registered for this forwarder |
| `event-queue-forward` | `spawn_event_forwarder` | Wake egui when the forwarder delivers an event |
| `event-queue-test-forwarder-cfg` | `spawn_event_forwarder_for_test` | Compile the forwarding adapter for tests |
| `event-queue-test-forwarder` | `spawn_event_forwarder_for_test` | Test the original forwarder and route registration together |
| `settings-schema` | `AppSettings` | Persist durable fork settings under one schema field |
| `settings-legacy-markers` | `AppSettings` | Read old marker fields without writing them back |
| `settings-default` | `default` | Initialize the fork settings schema for fresh profiles |
| `app-state` | `WeeChatApp` | Attach fork state to the existing application |
| `edit-menu-install` | `new` | Install the shared egui edit menu |
| `settings-recovery-state` | `new` | Keep settings decode failures available to the UI |
| `settings-load` | `new` | Back up unreadable settings and load recoverable values |
| `app-init` | `new` | Load persisted state and legacy imports into the application |
| `credentials-start-legacy-ssh` | `new` | Retry reads and migration for legacy SSH profiles |
| `credentials-start` | `new` | Check saved credentials before starting an autoconnect profile |
| `credentials-fileshare-key` | `jirafeau_keychain_key` | Share the upstream Jirafeau key name with checked loading |
| `attach-files` | `start_upload` | Try native Matrix attachment handling before a generic file upload |
| `credentials-fileshare-upload` | `start_upload` | Remember the current destination and path until both Jirafeau credentials are checked |
| `deferred-share-destination` | `start_upload` | Tag upload results and cancellation with the original destination |
| `deferred-share-track-id` | `start_upload` | Keep the original buffer ID available to track the upload task |
| `deferred-share-task` | `start_upload` | Retain the upload task handle for invalidation |
| `deferred-share-track` | `start_upload` | Cancel file sharing when its target becomes stale |
| `sidebar-alias-buffer-index` | `rebuild_buffer_idx` | Invalidate alias collisions when buffer indexes change |
| `buffer-selection-user` | `select_buffer` | Consume the selection origin, defaulting to a user action |
| `buffer-selection-target` | `select_buffer` | Resolve a thread navigation target before changing selection |
| `chat-selection-activity` | `select_buffer` | Decide whether selecting the buffer can clear its activity |
| `chat-selection-clear` | `select_buffer` | Avoid clearing tracked relay activity on selection |
| `chat-selection-clear-end` | `select_buffer` | Close the guard around the original activity clear |
| `chat-history-selection-start` | `select_buffer` | Keep an already revealed timeline when revisiting the chat |
| `chat-selection-save-activity` | `select_buffer` | Remember activity before upstream clears it |
| `chat-selection-restore-activity` | `select_buffer` | Restore activity for paint-tracked chats |
| `chat-history-selection` | `select_buffer` | Request the retained page needed by a reopened Matrix transcript |
| `chat-history-skip-selection-fetch` | `select_buffer` | Keep a pending fetch or request a Matrix space list from its start |
| `chat-history-skip-selection-fetch-end` | `select_buffer` | Close the guard around the original line fetch |
| `buffer-selected` | `select_buffer` | Settle drafts, restore, read state and pickers after selection |
| `thread-mention-jump` | `show_line` | Route a thread mention or archived jump to its exact transcript |
| `credentials-cancel-connect` | `do_connect` | Invalidate a superseded credential lookup |
| `session-new-profile-connection` | `do_connect` | Allow durable settings for a freshly connected profile |
| `credentials-saved-ssh` | `do_connect` | Ignore empty saved tunnel secrets |
| `event-queue-context` | `do_connect` | Forward events under the current handle and wake egui |
| `event-queue-context-end` | `do_connect` | Close the temporary forwarding route scope |
| `settings-save-guard` | `save` | Protect an unreadable settings value from overwrite |
| `settings-save` | `save` | Persist the pruned fork settings |
| `session-queued-composer-input` | `ui` | Cancel startup restore before queued relay events can redirect composer input |
| `relay-event-dispatch` | `ui` | Discard events from superseded handles or sockets |
| `frame-tick` | `ui` | Wake and settle Escape, lifecycle and pending work before layout |
| `deferred-np-finish` | `ui` | Drop a result for a closed or replaced chat |
| `deferred-sysinfo-finish` | `ui` | Resolve the original source before posting system information |
| `deferred-share-finish` | `ui` | Resolve the upload's original target before posting the link |
| `attach-drop-rejection` | `ui` | Route Matrix drops as a batch and retain ordinary file sharing |
| `composer-thread-picker-keys` | `ui` | Give a focused thread picker its keys before the main editor |
| `chat-panel-budget` | `ui` | Compute the sidebar, nicklist and thread width budget |
| `buffers-panel-visible` | `ui` | Respect the panel budget while keeping the saved setting |
| `buffers-auto-width` | `ui` | Keep automatic width as a setting and measure it for this frame |
| `buffers-restore-width` | `ui` | Restore the saved width after the upstream default calculation |
| `buffers-panel-size` | `ui` | Apply the sidebar width for this frame |
| `sidebar-visible` | `ui` | Skip hidden fork-only routing rows and resolved predecessor rooms |
| `sidebar-upgrade-activity` | `ui` | Include predecessor activity in the sidebar row |
| `sidebar-row-label` | `ui` | Apply the scoped Matrix alias to the upstream name |
| `sidebar-upgrade-unread` | `ui` | Include unread predecessor rows in the badge |
| `sidebar-upgrade-badge-activity` | `ui` | Use inherited activity when styling the badge |
| `sidebar-leading` | `ui` | Paint leading room decorations |
| `sidebar-reveal-selection` | `ui` | Scroll an automatically restored chat into view once |
| `buffers-panel-resize` | `ui` | Persist a user drag of the buffer sidebar handle |
| `chat-visit-boundary` | `ui` | Resolve the visit's boundary against the retained row order |
| `matrix-chat-font-family` | `ui` | Choose the Matrix font stack for Matrix buffers |
| `nicklist-panel-visible` | `ui` | Hide the nicklist when the shared budget needs its space |
| `nicklist-preferred-width` | `ui` | Keep the saved width separate from the temporary panel width |
| `nicklist-panel-size` | `ui` | Set a per-frame nicklist width inside the shared budget |
| `nicklist-label` | `ui` | Render a Matrix member's styled name in the upstream row |
| `nicklist-label-fallback` | `ui` | Use the original nick widget response when no styled name is needed |
| `nicklist-label-end` | `ui` | Close the original nick widget fallback |
| `nicklist-label-response` | `ui` | Resolve the member profile from the painted response |
| `nicklist-menu` | `ui` | Offer Matrix member actions before falling through to the stock menu |
| `nicklist-panel-resize` | `ui` | Persist a user drag of the nicklist handle |
| `composer-strip` | `ui` | Show reply, send and attachment UI before the ordinary editor |
| `upgrade-attachment-picker` | `ui` | Capture the focused room or thread for the file picker |
| `upgrade-attachment-picker-end` | `ui` | Close the fallback to the original room attachment action |
| `upgrade-composer-id` | `ui` | Address the editor and its paste buffer by stable room identity |
| `composer-paste` | `ui` | Let the focused Matrix attachment handler claim an image |
| `composer-paste-end` | `ui` | Close the guard around upstream multiline paste |
| `composer-addressed-paste-finish` | `ui` | Restore addressed events and capture the reply send key |
| `composer-edit-buffer` | `ui` | Borrow the room draft with its mention and Undo tracking |
| `composer-text-edit` | `ui` | Configure the stock editor for a single-line message or multiline reply |
| `composer-edit-output` | `ui` | Capture the editor output alongside its upstream response |
| `composer-edit-menu` | `ui` | Run the editor with the shared edit menu and retain its output |
| `composer-edit-result` | `ui` | Keep the full editor result for the picker and Undo |
| `composer-enter-result` | `ui` | Merge the captured reply Enter with the upstream send signal |
| `composer-input-keys` | `ui` | Preserve the raw editor keys for focus and cleanup decisions |
| `composer-edit` | `ui` | Let the active picker claim keys before normal history, completion and send |
| `composer-unclaimed-navigation` | `ui` | Leave unclaimed Tab and history keys to the original editor |
| `composer-ignore-picker-navigation` | `ui` | Avoid treating a claimed navigation key as an unrelated edit |
| `composer-keep-pending` | `ui` | Keep an outstanding relay completion while its popup owns the editor |
| `composer-keep-pending-end` | `ui` | Close the guard around the original completion reset |
| `chat-side-panel` | `ui` | Lay out the thread pane and compute the remaining chat layout |
| `search-edit-menu` | `ui` | Install the standard edit menu in chat search |
| `upgrade-banner` | `ui` | Offer explicit navigation to the successor of a room with an active draft |
| `matrix-alias-title` | `ui` | Show the scoped alias or Matrix direct-chat peer |
| `chat-topic-filter-reservation` | `ui` | Reserve the topic row's trailing space for the filter count |
| `chat-archived-upgrade-start` | `ui` | Restore the archive-aware scroll position |
| `chat-history-scroll-animation` | `ui` | Disable animation when restoring a history anchor |
| `chat-space-scroll-start` | `ui` | Open Matrix space room lists from the top |
| `chat-load-older-status` | `ui` | Use the upstream load slot for Matrix paging and retry status |
| `chat-load-older-status-end` | `ui` | Close the fork guard around upstream paging controls |
| `chat-read-view` | `ui` | Start observing rows for focused read tracking |
| `chat-archived-upgrade-history` | `ui` | Draw retained predecessor history ahead of the active timeline |
| `chat-row-projection` | `ui` | Prepare the frame's row scope and cached reply projection |
| `message-span-scope` | `ui` | Classify Matrix emoji rendering once for the frame |
| `chat-visit-index` | `ui` | Keep the retained row index available to paint and read hooks |
| `chat-visit-next-index` | `ui` | Capture the retained index before upstream row filtering |
| `chat-row-skip-context` | `ui` | Hide physical quote rows already shown as a reply card |
| `chat-visit-position` | `ui` | Compare with the retained visit boundary |
| `chat-day-separator` | `ui` | Draw a date when the local calendar day changes |
| `message-graphemes-across-ansi` | `ui` | Preserve whole Matrix emoji across ANSI style boundaries |
| `message-grapheme-sections` | `ui` | Paint the adjusted message sections |
| `chat-row-attention-begin` | `ui` | Prepare the row accent before applying the upstream jump tint |
| `chat-row-jump-highlight` | `ui` | Map a jumped quote ID to its actual painted anchor |
| `chat-row-group-authors` | `ui` | Require consecutive rows to resolve to the same Matrix sender |
| `chat-row-group-predecessor` | `ui` | Keep a physical quote row from becoming the grouped predecessor |
| `chat-row-replace` | `ui` | Offer a standalone reply card for an orphaned quote |
| `chat-row-replace-slot` | `ui` | Use a standalone response or the original highlight frame |
| `chat-row-attention-margin` | `ui` | Add room for the mention accent gutter |
| `chat-row-layout` | `ui` | Choose the compact row layout at narrow chat widths |
| `chat-row-metadata` | `ui` | Adapt timestamp and prefix placement for compact rows |
| `chat-row-author-cap` | `ui` | Measure Matrix author width under the current column budget |
| `chat-row-prefix-width` | `ui` | Use the stacked prefix width when the row is compact |
| `chat-row-measured-author` | `ui` | Adjust the grouped author space to the measured prefix width |
| `chat-row-author` | `ui` | Draw the author and bind profile actions to its response |
| `chat-row-reply-card` | `ui` | Draw the resolved quote above the message body |
| `chat-row-art-layout` | `ui` | Wrap oversized prose tokens in direct messages classified as art by their spacing |
| `parsed-link-layout` | `ui` | Track the visible text rectangles for a parsed link |
| `parsed-link-click` | `ui` | Open a parsed link once using its painted rectangle |
| `message-text-wrap` | `ui` | Preserve the continuation indent when a styled token exceeds the width |
| `message-emoji-spans` | `ui` | Split text into renderable emoji graphemes and text spans |
| `message-emoji-text-wrap` | `ui` | Keep the wrap fix when rendering styled text beside emoji |
| `message-emoji-url` | `ui` | Use the Matrix grapheme asset key when appropriate |
| `chat-row-after-body` | `ui` | Offer inline media and thread actions below the message body |
| `chat-row-replace-response` | `ui` | Use the original highlight frame response when nothing replaces it |
| `chat-row-replace-slot-end` | `ui` | Close the branch for the original highlight frame |
| `chat-row-attention-finish` | `ui` | Paint the gutter and observe the final row for history and read tracking |
| `chat-row-jump-scroll` | `ui` | Scroll to the actual painted anchor of the requested row |
| `chat-row-menu-hit` | `ui` | Restrict raw row clicks to the visible transcript on the topmost layer |
| `chat-row-capture-menu` | `ui` | Bind row-menu actions to the clicked event and buffer |
| `chat-observe-scroll` | `ui` | Settle history anchors before observing the send-follow viewport |
| `chat-history-keep-revealed` | `ui` | Retain the loaded Matrix history slice while live rows arrive |
| `credentials-idle-status` | `ui` | Show waiting credentials in the empty chat view |
| `chat-row-menu` | `ui` | Add reply and thread actions before the stock context menu |
| `row-menu-open-url` | `ui` | Use the same one-shot opener as the painted link |
| `row-menu-open-url-end` | `ui` | Close the one-shot guard around the original URL action |
| `chat-row-menu-tail` | `ui` | Add the available Matrix redaction action |
| `chat-row-close-menu` | `ui` | Release the immutable row-menu target |
| `chat-read-frame` | `ui` | Record focused painted tails before the upstream relay read tick |
| `credentials-poll` | `ui` | Apply pending credential actions and finish attachment frame work |
| `chat-connected-idle-repaint` | `ui` | Use a five-second repaint safety net for idle Matrix views |

#### `src/ui/channel_list.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `channel-list-program-selection` | `close_channel_list` | Mark fallback after closing the channel list as a program selection |
| `channel-filter-edit-menu` | `draw_channel_list` | Install the standard edit menu in the channel filter |

#### `src/ui/fonts.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `matrix-chat-font-fallback` | `apply` | Install the font definitions used by Matrix message widgets |

#### `src/ui/fset.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `fset-filter-edit-menu` | `show_fset_panel` | Install the standard edit menu in the option filter |
| `fset-value-edit-menu` | `value_cell` | Install the standard edit menu in the option cell |
| `fset-detail-edit-menu` | `details_pane` | Install the standard edit menu in the option details editor |

#### `src/ui/input.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `composer-request-completion` | `perform_completion` | Request relay command completion with the current caret position |
| `composer-complete-at-caret` | `request_remote_completion` | Send the actual character offset to WeeChat |
| `composer-complete-at-caret-end` | `request_remote_completion` | Close the fallback to the original end-of-input request |
| `composer-offer-matches` | `apply_remote_completion` | Let the fork popup offer matches before applying the first one |
| `cycle-buffer-visible` | `cycle_buffer` | Skip fork-hidden entries while cycling buffers |
| `cycle-buffer-fallback` | `cycle_buffer` | Choose the first eligible buffer when there is no selection |
| `numbered-buffer-visible` | `jump_buffer_by_number` | Use the visible sidebar buffers for numbered shortcuts |
| `unread-buffer-visible` | `jump_next_unread` | Skip fork-hidden buffers in unread navigation |
| `unread-upgrade-activity` | `jump_next_unread` | Include a successor's inherited unread activity |
| `unread-upgrade-jump` | `jump_next_unread` | Jump to the appropriate predecessor divider when needed |
| `composer-pre-send` | `send_current_message` | Validate draft ownership and check Matrix reply or mention handling first |
| `composer-record-history` | `record_history` | Reuse upstream command history after an acknowledged send |
| `composer-save-switch` | `send_input` | Keep any earlier switch so it can survive a refused send |
| `input-switch-target` | `send_input` | Record the scoped deferred selection for a switch command |
| `input-join-target` | `send_input` | Record the scoped deferred selection for JOIN |
| `deferred-sysinfo-capture` | `send_input` | Capture the system-info target before starting work |
| `deferred-np-capture` | `send_input` | Tag now-playing results and errors with the original destination |
| `composer-wire-message` | `send_input` | Queue an addressed send on the owning relay generation |
| `composer-wire-query` | `send_input` | Normalize a quoted QUERY before an ordinary send |
| `composer-wire-message-end` | `send_input` | Close the ordinary send branch before shared send bookkeeping |
| `composer-wire-refusal` | `send_input` | Stop a refused send before echo or refresh and restore the previous switch |
| `composer-local-send` | `send_input` | Resume bottom-follow in the destination after local send |
| `composer-wire-finish` | `send_input` | Retain the draft while its addressed send is pending |
| `command-switch-target` | `send_command` | Record the scoped selection for a directly dispatched command |
| `direct-wire-query` | `send_command` | Normalize a quoted QUERY target before sending it |
| `direct-wire-query-text` | `send_command` | Pass the normalized command to the original send call |

#### `src/ui/mentions.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `mentions-filter-edit-menu` | `draw_mentions` | Install the standard edit menu in the Mentions filter |

#### `src/ui/mod.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `input-module` | `Module declarations` | Expose upstream composer helpers to fork modules |
| `emoji-module-access` | `Module declarations` | Expose upstream emoji helpers to fork modules |

#### `src/ui/paste.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `paste-captured-destination` | `PendingPaste` | Carry the original target in the paste prompt |
| `paste-queue-captured-destination` | `PasteQueue` | Keep the selected chat for paced paste |
| `paste-capture` | `ask_about_paste` | Capture the active conversation when opening the paste prompt |
| `paste-resolve-action` | `show_paste_dialog` | Reject a stale paste prompt before applying an action |
| `paste-queue-carry-destination` | `show_paste_dialog` | Transfer the captured target into the paced queue |
| `tracked-paste-join` | `show_paste_dialog` | Preserve accepted mention ranges when joining paste lines |
| `upgrade-paste-cursor` | `show_paste_dialog` | Place the caret in the room-keyed editor |
| `paste-share-check-destination` | `share_paste` | Validate the target again when background sharing completes |
| `paste-queue-check-destination` | `send_paste_queue` | Cancel the paced queue if the target goes away |
| `paste-queue-address` | `send_paste_queue` | Validate the captured relay target before the original paced send |

#### `src/ui/quick_switcher.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `quick-switcher-visible` | `show_quick_switcher` | Skip fork-hidden entries in switcher results |
| `switcher-edit-menu` | `show_quick_switcher` | Install the standard edit menu in the buffer switcher |
| `switcher-ime-focus` | `show_quick_switcher` | Keep focus on the editor during IME composition |
| `switcher-ime-focus-end` | `show_quick_switcher` | Close the focus guard |

#### `src/ui/read_sync.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `chat-selection-read-sync` | `syncs_read` | Defer eager mark-read for paint-tracked chats |
| `chat-read-sync-left` | `read_sync_left` | Leave tracked chats to their earned relay update |
| `chat-follow-on-selection` | `follow_in_weechat` | Defer tracked relay follow until the selected row is seen |
| `relay-read-sync-tick` | `read_sync_tick` | Service paint-earned updates before legacy timers |
| `relay-read-sync-earned` | `read_sync_tick` | Limit the legacy mark-read command to untracked relay buffers |
| `relay-read-refresh-confirmed` | `read_in_weechat` | Refresh the retained target after an upstream sync response |

#### `src/ui/scripts.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `script-action-destination` | `ScriptState` | Keep the relay target with a script action |
| `script-action-issue` | `ScriptState` | Dispatch the script command against its captured target |
| `script-download-check-destination` | `ScriptState` | Revalidate script selection before fetching the prompt |
| `script-download-prompt-destination` | `ScriptState` | Bind the script download prompt to its relay session |
| `script-download-capture` | `opened_script_manager` | Capture the relay and displayed source row for a script download |
| `script-download-expire` | `check_script_downloads` | Retire the captured target after a completion timeout |
| `script-download-check-finish` | `check_script_downloads` | Take the target belonging to the completed check |
| `script-download-own-prompt` | `check_script_downloads` | Carry the completed check target into the prompt |
| `script-download-confirm-destination` | `show_script_downloads_prompt` | Revalidate the destination when confirming the download |
| `script-download-destination-reason` | `show_script_downloads_prompt` | Explain why a pending script download cannot be sent |
| `script-download-confirm-current` | `show_script_downloads_prompt` | Require the original active script destination at confirmation |
| `script-download-enabled` | `show_script_downloads_prompt` | Release the captured target after confirmation |
| `script-download-dismissed` | `show_script_downloads_prompt` | Release the captured target after dismissal |
| `script-action-capture-open` | `draw_script_panel` | Capture the target when opening script action controls |
| `script-action-confirm-destination` | `draw_script_panel` | Keep the pending confirmation tied to the source script buffer |
| `scripts-filter-edit-menu` | `show_script_panel` | Install the standard edit menu in the script filter |
| `script-action-destination-reason` | `show_script_panel` | Explain why a queued script action cannot be sent |
| `script-action-confirm-current` | `show_script_panel` | Revalidate the active script destination before sending |

#### `src/ui/secure_storage.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `credentials-keyring-turn` | `run_keyring` | Reserve the process-wide provider turn before starting the keyring worker |
| `credentials-keyring-turn-lifetime` | `run_keyring` | Hold the provider turn through the actual keyring call |
| `credentials-kwallet-save` | `save_by_key` | Dispatch Linux KDE writes to KWallet |
| `credentials-local-save-turn` | `save_by_key` | Serialize direct keyring calls on platforms without a keyring worker |
| `credentials-kwallet-delete` | `delete_by_key` | Dispatch Linux KDE deletes to KWallet |
| `credentials-local-delete-turn` | `delete_by_key` | Serialize direct keyring calls on platforms without a keyring worker |
| `credentials-kwallet-load` | `load_by_key_checked` | Dispatch Linux KDE loads to KWallet |
| `credentials-local-load-turn` | `load_by_key_checked` | Serialize direct keyring calls on platforms without a keyring worker |

#### `src/ui/settings.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `settings-edit-menu-import` | Module imports | Make the standard edit menu available to Settings |
| `settings-highlight-edit-menu` | `chat_section` | Show the standard edit menu for highlight words |
| `credentials-save-profile` | `save_edited_profile` | Save explicitly typed passwords before opt-outs |
| `credentials-save-profile-end` | `save_edited_profile` | Close the guard around upstream password storage |
| `credentials-fileshare-settings` | `file_sharing_section` | Show the state of the checked Jirafeau lookup |
| `credentials-fileshare-upstream-ready` | `file_sharing_section` | Keep the original loader off the unavailable-wallet path |
| `credentials-fileshare-edit` | `file_sharing_section` | Disable editing while a server's passwords are unavailable |
| `credentials-fileshare-save` | `file_sharing_section` | Save only after the server's passwords are available |
| `credentials-fileshare-save-end` | `file_sharing_section` | Close the credential guard around the original save |
| `credentials-ssh-edit-hint` | `ssh_tunnel_form` | Keep the SSH field hint independent of the Save checkbox |
| `credentials-ssh-test-secret` | `ssh_tunnel_form` | Keep typed credentials and defer saved lookup to the worker |
| `credentials-ssh-test-profile` | `ssh_tunnel_form` | Capture the profile for the worker-side credential lookup |
| `credentials-ssh-test` | `ssh_tunnel_form` | Resolve the saved password before testing the tunnel on its worker |
| `credentials-session-escape` | `show_connections_window` | Let the session modal handle Escape first |
| `credentials-close-connections` | `show_connections_window` | Cancel the form or discard the session draft with the window |
| `credentials-manual-action` | `connections_contents` | Remember the requested Connect action until the list UI finishes |
| `credentials-cancel-edit` | `connections_contents` | Resume the suspended lookup when the form is cancelled |
| `credentials-edit-wallet-note` | `connections_contents` | Show the last wallet lookup and warn when the own key changes |
| `credentials-cancel-button` | `connections_contents` | Offer Cancel while a profile waits for credentials |
| `credentials-manual-connect` | `connections_contents` | Record Connect and defer the wallet lookup |
| `credentials-profile-status` | `connections_contents` | Display lookup status and defer the chosen session connection action |
| `credentials-session-prompt` | `connections_contents` | Paint a separate masked session prompt |
| `credentials-cancel-disconnect` | `connections_contents` | Cancel the wallet request before disconnecting |
| `credentials-queue-actions` | `connections_contents` | Dispatch deferred Connect, Edit and Delete while retaining upstream action blocks |
| `credentials-block-add` | `connections_contents` | Keep an in-flight profile action from being replaced by Add |

#### `src/ui/topic_editor.rs`

| Hook | Function or declaration | What it does |
| --- | --- | --- |
| `topic-destination` | `TopicEditor` | Store the guarded source of the topic editor |
| `topic-capture` | `open_topic_editor` | Capture the relay target before opening the editor |
| `topic-account-change` | `show_topic_editor` | Close the editor after an account change |
| `topic-confirm-destination` | `show_topic_editor` | Keep the editor bound to its original destination |
| `topic-edit-menu` | `show_topic_editor` | Install the standard edit menu in the topic editor |
| `topic-destination-reason` | `show_topic_editor` | Explain a stale topic destination in the editor |
| `topic-confirm-current` | `show_topic_editor` | Revalidate the target before sending the topic command |
