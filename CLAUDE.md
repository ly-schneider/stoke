# Stoke

Stoke is a fast macOS mail client: Rust core, Tauri v2 shell, React frontend. Mail and contacts only, no calendar. Built for four to five IMAP/SMTP accounts with a unified inbox.

Read `docs/architecture.md` before changing anything. It defines the crate boundaries, the invariants and the IPC contract. `docs/work-packages.md` lists who owns what.

## Layout

- `crates/stoke-core`: domain types, SQLite store, ops queue, activity log, search. No network.
- `crates/stoke-privacy`: mail HTML sanitising, tracker and remote-content blocking, link cleaning, unsubscribe parsing. Pure functions.
- `crates/stoke-sync`: IMAP sync engine, SMTP send, MIME, keychain.
- `crates/stoke-ai`: local heuristics and the OpenRouter client.
- `crates/stoke-import`: Spark Desktop import.
- `crates/stoke-mcp`: the `stoke` CLI; `stoke mcp` is the MCP server for Claude.
- `src-tauri`: the Tauri app (`stoke-app`): commands, events, custom protocols.
- `src`: React frontend. `src/lib/api/types.ts` is the canonical IPC contract.
- `design/`: approved designs (reference PNGs, brand assets, measures).

## Commands

- `pnpm dev`: frontend alone in a browser on the mock API (port 1420).
- `pnpm tauri dev`: the real app.
- `pnpm typecheck`, `pnpm test`, `pnpm build`: frontend checks.
- `cargo check -p <crate>`, `cargo test -p <crate>`, `cargo clippy -p <crate> --all-targets`: Rust checks. Prefer `-p` over `--workspace` while other agents are building.

## Rules

- **Stay in your package.** Edit only the paths your work package owns. Shared files (`Cargo.toml` at the root, `src/lib/api/types.ts`, `docs/architecture.md`, this file) are changed by the orchestrator. If you need a change there, say so in your final report instead of editing.
- **Do not commit, push, or create branches.** The orchestrator handles git.
- **Check library docs first.** Before using a library API (Tauri, rusqlite, async-imap, lettre, mail-parser, ammonia, rmcp, reqwest, keyring, TanStack, Tailwind), look it up with Context7. Add dependencies with `cargo add` or `pnpm add` so you get current versions.
- **Comments:** only where something is surprising or non-obvious (a gotcha, an invariant, an external constraint). No narration, no restating the code.
- **Rust:** edition 2024, `thiserror` for library errors, no `unwrap`/`expect` outside tests, no `unsafe`. Types that cross IPC use `#[serde(rename_all = "camelCase")]` and must match `src/lib/api/types.ts` exactly.
- **Tests:** every crate has unit tests for its core logic. A work package is done only when `cargo test -p <crate>` and `cargo clippy -p <crate> --all-targets` pass, or `pnpm typecheck && pnpm test && pnpm build` for the frontend.
- **UI text is German** with Swiss spelling (ss, never ß). Sample data must be fictional; never put real addresses of the owner into code, tests or fixtures.
- **Design:** match `design/screens/*.png` and `design/README.md`. Dark, charcoal, Figtree only, rounded, pill buttons, separation by tint and spacing instead of borders. Amber (`--ember`) appears only where it means "needs you". No gradients, no glass, no emoji as UI, no AI sparkles or chat bubbles.

## Invariants that must never break

1. The webview never loads remote content directly. Mail HTML is sanitised in Rust and shown in a sandboxed iframe; remote images load only through the `stoke-remote` protocol, which applies the blocklist and the per-sender trust setting.
2. The MCP server cannot send mail. `stoke-mcp` does not depend on `stoke-sync` and exposes no send tool. Sending happens only through the `draft_send` Tauri command, triggered by the user in the UI.
3. Passwords and API keys live in the macOS Keychain, never in SQLite, logs or error messages.
4. Every change made through MCP or a rule is written to the activity log with enough state to undo it.
