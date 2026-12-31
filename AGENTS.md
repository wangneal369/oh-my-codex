# oh-my-codex (`D:\Project\codex`)

## Build & Test Policy (Cloud CI Only)

- **Do NOT run `cargo build`, `cargo test`, `cargo check`, or `cargo clippy` locally on this Windows machine.** The 155-crate Rust workspace produces 20–70 GB MSVC target directories and compiles 3–5x slower locally than cached GitHub Actions runners.
- **Run all Rust builds, unit/integration tests, and clippy on GitHub Actions** via `.github/workflows/omc-ci.yml` (triggers automatically on PRs to `main`, pushes to `main` / `feat/*` / `fix/*`, and `workflow_dispatch`, with cross-branch `Swatinem/rust-cache@v2` caching across `ubuntu-24.04` and `windows-latest`).
- Inspect remote runs with `gh run list --repo wangneal369/oh-my-codex`, `gh run watch <id> --repo wangneal369/oh-my-codex --exit-status`, and `gh run view <id> --repo wangneal369/oh-my-codex --log-failed`.
- Lightweight non-Rust checks (e.g., `python -B -m unittest` on `codex-rs/skills/tests`) may still run locally.

## Domain & Architecture References

- Domain vocabulary: `GLOSSARY.md`
- Architecture Decision Records: `docs/adr/`
- Issue tracker & PRs: GitHub `wangneal369/oh-my-codex` via `gh` CLI
