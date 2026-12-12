use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use teamy_cancellation::CancellationToken;
use teamy_clean::cleaners::cargo::run_cargo_clean_plan;
use teamy_clean::discovery::discover_cachedir_tags_via_mft;
use teamy_clean::domain::CARGO_CLEAN_REPORT_V1;
use teamy_clean::domain::CargoCleanReport;
use teamy_clean::domain::CargoCleanRequest;
use teamy_clean::domain::CargoCleanScope;
use teamy_clean::domain::DeleteMode;
use teamy_clean::domain::DriveLetter;
use teamy_clean::domain::PlanDestination;
use teamy_clean::domain::SkippedCandidateReason;
use teamy_clean::mover_plan::DELETE_PLAN_V2;
use teamy_clean::mover_plan::DeleteActionV2;
use teamy_clean::mover_plan::DeletePlanV2;
use tempfile::TempDir;

fn write_cargo_tag(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n# For information about cache directory tags see https://bford.info/cachedir/\n",
    )
    .unwrap();
}

fn teamy_mover_binary() -> Option<PathBuf> {
    let sibling = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .join("teamy-mover")
        .join("target")
        .join("debug")
        .join(if cfg!(windows) {
            "teamy-mover.exe"
        } else {
            "teamy-mover"
        });
    sibling.is_file().then_some(sibling)
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end integration test exercising discovery, planning, NDJSON separation, and teamy-mover execution together"
)]
fn cargo_clean_e2e_preserves_scratch_dedups_hardlinks_and_applies_via_teamy_mover() {
    let temp = TempDir::new().unwrap();

    // 1. Clean repo: Cargo target with hardlinked uplifted binary + flycheck0 + .rustc_info.json.
    let repo_clean = temp.path().join("repo-clean");
    fs::create_dir_all(repo_clean.join("src")).unwrap();
    fs::write(
        repo_clean.join("Cargo.toml"),
        "[package]\nname = \"repo-clean\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(repo_clean.join("src").join("main.rs"), "fn main() {}\n").unwrap();
    let clean_target = repo_clean.join("target");
    write_cargo_tag(&clean_target);
    let clean_out = clean_target
        .join("debug")
        .join("build")
        .join("repo-clean")
        .join("out");
    fs::create_dir_all(&clean_out).unwrap();
    let bin_bytes = vec![0x5A_u8; 4096];
    let orig_bin = clean_out.join("repo-clean.exe");
    fs::write(&orig_bin, &bin_bytes).unwrap();
    fs::hard_link(&orig_bin, clean_target.join("debug").join("repo-clean.exe")).unwrap();
    fs::write(clean_target.join("debug").join(".cargo-lock"), b"").unwrap();
    fs::create_dir_all(clean_target.join("flycheck0")).unwrap();
    fs::write(clean_target.join("flycheck0").join("stderr"), b"ok").unwrap();
    fs::write(clean_target.join(".rustc_info.json"), b"{}").unwrap();

    // 2. Repo with agent scratch inside `target/relax-tool/` (must be preserved!).
    let repo_scratch = temp.path().join("repo-scratch");
    fs::create_dir_all(repo_scratch.join("src")).unwrap();
    fs::write(
        repo_scratch.join("Cargo.toml"),
        "[package]\nname = \"repo-scratch\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(repo_scratch.join("src").join("lib.rs"), "pub fn ok() {}\n").unwrap();
    let scratch_target = repo_scratch.join("target");
    write_cargo_tag(&scratch_target);
    fs::create_dir_all(scratch_target.join("debug")).unwrap();
    fs::write(
        scratch_target.join("debug").join("artifact.rlib"),
        b"123456",
    )
    .unwrap();
    fs::create_dir_all(scratch_target.join("relax-tool")).unwrap();
    fs::write(
        scratch_target.join("relax-tool").join("agent-notes.md"),
        b"preserve this scratch",
    )
    .unwrap();

    // 3. Non-Cargo cache directory with pytest CACHEDIR.TAG (must be skipped!).
    let py_cache = temp.path().join("py-project").join(".pytest_cache");
    fs::create_dir_all(&py_cache).unwrap();
    fs::write(
        py_cache.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n# Created by pytest test runner.\n",
    )
    .unwrap();
    fs::write(py_cache.join("state.json"), b"{}").unwrap();

    let plan_file = temp.path().join("cargo-clean.plan.json");
    let output = Command::new(env!("CARGO_BIN_EXE_teamy-clean"))
        .args([
            "--output-format",
            "json",
            "--log-format",
            "ndjson",
            "cargo",
            "--path",
        ])
        .arg(temp.path())
        .arg("--plan-file")
        .arg(&plan_file)
        .arg("--no-ui")
        .output()
        .expect("failed running teamy-clean");

    assert!(
        output.status.success(),
        "teamy-clean failed: status={:?}, stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    assert!(
        !stdout.contains('\x1b'),
        "JSON stdout must never contain ANSI escapes: {stdout}"
    );
    let report: CargoCleanReport =
        facet_json::from_str(&stdout).expect("stdout must parse as CargoCleanReport JSON");
    assert_eq!(report.version, CARGO_CLEAN_REPORT_V1);
    assert_eq!(report.mode, DeleteMode::Permanent);
    assert_eq!(report.totals.cleanable_targets, 2);
    assert_eq!(report.totals.hardlink_dedup_count, 1);
    assert!(report.totals.dedup_logical_bytes < report.totals.logical_bytes);
    assert_eq!(report.totals.preserved_entries_count, 1);
    assert!(
        report
            .skipped
            .iter()
            .any(|s| s.reason == SkippedCandidateReason::NonCargoCache)
    );

    let clean_report = report
        .targets
        .iter()
        .find(|t| t.label == "repo-clean")
        .expect("repo-clean should be reported");
    assert!(clean_report.will_remove_target_root);

    let scratch_report = report
        .targets
        .iter()
        .find(|t| t.label == "repo-scratch")
        .expect("repo-scratch should be reported");
    assert!(!scratch_report.will_remove_target_root);
    assert_eq!(scratch_report.preserved_entries.len(), 1);
    assert_eq!(
        scratch_report.preserved_entries[0].relative_path,
        "relax-tool"
    );

    // Verify stderr NDJSON lines are independent valid JSON without ANSI escapes.
    let stderr = String::from_utf8(output.stderr).expect("stderr must be UTF-8");
    assert!(!stderr.contains('\x1b'), "NDJSON stderr must be ANSI-free");
    for line in stderr.lines().filter(|l| !l.trim().is_empty()) {
        assert!(
            line.trim_start().starts_with('{') && line.trim_end().ends_with('}'),
            "expected NDJSON line on stderr, got: {line}"
        );
    }

    // Refuse overwriting existing plan without `--force`.
    let second = Command::new(env!("CARGO_BIN_EXE_teamy-clean"))
        .args(["cargo", "--path"])
        .arg(temp.path())
        .arg("--plan-file")
        .arg(&plan_file)
        .arg("--no-ui")
        .output()
        .expect("failed running second teamy-clean");
    assert!(
        !second.status.success(),
        "expected refusal when plan file already exists without --force"
    );

    // Apply the generated plan directly with the real `teamy-mover` binary!
    if let Some(mover_bin) = teamy_mover_binary() {
        let apply = Command::new(mover_bin)
            .args(["--output-format", "json", "delete", "apply", "--plan-file"])
            .arg(&plan_file)
            .output()
            .expect("failed running teamy-mover delete apply");
        assert!(
            apply.status.success(),
            "teamy-mover delete apply failed: status={:?}, stderr={}",
            apply.status.code(),
            String::from_utf8_lossy(&apply.stderr)
        );

        // Clean repo's `target/` was completely removed; source files stayed intact.
        assert!(!clean_target.exists());
        assert!(repo_clean.join("src").join("main.rs").is_file());

        // Scratch repo's `target/debug` was removed, while `target/relax-tool/agent-notes.md` and
        // `target/CACHEDIR.TAG` and `src/lib.rs` stayed completely intact!
        assert!(!scratch_target.join("debug").exists());
        assert_eq!(
            fs::read(scratch_target.join("relax-tool").join("agent-notes.md")).unwrap(),
            b"preserve this scratch"
        );
        assert!(scratch_target.join("CACHEDIR.TAG").is_file());
        assert!(repo_scratch.join("src").join("lib.rs").is_file());

        // Non-Cargo pytest cache was untouched.
        assert!(py_cache.join("state.json").is_file());
    }
}

#[test]
fn teamy_mover_aborts_directory_delete_when_unexpected_scratch_appears_after_planning() {
    let Some(mover_bin) = teamy_mover_binary() else {
        return;
    };

    let temp = TempDir::new().unwrap();
    let repo = temp.path().join("race-repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"race-repo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let target = repo.join("target");
    write_cargo_tag(&target);
    fs::create_dir_all(target.join("debug")).unwrap();
    fs::write(target.join("debug").join("expected.o"), b"obj").unwrap();

    let plan_file = temp.path().join("race.plan.json");
    let plan_out = Command::new(env!("CARGO_BIN_EXE_teamy-clean"))
        .args(["cargo", "--path"])
        .arg(temp.path())
        .arg("--plan-file")
        .arg(&plan_file)
        .arg("--no-ui")
        .output()
        .expect("failed running teamy-clean");
    assert!(plan_out.status.success());

    // Drop an unexpected scratch file inside `target/debug/` AFTER planning!
    let surprise = target.join("debug").join("surprise-agent-file.txt");
    fs::write(&surprise, b"never lose this").unwrap();

    let apply = Command::new(mover_bin)
        .args(["--output-format", "json", "delete", "apply", "--plan-file"])
        .arg(&plan_file)
        .output()
        .expect("failed running teamy-mover delete apply");
    assert!(apply.status.success());

    let apply_stdout = String::from_utf8(apply.stdout).unwrap();
    assert!(
        apply_stdout.contains("unexpected file"),
        "expected teamy-mover to report unexpected file failure: {apply_stdout}"
    );
    assert_eq!(fs::read(&surprise).unwrap(), b"never lose this");
    assert!(target.join("debug").join("expected.o").is_file());
}

#[test]
fn cargo_clean_deduplicates_nested_cross_target_tags_and_honors_doc_scope() {
    let temp = TempDir::new().unwrap();
    let repo = temp.path().join("cross-repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"cross-repo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();

    let target = repo.join("target");
    write_cargo_tag(&target);
    fs::create_dir_all(target.join("debug")).unwrap();
    fs::write(target.join("debug").join("host.bin"), b"host").unwrap();
    fs::create_dir_all(target.join("doc")).unwrap();
    fs::write(target.join("doc").join("index.html"), b"<html>host</html>").unwrap();

    let cross = target.join("wasm32-unknown-unknown");
    write_cargo_tag(&cross);
    fs::create_dir_all(cross.join("release")).unwrap();
    fs::write(cross.join("release").join("app.wasm"), b"wasm-bytes").unwrap();
    fs::create_dir_all(cross.join("doc")).unwrap();
    fs::write(cross.join("doc").join("index.html"), b"<html>wasm</html>").unwrap();

    let request = CargoCleanRequest {
        drives: Vec::new(),
        paths: vec![temp.path().to_path_buf()],
        scope: CargoCleanScope::Doc,
        profile: None,
        include_standalone: false,
        include_active_locks: false,
        include_ecosystem: true,
        exclude_substrings: Vec::new(),
        min_size_bytes: 0,
        plan_destination: PlanDestination::Disabled,
        mode: DeleteMode::Permanent,
        force_overwrite_plan: false,
        use_mft_daemon: false,
        mft_profile: None,
        mft_binary_override: None,
        no_ui: true,
    };

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let token = CancellationToken::new();
    let report = token
        .with_scope(|scope| runtime.block_on(run_cargo_clean_plan(&request, None, &scope)))
        .unwrap();

    // Nested `wasm32-unknown-unknown/CACHEDIR.TAG` must fold into the single `cross-repo` target.
    assert_eq!(report.totals.cleanable_targets, 1);
    assert!(!report.targets[0].will_remove_target_root);
    let rels: Vec<&str> = report.targets[0]
        .cleanable_items
        .iter()
        .map(|item| item.relative_path.as_str())
        .collect();
    assert!(rels.contains(&"doc"));
    assert!(rels.contains(&"wasm32-unknown-unknown/doc"));
    assert!(!rels.contains(&"debug"));
    assert!(!rels.contains(&"wasm32-unknown-unknown/release"));
}

#[test]
fn cargo_clean_recycle_bin_mode_emits_recycle_actions_in_plan_v2() {
    let temp = TempDir::new().unwrap();
    let repo = temp.path().join("recycle-repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"recycle-repo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let target = repo.join("target");
    write_cargo_tag(&target);
    fs::create_dir_all(target.join("debug")).unwrap();
    fs::write(target.join("debug").join("artifact.bin"), b"recycle-me").unwrap();
    fs::write(target.join(".rustc_info.json"), b"{}").unwrap();

    let plan_file = temp.path().join("recycle.plan.json");
    let output = Command::new(env!("CARGO_BIN_EXE_teamy-clean"))
        .args(["cargo", "--mode", "recycle-bin", "--path"])
        .arg(temp.path())
        .arg("--plan-file")
        .arg(&plan_file)
        .arg("--no-ui")
        .output()
        .expect("failed running teamy-clean");
    assert!(
        output.status.success(),
        "teamy-clean failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let raw_plan = fs::read_to_string(&plan_file).unwrap();
    let plan: DeletePlanV2 = facet_json::from_str(&raw_plan).unwrap();
    assert_eq!(plan.version, DELETE_PLAN_V2);
    assert!(
        plan.entries
            .iter()
            .any(|entry| entry.action == DeleteActionV2::RecycleDirectory
                && entry.relative_path == "debug")
    );
    assert!(
        plan.entries
            .iter()
            .any(|entry| entry.action == DeleteActionV2::RecycleFile
                && entry.relative_path == ".rustc_info.json")
    );
    assert!(plan.entries.iter().all(|entry| matches!(
        entry.action,
        DeleteActionV2::RecycleDirectory | DeleteActionV2::RecycleFile
    )));
}

#[cfg(windows)]
#[test]
fn mft_discovery_streams_candidates_and_propagates_nonzero_exit() {
    let temp = TempDir::new().unwrap();
    let args_log = temp.path().join("args.txt");
    let stub_ok = temp.path().join("fake-mft.cmd");
    let fake_tag_a = temp
        .path()
        .join("alpha")
        .join("target")
        .join("CACHEDIR.TAG");
    let fake_tag_b = temp.path().join("beta").join("target").join("CACHEDIR.TAG");
    fs::write(
        &stub_ok,
        format!(
            "@echo off\r\necho %* > \"{}\"\r\necho {}\r\necho {}\r\n",
            args_log.display(),
            fake_tag_a.display(),
            fake_tag_b.display()
        ),
    )
    .unwrap();

    let stub_fail = temp.path().join("fail-mft.cmd");
    fs::write(
        &stub_fail,
        "@echo off\r\necho simulated index missing 1>&2\r\nexit /b 2\r\n",
    )
    .unwrap();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let token = CancellationToken::new();
    let drives = [DriveLetter::parse("G").unwrap()];

    let mut streamed = Vec::new();
    let discovered = token
        .with_scope(|scope| {
            runtime.block_on(discover_cachedir_tags_via_mft(
                &drives,
                true,
                Some("custom-prof"),
                Some(&stub_ok),
                &scope,
                |path| streamed.push(path),
            ))
        })
        .unwrap();

    assert_eq!(discovered, vec![fake_tag_a.clone(), fake_tag_b.clone()]);
    assert_eq!(streamed, discovered);

    let recorded_args = fs::read_to_string(&args_log).unwrap();
    assert!(recorded_args.contains("query"));
    assert!(recorded_args.contains("<cachedir.tag>"));
    assert!(recorded_args.contains("--drive G"));
    assert!(recorded_args.contains("--density lines"));
    assert!(recorded_args.contains("--show-filtered"));
    assert!(recorded_args.contains("--daemon"));
    assert!(recorded_args.contains("--profile custom-prof"));

    let err = token
        .with_scope(|scope| {
            runtime.block_on(discover_cachedir_tags_via_mft(
                &drives,
                false,
                None,
                Some(&stub_fail),
                &scope,
                |_| {},
            ))
        })
        .unwrap_err();
    assert!(
        err.to_string().contains("simulated index missing"),
        "expected stderr message in error: {err:#}"
    );
}

#[test]
fn cargo_clean_defaults_to_cache_plan_file_and_supports_no_plan() {
    let temp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let repo = temp.path().join("auto-plan-repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"auto-plan-repo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let target = repo.join("target");
    write_cargo_tag(&target);
    fs::create_dir_all(target.join("debug")).unwrap();
    fs::write(target.join("debug").join("artifact.bin"), b"auto-plan").unwrap();

    // 1. Omitting `--plan-file` writes a timestamped plan under `TEAMY_CLEAN_CACHE_DIR/plans/`
    //    and prints the `Apply with:` hint.
    let auto_out = Command::new(env!("CARGO_BIN_EXE_teamy-clean"))
        .env("TEAMY_CLEAN_CACHE_DIR", cache_dir.path())
        .args(["--output-format", "json", "cargo", "--path"])
        .arg(temp.path())
        .arg("--no-ui")
        .output()
        .expect("failed running teamy-clean with default cache plan");
    assert!(
        auto_out.status.success(),
        "teamy-clean failed: {}",
        String::from_utf8_lossy(&auto_out.stderr)
    );
    let report: CargoCleanReport =
        facet_json::from_str(&String::from_utf8(auto_out.stdout).unwrap()).unwrap();
    let plan_path_str = report
        .plan_file
        .as_deref()
        .expect("default run should populate plan_file");
    let plan_path = Path::new(plan_path_str);
    assert!(
        plan_path.is_file(),
        "default plan file should exist on disk"
    );
    assert!(
        plan_path.starts_with(cache_dir.path().join("plans")),
        "expected plan inside cache/plans, got: {}",
        plan_path.display()
    );
    let hint = report
        .apply_command_hint
        .as_deref()
        .expect("default run should populate apply_command_hint");
    assert!(hint.contains("teamy-mover delete apply --plan-file"));
    assert!(hint.contains(plan_path_str));
    let parsed_plan: DeletePlanV2 =
        facet_json::from_str(&fs::read_to_string(plan_path).unwrap()).unwrap();
    assert_eq!(parsed_plan.version, DELETE_PLAN_V2);
    assert_eq!(parsed_plan.roots.len(), 1);

    // 2. Passing `--no-plan` writes no plan file and leaves `plan_file` and hint null.
    let no_plan_cache = TempDir::new().unwrap();
    let no_plan_out = Command::new(env!("CARGO_BIN_EXE_teamy-clean"))
        .env("TEAMY_CLEAN_CACHE_DIR", no_plan_cache.path())
        .args(["--output-format", "json", "cargo", "--path"])
        .arg(temp.path())
        .arg("--no-plan")
        .arg("--no-ui")
        .output()
        .expect("failed running teamy-clean with --no-plan");
    assert!(no_plan_out.status.success());
    let no_plan_report: CargoCleanReport =
        facet_json::from_str(&String::from_utf8(no_plan_out.stdout).unwrap()).unwrap();
    assert_eq!(no_plan_report.plan_file, None);
    assert_eq!(no_plan_report.apply_command_hint, None);
    assert!(!no_plan_cache.path().join("plans").exists());

    // 3. Combining `--no-plan` and `--plan-file` fails fast.
    let conflict = Command::new(env!("CARGO_BIN_EXE_teamy-clean"))
        .args([
            "cargo",
            "--path",
            &temp.path().display().to_string(),
            "--no-plan",
            "--plan-file",
            &temp.path().join("conflict.plan.json").display().to_string(),
            "--no-ui",
        ])
        .output()
        .expect("failed running conflicting flags");
    assert!(!conflict.status.success());
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end test covering tagless Cargo recovery, scratch preservation, non-Cargo exclusion, and teamy-mover apply"
)]
fn cargo_clean_recovers_tagless_sibling_target_with_cargo_markers_and_ignores_non_cargo_target() {
    let temp = TempDir::new().unwrap();

    // 1. Tagless Cargo target (e.g. `target/` existed before Cargo ran so `CACHEDIR.TAG` was
    //    skipped): has sibling `Cargo.toml`, `debug/{build,incremental}`, `flycheck0`, and `tmp`.
    let tagless_repo = temp.path().join("tagless-cargo");
    fs::create_dir_all(tagless_repo.join("src")).unwrap();
    fs::write(
        tagless_repo.join("Cargo.toml"),
        "[package]\nname = \"tagless-cargo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let tagless_target = tagless_repo.join("target");
    fs::create_dir_all(tagless_target.join("debug").join("build")).unwrap();
    fs::create_dir_all(tagless_target.join("debug").join("incremental")).unwrap();
    fs::write(
        tagless_target.join("debug").join("app.pdb"),
        vec![0xAB_u8; 2048],
    )
    .unwrap();
    fs::create_dir_all(tagless_target.join("flycheck0")).unwrap();
    fs::write(tagless_target.join("flycheck0").join("stderr"), b"ok").unwrap();
    fs::create_dir_all(tagless_target.join("tmp")).unwrap();

    // 2. Tagless Cargo target with an unrecognized scratch folder inside `target/` -> cleans
    //    `debug/` while preserving `relax-tool/notes.md` and `target/`.
    let tagless_scratch_repo = temp.path().join("tagless-scratch");
    fs::create_dir_all(&tagless_scratch_repo).unwrap();
    fs::write(
        tagless_scratch_repo.join("Cargo.toml"),
        "[package]\nname = \"tagless-scratch\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let scratch_target = tagless_scratch_repo.join("target");
    fs::create_dir_all(scratch_target.join("debug").join("deps")).unwrap();
    fs::write(
        scratch_target.join("debug").join("deps").join("a.rlib"),
        b"lib",
    )
    .unwrap();
    fs::create_dir_all(scratch_target.join("relax-tool")).unwrap();
    fs::write(
        scratch_target.join("relax-tool").join("notes.md"),
        b"keep scratch",
    )
    .unwrap();

    // 3. Crate with sibling `Cargo.toml` whose `target/` holds only non-Cargo outputs
    //    (`app_icons/`, `capture/`) -> must be ignored completely!
    let custom_target_repo = temp.path().join("custom-target-crate");
    fs::create_dir_all(&custom_target_repo).unwrap();
    fs::write(
        custom_target_repo.join("Cargo.toml"),
        "[package]\nname = \"custom-target-crate\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let custom_target = custom_target_repo.join("target");
    fs::create_dir_all(custom_target.join("app_icons")).unwrap();
    fs::write(custom_target.join("app_icons").join("icon.png"), b"png").unwrap();
    fs::create_dir_all(custom_target.join("capture")).unwrap();

    let plan_file = temp.path().join("tagless.plan.json");
    let out = Command::new(env!("CARGO_BIN_EXE_teamy-clean"))
        .args(["--output-format", "json", "cargo", "--path"])
        .arg(temp.path())
        .arg("--plan-file")
        .arg(&plan_file)
        .arg("--no-ui")
        .output()
        .expect("failed running teamy-clean");
    assert!(
        out.status.success(),
        "teamy-clean failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let report: CargoCleanReport =
        facet_json::from_str(&String::from_utf8(out.stdout).unwrap()).unwrap();
    assert_eq!(report.totals.cleanable_targets, 2);

    let clean = report
        .targets
        .iter()
        .find(|t| t.label == "tagless-cargo")
        .expect("tagless-cargo should be discovered");
    assert!(clean.will_remove_target_root);

    let scratch = report
        .targets
        .iter()
        .find(|t| t.label == "tagless-scratch")
        .expect("tagless-scratch should be discovered");
    assert!(!scratch.will_remove_target_root);
    assert_eq!(scratch.preserved_entries.len(), 1);
    assert_eq!(scratch.preserved_entries[0].relative_path, "relax-tool");

    assert!(
        !report
            .targets
            .iter()
            .any(|t| t.label == "custom-target-crate"),
        "non-Cargo target directory must not be cleaned"
    );

    if let Some(mover_bin) = teamy_mover_binary() {
        let apply = Command::new(mover_bin)
            .args(["--output-format", "json", "delete", "apply", "--plan-file"])
            .arg(&plan_file)
            .output()
            .expect("failed running teamy-mover delete apply");
        assert!(apply.status.success());

        assert!(!tagless_target.exists());
        assert!(!scratch_target.join("debug").exists());
        assert_eq!(
            fs::read(scratch_target.join("relax-tool").join("notes.md")).unwrap(),
            b"keep scratch"
        );
        assert!(custom_target.join("app_icons").join("icon.png").is_file());
    }
}
