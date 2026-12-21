<p align="center">
  <img src="src-tauri/icons/128x128@2x.png" alt="Stoke app icon" width="84">
</p>

<h1 align="center">Stoke</h1>

<p align="center">
  Stoke is a fast mail client for macOS that puts a handful of IMAP accounts in one inbox.<br>
  It blocks trackers by default, and Claude can sort your mail through MCP but can never send it.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-BSL%201.1-0a0a0a" alt="License: BSL 1.1"></a>
  <img src="https://img.shields.io/badge/Rust-2024-0a0a0a?logo=rust&logoColor=white" alt="Rust 2024 edition">
  <img src="https://img.shields.io/badge/Tauri-2-0a0a0a?logo=tauri&logoColor=white" alt="Tauri 2">
  <img src="https://img.shields.io/badge/React-19-0a0a0a?logo=react&logoColor=white" alt="React 19">
  <img src="https://img.shields.io/badge/macOS-only-0a0a0a?logo=apple&logoColor=white" alt="macOS only">
</p>

<p align="center">
  <a href="#run-it-locally">Run it locally</a> ·
  <a href="docs/architecture.md">Architecture</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

<br>

<p align="center">
  <img src="design/build-screens/01-posteingang.png" alt="Stoke's unified inbox: accounts and folders on the left, the mail list in the middle, and a newsletter on the right with a notice that two trackers were blocked and four images were not loaded" width="100%">
  <br>
  <sub>The unified inbox with five accounts. Every name and mail in it is made up.</sub>
</p>

## What it is

Stoke is a desktop mail client for one person with four or five mail accounts. It reads and sends over IMAP and SMTP, keeps your mail in a SQLite database on your Mac and shows all inboxes as one. Reading never waits for the network: a change applies locally first and reaches the server in the background.

It covers most of what Spark Desktop does, and it imports accounts, folders and contacts from Spark. The interface is in German, with Swiss spelling.

## What it does

1. **One inbox.** Each account shows up with its folders, and the unified inbox has tabs for Wichtig, Personen and Newsletter. Local rules of thumb sort the mail first. Only mail they can't place goes to the AI, and only if you turned it on.
2. **Sichten.** A full-window mode for clearing a big inbox with the keyboard. It groups mail by sender, so one key clears everything a newsletter has sent you, and it suggests what to do from what you did with that sender before. Hold ⇧ and the decision becomes a rule for future mail. Every step can be undone.
3. **Privacy by default.** Mail HTML is cleaned in Rust and shown in a sandboxed frame. Tracking pixels and remote images stay blocked. Images load through Stoke itself and only for senders you trust, once or always. Links lose their tracking parameters and show where they really go.
4. **Writing.** Undo send for up to 30 seconds, send later, a signature per account, and forwards that carry the original's attachments.
5. **Rules and cleanup.** Rules, blocked senders, spam senders and unsubscribe, with one-click unsubscribe where the sender supports it.
6. **Claude over MCP.** The app comes with a `stoke` command-line tool, and `stoke mcp` is an MCP server. Claude can read, search, write drafts and file mail, within the access you set for each account. It has no way to send: its drafts wait for you in the app. Every change it makes is logged and can be undone.
7. **AI with your own key.** Optional and through your own OpenRouter key: importance and category for mail the rules of thumb can't place, thread summaries and help with writing. Requests go to OpenRouter's EU region with zero data retention, and Stoke doesn't fall back to another region unless you switch that off.
8. **Import from Spark.** Accounts, folders and contacts come over in one step. Passwords don't: you enter them once, and they go to the macOS Keychain.

## What it doesn't do

Stoke runs on macOS only, and the interface is German only. It signs in with a password, so Gmail and iCloud need an app-specific password, and accounts that only allow OAuth sign-in, such as many Microsoft 365 accounts, don't work. There's no calendar, no Exchange or JMAP, no iPhone app and no sync of settings between Macs. There's no notarized download yet either, so you build it yourself.

If you want a mail client that runs on every device and comes with support, Spark and Apple Mail do that well. Stoke makes sense when you want a few accounts in one fast inbox, strict privacy defaults, and Claude as a helper that can't send mail in your name.

## How it's built

Stoke is a Rust workspace with a Tauri 2 shell and a React frontend. The app owns the network, the Keychain and the window. The `stoke` command-line tool opens the same database, reads from it directly and makes changes through the same queue the app works through, so it never talks to a mail server itself.

Four rules hold everywhere in the code:

1. The webview never loads remote content directly. Remote images only come through the `stoke-remote` protocol, which applies the blocklist and your trust setting for the sender.
2. The MCP server can't send mail. `stoke-mcp` doesn't depend on the sync crate, and a test makes sure the core's send feature never reaches it.
3. Passwords and API keys live in the macOS Keychain, never in SQLite, logs or error messages.
4. Every change made through MCP or a rule goes into the activity log with enough state to undo it.

