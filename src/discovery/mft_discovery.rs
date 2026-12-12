use crate::domain::DriveLetter;
use eyre::Context;
use eyre::Result;
use eyre::bail;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use teamy_cancellation::CancellationScope;
use tokio::io::AsyncBufReadExt;
use tokio::io::BufReader;
use tokio::process::Command;
use tracing::debug;

/// Discover `CACHEDIR.TAG` file paths across one or more Windows drives by streaming stdout from
/// the installed `teamy-mft` CLI subprocess (using argument arrays, never a shell).
///
/// # Errors
/// Returns an error if `teamy-mft` cannot be spawned, exits non-zero, returns unreadable output,
/// or cancellation is requested.
pub async fn discover_cachedir_tags_via_mft(
    drives: &[DriveLetter],
    use_daemon: bool,
    mft_profile: Option<&str>,
    mft_binary_override: Option<&Path>,
    cancellation: &CancellationScope,
    on_candidate: impl FnMut(PathBuf),
) -> Result<Vec<PathBuf>> {
    discover_exact_filename_via_mft(
        "<cachedir.tag>",
        drives,
        use_daemon,
        mft_profile,
        mft_binary_override,
        cancellation,
        on_candidate,
    )
    .await
}

/// Discover `Cargo.toml` manifest paths across one or more Windows drives via `teamy-mft` so
/// sibling `target/` directories missing `CACHEDIR.TAG` (or created after the static MFT index
/// snapshot) are still discovered reliably.
///
/// # Errors
/// Returns an error if `teamy-mft` cannot be spawned, exits non-zero, returns unreadable output,
/// or cancellation is requested.
pub async fn discover_cargo_manifests_via_mft(
    drives: &[DriveLetter],
    use_daemon: bool,
    mft_profile: Option<&str>,
    mft_binary_override: Option<&Path>,
    cancellation: &CancellationScope,
    on_candidate: impl FnMut(PathBuf),
) -> Result<Vec<PathBuf>> {
    discover_exact_filename_via_mft(
        "<cargo.toml>",
        drives,
        use_daemon,
        mft_profile,
        mft_binary_override,
        cancellation,
        on_candidate,
    )
    .await
}

#[expect(
    clippy::too_many_lines,
    reason = "procedural cancellation-aware streaming reader for teamy-mft subprocess stdout and stderr"
)]
async fn discover_exact_filename_via_mft(
    query: &str,
    drives: &[DriveLetter],
    use_daemon: bool,
    mft_profile: Option<&str>,
    mft_binary_override: Option<&Path>,
    cancellation: &CancellationScope,
    mut on_candidate: impl FnMut(PathBuf),
) -> Result<Vec<PathBuf>> {
    if drives.is_empty() {
        return Ok(Vec::new());
    }

    let binary = mft_binary_override.map_or_else(|| PathBuf::from("teamy-mft"), Path::to_path_buf);
    let drive_pattern: String = drives.iter().map(|d| d.as_char()).collect();

    let mut command = Command::new(&binary);
    command
        .arg("query")
        .arg(query)
        .arg("--drive")
        .arg(&drive_pattern)
        .arg("--density")
        .arg("lines")
        .arg("--show-filtered")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if use_daemon {
        command.arg("--daemon");
    }
    if let Some(profile) = mft_profile {
        command.arg("--profile").arg(profile);
    }

    debug!(
        binary = %binary.display(),
        query,
        drives = %drive_pattern,
        use_daemon,
        ?mft_profile,
        "Spawning teamy-mft query for Cargo cleanup candidates"
    );

    let mut child = command.spawn().with_context(|| {
        format!(
            "failed to spawn `{}` (ensure `teamy-mft` is installed on PATH or pass `--path <dir>`)",
            binary.display()
        )
    })?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| eyre::eyre!("failed to capture stdout from teamy-mft"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| eyre::eyre!("failed to capture stderr from teamy-mft"))?;

    let stderr_task = tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut collected = String::new();
        let mut line = String::new();
        while let Ok(read) = reader.read_line(&mut line).await {
            if read == 0 {
                break;
            }
            if collected.len() < 16_384 {
                collected.push_str(&line);
            }
            line.clear();
        }
        collected
    });

    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let mut discovered = Vec::new();

    loop {
        line.clear();
        let read_result = tokio::select! {
            () = cancellation.cancelled() => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                let _ = stderr_task.await;
                cancellation.bail_if_cancelled()?;
                unreachable!("cancelled future resolved without cancelling scope");
            }
            res = reader.read_line(&mut line) => res,
        };
        let bytes = read_result.wrap_err("failed reading teamy-mft query stdout")?;
        if bytes == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = PathBuf::from(trimmed);
        on_candidate(path.clone());
        discovered.push(path);
    }

    let status = child
        .wait()
        .await
        .wrap_err("failed waiting for teamy-mft query process")?;
    let stderr_text = stderr_task.await.unwrap_or_default();

    if !status.success() {
        let stderr_summary = stderr_text.trim();
        if stderr_summary.is_empty() {
            bail!("teamy-mft query exited with status {status}");
        }
        bail!("teamy-mft query exited with status {status}: {stderr_summary}");
    }

    Ok(discovered)
}
