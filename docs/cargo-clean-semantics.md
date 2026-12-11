# Audited Cargo Clean Semantics

`teamy-clean cargo` adapts its target-validation and layout classification rules from upstream [`rust-lang/cargo`](https://github.com/rust-lang/cargo) inspected at commit `63f1979ed782bd3b910ea8c9488db8ff1d472b59` (`MIT OR Apache-2.0`).

## Upstream Source Evidence

| Behavior | Upstream source (`63f1979ed782bd3b910ea8c9488db8ff1d472b59`) | How `teamy-clean cargo` applies it |
| --- | --- | --- |
| `CACHEDIR.TAG` creation | `crates/cargo-util/src/paths.rs:775-788` (`exclude_from_backups`) | Cargo writes `Signature: 8a477f597d28d172789f06886806bc55` followed by `# This file is a cache directory tag created by cargo.`. `teamy-clean` requires both lines so non-Cargo cache tags (`uv`, `pytest`, `mypy`, `sccache`) are never classified as Cargo targets. |
| `CACHEDIR.TAG` safety validation | `src/ops/cargo_clean.rs:157-186` (`validate_target_dir_tag`) | Reject symlink `CACHEDIR.TAG`, non-regular files, and mismatched 43-byte signatures. |
| Cross-compile nested tags | `src/compiler/layout.rs:149-165` (`Layout::new` + `outer_first`) | Cargo also writes `CACHEDIR.TAG` inside `<target-dir>/<triple>/`. `teamy-clean` folds nested cross-target tags under their enclosing `<target-dir>` to avoid double counting. |
| Classic and Rust 1.100 layouts | `src/compiler/layout.rs:13-116, 174-236` | Recognizes root metadata (`.rustc_info.json`, `.rustc-info.json`, `.cargo-lock`, `CACHEDIR.TAG`), profile directories (`debug`, `release`, custom `[profile.<name>]` `dir-name` verified by `.cargo-lock` / `.cargo-build-lock` / `.cargo-artifact-lock` / `build` / `deps` / `incremental` / `.fingerprint` / `examples`), and Cargo top-level dirs (`doc`, `package`, `tmp`, `cargo-timings`, `.metabuild`, plus `SharedStorageLayout` dirs when paired with Cargo markers). |
| Hardlink deduplication | `src/ops/cargo_clean.rs:620-704` (`count_bytes`, `FileId`) | Cargo hardlinks uplifted binaries and PDBs (`crates/cargo-util/src/paths.rs:606-659`). `teamy-clean` deduplicates Windows hardlinks by `(dwVolumeSerialNumber, nFileIndex)` so uplifted artifacts are never double-counted. |
| Deliberate safety improvement over `cargo clean` | `src/ops/cargo_clean.rs:126-140` | Upstream `cargo clean` removes the entire `target` directory blindly. `teamy-clean cargo` removes only recognized Cargo-toolchain and rust-analyzer (`flycheck*`, `rust-analyzer`, `rls`) artifacts, preserves any unrecognized scratch files or directories inside `target/`, and sets `remove_root_if_empty` only when no preserved siblings remain. |