The full picture, including the ops queue, sending and the IPC contract, is in [`docs/architecture.md`](docs/architecture.md).

## Where to find things

| Folder | What's inside |
| :-- | :-- |
| [`crates/stoke-core`](crates/stoke-core) | Types, SQLite store and migrations, ops queue, activity log with undo, search, threading, rules |
| [`crates/stoke-privacy`](crates/stoke-privacy) | HTML sanitiser, tracker and remote-content blocking, link cleaning, unsubscribe parsing |
| [`crates/stoke-sync`](crates/stoke-sync) | IMAP sync with IDLE, SMTP sending, MIME, Keychain |
| [`crates/stoke-ai`](crates/stoke-ai) | Local rules of thumb and the OpenRouter client |
| [`crates/stoke-import`](crates/stoke-import) | Reads accounts, folders and contacts from Spark Desktop |
| [`crates/stoke-mcp`](crates/stoke-mcp) | The `stoke` command-line tool and its MCP server |
| [`src-tauri`](src-tauri) | The app: Tauri commands, events, custom protocols, background work |
| [`src`](src) | React frontend. [`src/lib/api/types.ts`](src/lib/api/types.ts) is the contract with the backend |
| [`design`](design/README.md) | Approved screens, brand assets and measures |

<details>
<summary><b>Tech stack</b></summary>

| Part | Built with |
| :-- | :-- |
| Core | Rust 2024, rusqlite with SQLite FTS5, thiserror |
| Mail | async-imap, lettre, mail-parser |
| Privacy | ammonia and a CSS filter of its own |
| App | Tauri 2 with custom protocols for remote images, attachments and sender logos |
| Frontend | React 19, TypeScript, Vite, Tailwind CSS 4, TanStack Query and Virtual, Phosphor icons, Figtree |
| AI | OpenRouter, EU region, zero data retention |
| MCP | rmcp over stdio |
| Secrets | macOS Keychain through keyring |

</details>

## Run it locally

You need macOS with the Xcode command line tools, a current stable Rust, and Node.js 22 or newer with pnpm.

```bash
pnpm install
pnpm dev          # the interface alone, on made-up mail, at http://localhost:1420
pnpm tauri dev    # the real app
```

`pnpm dev` is the quickest way to look around. It runs the whole interface in a browser with sample accounts, so you don't need a mail server.

To build the app and an installer:

```bash
pnpm build:dmg    # Stoke.app and a .dmg under target/<host>/release/bundle
```

Without a signing identity the build is signed ad hoc, which is enough to run it on your own Mac. To sign with a Developer ID, set `APPLE_SIGNING_IDENTITY` or put the certificate's SHA-1 fingerprint in a git-ignored `.stoke-signing.local` file.

To let Claude use your mail, add the MCP server and then choose what it may do under Einstellungen → KI and for each account under Einstellungen → Konten:

```bash
claude mcp add stoke -- /Applications/Stoke.app/Contents/MacOS/stoke mcp
```

`stoke status` shows the database path and the permissions currently set.

<details>
<summary><b>Running the tests</b></summary>

```bash
pnpm typecheck && pnpm test && pnpm build
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Tests never touch a real account, the real Keychain or OpenRouter. The tests against a real mail server are skipped by default. To run them with GreenMail:

```bash
crates/stoke-sync/tests/live/greenmail.sh start
STOKE_LIVE_IMAP=127.0.0.1:3143 STOKE_LIVE_SMTP=127.0.0.1:3025 \
  cargo test -p stoke-sync --test live_server -- --ignored
crates/stoke-sync/tests/live/greenmail.sh stop
```

</details>

## Contributing and security

Pull requests are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md) first, and report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## License

Stoke is source-available under the [Business Source License 1.1](LICENSE). That is not an OSI open source license.

- Individuals can use it for free for personal, non-commercial use, and so can non-profits and schools.
- Businesses and freelancers with 10 or fewer people and less than USD 100,000 in revenue in the previous year can use it for free, including as the mail client for the whole team.
- Nobody can offer Stoke to others as a hosted or managed service, or build it into a product they sell, without a commercial license.
- Everyone else needs a commercial license to use it in production. Write to levyn.schneider@leys.ch.
- Each version becomes GNU AGPL v3.0 or later four years after it's published.

You can always read the code, change it and run it to develop, test or try it out. The sample sender logos in [`design/sample-logos`](design/sample-logos) belong to their owners and are only there for the sample data.

<br>

<p align="center">
  <sub>Built by Levyn Schneider in Mühlethurnen, Switzerland.</sub>
</p>
