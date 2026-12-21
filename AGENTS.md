# arkos — agent instructions

## What this repo is

Arkos (atlas `mh-shimatsu-001`) scans a volume or folder into `shimatsu.sqlite`, rolls folder sizes
up, diffs snapshots and exports a static HTML treemap. It is read-only and has no network code.

## Build / test

`cargo fmt --check`, `cargo clippy --all-targets`, `cargo test`. Set `ARKOS_HOME` to a scratch
folder when running the binary by hand.

## Layout

`src/scan/` (MFT and walk), `src/db/` (schema 0001, retention), `src/tree.rs` (HTML report),
`tests/contract.rs` (spec gates), `docs/spec-m0.md` (build contract).

## Conventions

The treemap HTML inlines the canon tokens from `design/uika-canonical.css`; keep it free of network
requests and scripts, and escape every path with `html_escape`. Gold is the one accent; red lining
is for warnings only.

## Gotchas

DupliCut reads Arkos's tables. A schema change here breaks DupliCut unless both move together.

<!-- uika:law:begin -->
## Uika estate law (generated; never this block)
- **Session start:** on open-ended resumption or multi-file edits, run mtime freshness scan and read `WORKSTACK.md` (`LEARNINGS.md` before heavy builds if present); skip on scoped/named targets.
- **Posture:** near-autopilot, secrets locked, self-edit lock full (governance files locked; `WORKSTACK.md` thread edits allowed, never its `Verification` section).
- **Git & names:** `<harness>.<role>` ({claude, codex, opencode, cline, gemini, commandcode, dsh, freebuff, mimo, hermes}; {tower, scout, impl, review, judge}; model is a field); branch `<feat|fix|docs|chore>/<kebab>` (<= 4 words). Never push or rewrite main.
- **Prose (ADR-0062):** direct claims with numbers and file names, noun-phrase headers, no metaphors (`skills/plain-prose`).
- **Native rendering (ADR-0077):** Chromium/WebView2 for prototyping/testing only; ship native rendering in live builds (`skills/native-rendering`).
- **Incidents & finish (ADR-0071):** log Encore SIM in `LEARNINGS.md` (if present) on failures, OOM, timeouts, or workarounds; update `WORKSTACK.md` with `From→To / Done / Next / Files / Verify / Blockers` and run repo tests (or `uika session check` if `uika` is on PATH).
<!-- uika:generated from estate.json; edit the source, not this file -->
<!-- uika:docs v1 · sha256:122c69acf9d1 -->
<!-- uika:law:end -->
