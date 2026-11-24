<!-- encore:sim -->
# Learnings (Encore SIM Memory, ADR-0071)

New entries follow the Structured Incident Memory schema (`arXiv:2611.18856v1`):
`Area` (`skills|video|deploy|design|state-machines|delegation|cli|security|data`), `Problem cluster`, `Root cause`, `Rationale`, `Predicted vs observed`, and `Provenance`.


## 2026-11-24: quick-xml advisories in the panel build and the eframe upgrade

- **Area:** security
- **Problem cluster:** dependency advisories in an optional feature; build-time system libraries pulled in by default features
- **Root cause:** eframe 0.31 reached quick-xml 0.30 through `accesskit_unix` and zbus (RUSTSEC-2026-0194, -0195) in Linux builds with `--features panel`. After the upgrade, `accesskit_winit`'s default features turned on `winit/wayland` without `wayland-dlopen`, so `wayland-sys` looked for libwayland through pkg-config at build time.
- **Rationale:** eframe 0.33.3 is the newest release whose minimum Rust (1.88) fits the crate's `rust-version` of 1.89, and it drops quick-xml 0.30. An optional Linux-only `winit` entry with `wayland-dlopen` moves the libwayland lookup to run time, so a panel build needs no Wayland development files.
- **Predicted vs observed:** predicted a version bump plus egui API fixes. Observed four API renames, the `wayland-sys` build failure, and a panic at panel start under Xvfb because `libxkbcommon-x11.so` was missing. That library is a run-time need that 0.31 already had, and installing `libxkbcommon-x11-0` cleared it.
- **Provenance:** `cargo audit` after merging main into mariyaholic/arkos#3; fixed in mariyaholic/arkos#10 (`ca30ba0`); `cargo tree -e features -i winit` traced the Wayland feature.
