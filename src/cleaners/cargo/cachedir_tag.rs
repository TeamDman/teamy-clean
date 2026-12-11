use crate::discovery::is_reparse_point;
use std::fs;
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Exact 43-byte Cache Directory Tagging Specification signature checked by Cargo
/// (`rust-lang/cargo` `63f1979e`, `src/ops/cargo_clean.rs:158`).
pub const CACHEDIR_TAG_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// Identifying comment written by Cargo (`crates/cargo-util/src/paths.rs:782`).
pub const CARGO_CACHEDIR_TAG_COMMENT: &str =
    "# This file is a cache directory tag created by cargo.";

const MAX_TAG_READ_BYTES: usize = 4096;

/// Outcome of validating a discovered `CACHEDIR.TAG` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CargoCachedirTagValidation {
    /// Regular non-symlink file carrying both the standard signature and Cargo's identifying comment.
    ValidCargoTag,
    /// Valid `CACHEDIR.TAG` created by another tool (for example `uv`, `pytest`, `mypy`, `sccache`).
    NonCargoTag { first_comment: Option<String> },
    /// Symlink, reparse point, missing, unreadable, or malformed tag file.
    InvalidOrUnreadable(String),
}

/// Validate that `tag_path` is a genuine Cargo `CACHEDIR.TAG` file.
#[must_use]
pub fn validate_cargo_cachedir_tag(tag_path: &Path) -> CargoCachedirTagValidation {
    let meta = match fs::symlink_metadata(tag_path) {
        Ok(meta) => meta,
        Err(err) => {
            return CargoCachedirTagValidation::InvalidOrUnreadable(format!(
                "cannot inspect CACHEDIR.TAG: {err}"
            ));
        }
    };
    if meta.file_type().is_symlink() || is_reparse_point(&meta) {
        return CargoCachedirTagValidation::InvalidOrUnreadable(
            "CACHEDIR.TAG is a symlink or NTFS reparse point".to_string(),
        );
    }
    if !meta.is_file() {
        return CargoCachedirTagValidation::InvalidOrUnreadable(
            "CACHEDIR.TAG is not a regular file".to_string(),
        );
    }

    let mut file = match File::open(tag_path) {
        Ok(file) => file,
        Err(err) => {
            return CargoCachedirTagValidation::InvalidOrUnreadable(format!(
                "cannot open CACHEDIR.TAG: {err}"
            ));
        }
    };

    let mut bytes = Vec::with_capacity(256);
    if let Err(err) = file
        .by_ref()
        .take(MAX_TAG_READ_BYTES as u64)
        .read_to_end(&mut bytes)
    {
        return CargoCachedirTagValidation::InvalidOrUnreadable(format!(
            "cannot read CACHEDIR.TAG: {err}"
        ));
    }

    if !bytes.starts_with(CACHEDIR_TAG_SIGNATURE) {
        return CargoCachedirTagValidation::InvalidOrUnreadable(
            "missing or invalid CACHEDIR.TAG signature".to_string(),
        );
    }

    let text = String::from_utf8_lossy(&bytes);
    let mut first_comment = None;
    for line in text.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed == CARGO_CACHEDIR_TAG_COMMENT {
            return CargoCachedirTagValidation::ValidCargoTag;
        }
        if first_comment.is_none() && trimmed.starts_with('#') {
            first_comment = Some(trimmed.to_string());
        }
    }

    CargoCachedirTagValidation::NonCargoTag { first_comment }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn distinguishes_cargo_tag_from_other_tools_and_malformed_files() {
        let temp = TempDir::new().unwrap();

        let cargo_tag = temp.path().join("cargo.tag");
        fs::write(
            &cargo_tag,
            "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n# For information about cache directory tags see https://bford.info/cachedir/\n",
        )
        .unwrap();
        assert_eq!(
            validate_cargo_cachedir_tag(&cargo_tag),
            CargoCachedirTagValidation::ValidCargoTag
        );

        let pytest_tag = temp.path().join("pytest.tag");
        fs::write(
            &pytest_tag,
            "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by pytest.\n",
        )
        .unwrap();
        assert!(matches!(
            validate_cargo_cachedir_tag(&pytest_tag),
            CargoCachedirTagValidation::NonCargoTag { .. }
        ));

        let bad_tag = temp.path().join("bad.tag");
        fs::write(&bad_tag, "not a cachedir tag").unwrap();
        assert!(matches!(
            validate_cargo_cachedir_tag(&bad_tag),
            CargoCachedirTagValidation::InvalidOrUnreadable(_)
        ));
    }
}
