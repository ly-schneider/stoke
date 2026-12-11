# Work packages

Status and discussion live in Mado, project `stoke` (key `STK`), under the epic STK-1. This file only maps each package to the paths it owns.

| Mado | Package | Owns |
|---|---|---|
| STK-2 | Project setup, architecture, IPC contract, design assets | root files, `docs/`, `design/`, `src/lib/api/types.ts` |
| STK-3 | Core store: schema, types, queries, ops queue, activity log, search, rules model | `crates/stoke-core` |
| STK-4 | Frontend: design system, app shell, all screens on the mock API | `src/` (except `lib/api/types.ts`), `index.html`, `package.json`, Vite and TS config |
| STK-5 | Privacy engine: sanitise HTML, trackers, remote content, links, unsubscribe | `crates/stoke-privacy` |
| STK-6 | Mail sync: IMAP engine, IDLE, SMTP, MIME, Keychain, ops drain | `crates/stoke-sync` |
| STK-7 | App shell: Tauri commands, events, custom protocols, wiring the frontend | `src-tauri` |
| STK-8 | Built-in AI: heuristics, OpenRouter classify, summarise, rewrite | `crates/stoke-ai` |
| STK-9 | Spark import and first-run onboarding | `crates/stoke-import`, onboarding wiring |
| STK-10 | MCP server: tools, permissions, activity log, undo; no send | `crates/stoke-mcp` |
| STK-11 | Rules, block and spam, unsubscribe, image trust, AI in the ingest pipeline | across `stoke-sync`, `src-tauri` |
| STK-12 | Compose and send end to end: drafts, reply, forward, attachments, send later | across `stoke-sync`, `src-tauri`, `src/` |
| STK-13 | Review, hardening, packaging | all |

Agents: when you start, set your task to `in_progress`. When you finish, post your summary as a comment on your task and set it to `in_review`. The orchestrator sets `done` after review. Do not edit other tasks.
