# Stoke architecture

## Processes

- **Stoke.app** (`src-tauri`, package `stoke-app`). Owns the sync engine, the network, the Keychain and the UI.
- **`stoke` CLI** (`crates/stoke-mcp`). `stoke mcp` is a stdio MCP server. It opens the same database, reads directly, and makes changes by writing to the ops queue. It never talks to a mail server.

Both share one SQLite database in WAL mode at `~/Library/Application Support/app.stokemail.desktop/stoke.db`. The app notices changes made by the CLI by polling `PRAGMA data_version`.

## Crates and what they may depend on

| Crate | Does | May depend on |
|---|---|---|
| `stoke-core` | Types, schema and migrations, queries, ops queue, activity log, FTS5 search, settings, rules model and matching, threading | nothing in the workspace |
| `stoke-privacy` | Sanitise mail HTML, detect trackers, block or rewrite remote content, clean links, parse `List-Unsubscribe`, make text previews | nothing in the workspace |
| `stoke-sync` | Account connections, Keychain, IMAP sync, IDLE, SMTP send, MIME parse and build, draining the ops queue | `stoke-core`, `stoke-privacy` |
| `stoke-ai` | Heuristic classifier, OpenRouter client (classify, summarise, rewrite) | `stoke-core` |
| `stoke-import` | Read Spark Desktop's local databases | `stoke-core` |
| `stoke-mcp` | MCP tools over the store | `stoke-core`, `stoke-privacy` |
| `stoke-app` | Tauri commands, events, custom protocols, background tasks | all of the above |

`stoke-core` uses synchronous `rusqlite`. Async callers wrap calls in `spawn_blocking`.

## Local-first data flow

1. **Sync in.** `stoke-sync` lists folders, fetches envelopes, flags and structure newest first, then bodies on demand and for recent unread mail. It writes through `stoke-core`. New mail passes through the ingest pipeline: thread assignment, contact upsert, tracker scan, heuristic category, rules, then the optional AI call.
2. **Read.** The UI calls Tauri commands that query `stoke-core`. Lists are paginated with opaque cursors. Nothing in the read path waits for the network.
3. **Change.** Every change (archive, move, flag, draft save) is applied to the local database first and appended to the **ops queue**. The sync engine drains the queue against IMAP and marks each op done or failed. A failed op is rolled back locally and reported.
4. **Notify.** After each write batch the app emits an event; the UI invalidates the affected queries.

## Ops queue

An op has: id, account, kind, payload (JSON), origin (`user`, `mcp`, `rule`), status (`pending`, `running`, `done`, `failed`), attempts, error, timestamps. Kinds: `setFlags`, `move`, `delete`, `appendDraft`, `deleteDraft`, `send`.

The `send` kind can only be enqueued through `ops_enqueue_send`, which exists only when `stoke-core` is built with the cargo feature `send`. Only `stoke-app` enables it. Cargo unifies features across a workspace build, so the feature alone is not a guarantee: the `stoke` CLI is always built on its own (`cargo build -p stoke-mcp`), and a check asserts that `cargo tree -p stoke-mcp -e features -i stoke-core` does not list `send`.

When an op fails for good, the store rolls the local change back and the app emits an `opFailed` event so the UI can tell the user.

Permanent IMAP deletion uses `UID EXPUNGE`. On servers without it, Stoke marks only the selected messages as deleted and reports the server limitation for an explicit permanent delete. Move and draft replacement use the same selected-message marking when needed.

When a server reassigns folder UIDs, the store detaches the old UIDs and keeps the local message rows until it reconciles the folder. An unambiguous match keeps its existing triage state. Pending work that carries only UIDs from the old generation expires.

## Activity log and undo

Each change with origin `mcp` or `rule` writes an activity entry: actor, human-readable summary, affected items and the state before the change. Undo cancels a move the sync worker has yet to claim and can queue inverse ops for changes already attempted. A newer pending move keeps its folder choice. Sent mail cannot be undone.

## Sending

`draft_send` is the only way mail leaves Stoke, and only the user can call it. It enqueues a `send` op that becomes due after the undo window (`general.undoSendSeconds`, default 5, 0 turns it off) or at the scheduled time. It returns that earliest send time and sets it as `send_at` on the draft. The draft is frozen while the send is queued or running. The store refuses edits, attachment changes, deletion and activity undo in the same transaction that checks the queue. `draft_cancel_send`, a user-only command, removes the op and unfreezes the draft while the op is pending.

A failed send returns the draft to the drafts folder and makes it editable. The app reports the failure immediately and keeps the reason with the draft across restarts. If the app quits inside the undo window, the queued send becomes eligible at its original due time after the app starts again.

The user's own thread actions are recorded the same way so the UI can offer undo: `threadsAction` returns an `undoId` for `activityUndo`. Those entries are kept out of `activityList`, which shows only what MCP and rules did.

## Mail rendering and privacy

