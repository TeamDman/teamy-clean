# Teamy Clean

Inspectable Cargo and build-artifact cleanup planner that discovers targets via `teamy-mft` (or direct `--path` scans), validates recognized toolchain artifacts without spawning `cargo` processes, measures hardlink-deduplicated disk usage live, and emits reviewable `teamy-mover` `DeletePlanV2` files.

`teamy-clean` never deletes target files itself: it reports reclaimable bytes and writes an inert delete plan for `teamy-mover delete apply`.

## Template Provenance

Scaffolded from `TeamDman/teamy-rust-cli` at revision `b8dd9d6014c2e7bfb803d113bd8cebfcef95a75c` and updated to the Teamy Facet `0.50.0-rc.11` / Figue `6.0.0-rc.9` / `teamy-tracing 0.3.1` / `jiff 1.0.3` stack (zero `chrono`, zero first-party `serde`).

## Usage

```powershell
# Plan cleanup of Cargo targets across drive G: (writes a timestamped plan under the cache dir)
teamy-clean cargo --drive G

# Or choose an explicit plan path (or pass --no-plan for a pure read-only summary):
teamy-clean cargo --drive G --plan-file cargo-clean.plan.json

# Review the summary, then apply with the printed teamy-mover command:
teamy-mover delete apply --plan-file "<printed-plan-path>"
```

## Environment Variables

- `TEAMY_CLEAN_HOME_DIR`: overrides the resolved application home directory.
- `TEAMY_CLEAN_CACHE_DIR`: overrides the resolved cache directory.

## Quality Gate

```powershell
./check-all.ps1
```
