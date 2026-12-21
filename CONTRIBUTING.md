# Contributing

Thanks for helping. A few things keep the project consistent.

## Before you start

For anything bigger than a small fix, open an issue first so we can agree on the approach. Read [`docs/architecture.md`](docs/architecture.md) before you change code: it sets the crate boundaries, the four rules that must never break and the contract between frontend and backend.

## Workflow

1. Follow [Run it locally](README.md#run-it-locally) to get the app running. `pnpm dev` runs the interface on sample data, which is enough for most frontend work.
2. Commits use Conventional Commits: `type(scope): summary`, one short line.
3. Types that cross between Rust and the frontend are defined in [`src/lib/api/types.ts`](src/lib/api/types.ts) and mirrored in Rust with `#[serde(rename_all = "camelCase")]`. Change both together.
4. Rust: edition 2024, `thiserror` for errors, no `unwrap` or `expect` outside tests, no `unsafe`.
5. The interface is German with Swiss spelling (ss, never ß). Sample data must be made up: no real people's names or addresses in code, tests or fixtures.
6. Comment only what is surprising: a gotcha, an invariant, an outside constraint.
7. Before opening a PR:
   - `pnpm typecheck && pnpm test && pnpm build`
   - `cargo fmt --all --check`
   - `cargo clippy -p <crate> --all-targets -- -D warnings` and `cargo test -p <crate>` for every crate you touched

## Licensing of contributions

Stoke is licensed under the [Business Source License 1.1](LICENSE), and the licensor also sells commercial licenses. To keep that possible, by submitting a contribution you agree that:

- you wrote it or otherwise have the right to submit it, and
- you grant Leys Services a perpetual, worldwide, non-exclusive, royalty-free, irrevocable license to use, modify, sublicense and distribute your contribution under the project's license and under any other license, including commercial ones.

You keep the copyright to your contribution.