- `stoke-privacy::sanitize` returns safe HTML plus a report (trackers blocked, images blocked, links cleaned). It removes scripts, forms, iframes, event handlers and external stylesheets.
- Remote images are replaced by a placeholder unless the message or the sender is trusted. When trusted, each `src` is rewritten to `stoke-remote://localhost/<token>`; the protocol handler in `stoke-app` fetches it in Rust, refuses blocklisted hosts and 1x1 pixels, and sends no cookies or referrer.
- Inline `cid:` images and attachments are served by `stoke-att://`. The remote image, logo and attachment protocols limit raster previews to 16,384 pixels per side and 32 million pixels total.
- Sender logos are served by `stoke-logo://localhost/<domain>`: fetched once in Rust, cached on disk.
- The UI shows mail HTML in an iframe with `sandbox` and no `allow-scripts`. Links open in the default browser after cleaning.
- Unsubscribe uses RFC 8058 one-click POST when the sender supports it, then `mailto:`, then the cleaned link.
- The sanitiser marks its output for the frontend, and strips any `data-*` attribute a sender supplied so these cannot be faked:
  - a blocked or missing image becomes `<span data-stoke-placeholder="blocked|missing">` carrying the image's size;
  - a link gets `data-stoke-host` (the real destination), `data-stoke-mismatch="true"` when its text names another site, and `data-stoke-cleaned="true"` when tracking parameters or a redirect wrapper were removed.
  - sanitised stylesheets carry `data-stoke-sanitized` so the reader can put them in the iframe head.
- Quoted mail in a reply or forward is a `<blockquote type="cite">`.
- Each account's signature is plain text. Core writes it into every new draft as `<div class="stoke-signature">`, between the written text and the quote. The composer swaps that block when the sender changes, and MCP keeps it when it rewrites the text above.
- The frontend wraps mail HTML for the iframe with its own CSP (`default-src 'none'; img-src stoke-remote: stoke-att: data:; style-src 'unsafe-inline'; font-src 'self'`) and a `no-referrer` meta as a second line of defence, and catches link clicks itself. `font-src 'self'` only lets the frame use the Figtree files bundled with the app; it reaches nothing outside the app's own origin.
- Draft bodies are untrusted too: MCP and other mail apps can write them. The app sanitises `Draft.bodyHtml` before the compose view loads it.
- A message whose body is not downloaded yet is returned at once with `body.pending` set. HTML inbox snippets come from the visible-text extractor and are stored once. The app rebuilds older cached snippets in the background. The read path never waits for the network.

## AI

Heuristics run first and are free: `List-Unsubscribe` or `List-Id` means newsletter; `noreply` senders and `Auto-Submitted` mean notification; a known contact you have written to means person. Only mail the heuristics cannot place goes to OpenRouter, and only if the user enabled it. The request carries sender, subject and a trimmed text body, nothing else. The key is in the Keychain.

Routing (checked against the live API on 2026-12-12):

- Requests go to OpenRouter's EU region, `https://eu.openrouter.ai/api/v1`, with `provider: { zdr: true, data_collection: "deny" }`. OpenRouter then refuses the request when no zero-retention endpoint in Europe (EU/EEA, UK, Switzerland) can serve it. Stoke never falls back to another region on its own.
- The EU region needs an OpenRouter Business or Enterprise plan and costs about 10% more. When the stored key cannot use it, the app says so; the user may then switch EU-only off, which keeps zero retention but drops the region guarantee.
- `aiModels` is built from two public lists, not from a table in the code: `eu.openrouter.ai/api/v1/models` (models served in the EU region) and `openrouter.ai/api/v1/endpoints/zdr` (endpoints with zero retention, `safety_retention: false`). A pill in the UI is shown only when the lists say so.

## Sichten

Sichten (`docs/sichten.md`) is the inbox triage mode. `siftQueue` builds cards from the local database: per sender, or per thread for people. Each card carries the sender's history (opened, answered, where earlier mail went) and a suggestion from `stoke_ai::sift::suggest`, so nothing waits for the network. `siftAssess` sends up to 12 unclear mails to OpenRouter under the same rules as classification (visible text only, EU routing, zero retention, daily cap). The app downgrades any trash or spam suggestion that touches protected mail or someone the owner has written to. `siftApply` checks each thread's snapshot and leaves changed ones alone. It applies the decision, and with `future` a rule or sender flag, in one transaction with one hidden undo entry. Undoing that entry reverts kept rows, the rule, the contact flags and the mail, newest first. An unsubscribe already sent stays sent. A kept thread is recorded in `sift_kept` and returns when newer inbox mail arrives.

## MCP

Tools: list accounts, folders and threads; search; read a thread; list and read contacts; create, update and delete drafts; move, archive, trash, mark read or unread, star, set important; read the activity log. There is no send tool, and MCP cannot attach files to a draft (that could leak local files). Each tool checks the global toggles in settings and the per-account access level (`none`, `read`, `triage`).

## IPC contract

`src/lib/api/types.ts` is canonical. It defines every type and the `StokeApi` interface.

- Each `StokeApi` method maps to one Tauri command named in snake_case (`threadsList` is `threads_list`). Arguments are passed as an object with the parameter names in camelCase.
- Rust types that cross the boundary mirror the TypeScript types with `#[serde(rename_all = "camelCase")]`; tagged unions use `#[serde(tag = "kind")]` (or `tag = "type"` for events).
- Commands return `Result<T, String>` where the string is a short German message fit to show to the user.
- Events are emitted on the channel `stoke://event` with a `StokeEvent` payload.
- Times are Unix milliseconds. Ids are integers.

The frontend talks to the backend only through `src/lib/api`. It ships two adapters: `tauri` (real) and `mock` (fixtures, used by `pnpm dev` in a browser and by tests).

## Local macOS package

Run `pnpm build:app` for the macOS app or `pnpm build:dmg` for the installer. The build compiles `stoke-mcp` separately, bundles it in `Stoke.app/Contents/MacOS`, and verifies the signature.

Set `APPLE_SIGNING_IDENTITY` or put the Developer ID Application certificate's SHA-1 fingerprint on one line in the git-ignored `.stoke-signing.local` file. Developer ID builds sign the CLI, app and disk image with secure timestamps. Unconfigured builds use ad hoc signing for local testing.
