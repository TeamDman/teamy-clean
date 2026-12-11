use std::fs::File;
use std::io::Read;
use std::path::Path;

const MAX_MANIFEST_BYTES: u64 = 512 * 1024;

/// Lightweight metadata extracted from a sibling `Cargo.toml` without pulling in a Serde-based
/// TOML crate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CargoManifestInfo {
    /// Package name from `[package] name = "..."`, if present.
    pub package_name: Option<String>,
    /// Additional custom profile output directory names declared via `[profile.<name>]` and
    /// optional `dir-name = "..."`.
    pub custom_profile_dir_names: Vec<String>,
}

impl CargoManifestInfo {
    /// Read and extract lightweight package/profile metadata from `manifest_path` if readable.
    #[must_use]
    pub fn load_best_effort(manifest_path: &Path) -> Option<Self> {
        let mut file = File::open(manifest_path).ok()?;
        let mut text = String::new();
        file.by_ref()
            .take(MAX_MANIFEST_BYTES)
            .read_to_string(&mut text)
            .ok()?;
        Some(Self::parse(&text))
    }

    #[must_use]
    pub fn parse(toml_text: &str) -> Self {
        let mut info = Self::default();
        let mut current_section = Section::Other;
        let mut current_profile_default_dir: Option<String> = None;
        let mut current_profile_has_dir_override = false;

        let flush_profile =
            |default_dir: &mut Option<String>, has_override: &mut bool, out: &mut Vec<String>| {
                if let Some(name) = default_dir.take()
                    && !*has_override
                    && !out.iter().any(|existing| existing == &name)
                {
                    out.push(name);
                }
                *has_override = false;
            };

        for raw_line in toml_text.lines() {
            let line = strip_toml_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                flush_profile(
                    &mut current_profile_default_dir,
                    &mut current_profile_has_dir_override,
                    &mut info.custom_profile_dir_names,
                );
                let header = header.trim();
                if header == "package" {
                    current_section = Section::Package;
                } else if let Some(rest) = header.strip_prefix("profile.") {
                    // Ignore subtables like `[profile.dev.package."*"]`.
                    if rest.contains('.') {
                        current_section = Section::Other;
                    } else {
                        current_section = Section::Profile;
                        let profile_name = rest.trim().trim_matches(['"', '\'']);
                        let mapped = match profile_name {
                            "dev" | "test" => "debug",
                            "release" | "bench" => "release",
                            other => other,
                        };
                        if !mapped.is_empty() {
                            current_profile_default_dir = Some(mapped.to_string());
                        }
                    }
                } else {
                    current_section = Section::Other;
                }
                continue;
            }

            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            match current_section {
                Section::Package if key == "name" && info.package_name.is_none() => {
                    if let Some(parsed) = parse_quoted_toml_string(value) {
                        info.package_name = Some(parsed);
                    }
                }
                Section::Profile if key == "dir-name" => {
                    if let Some(parsed) = parse_quoted_toml_string(value)
                        && !parsed.is_empty()
                    {
                        current_profile_has_dir_override = true;
                        if !info
                            .custom_profile_dir_names
                            .iter()
                            .any(|existing| existing == &parsed)
                        {
                            info.custom_profile_dir_names.push(parsed);
                        }
                    }
                }
                _ => {}
            }
        }

        flush_profile(
            &mut current_profile_default_dir,
            &mut current_profile_has_dir_override,
            &mut info.custom_profile_dir_names,
        );

        info
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Package,
    Profile,
    Other,
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double && ch == '\\' {
            escaped = true;
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
        } else if !in_double && ch == '\'' {
            in_single = !in_single;
        } else if !in_single && !in_double && ch == '#' {
            return &line[..idx];
        }
    }
    line
}

fn parse_quoted_toml_string(value: &str) -> Option<String> {
    if let Some(inner) = value.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return Some(inner.to_string());
    }
    if let Some(inner) = value.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return Some(inner.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_package_name_and_custom_profile_dirs() {
        let manifest = r#"
[package]
name = "demo-app" # inline comment
version = "0.1.0"

[profile.release-lto]
inherits = "release"

[profile.dist]
inherits = "release"
dir-name = "dist-out"

[profile.dev.package."*"]
opt-level = 2
"#;
        let info = CargoManifestInfo::parse(manifest);
        assert_eq!(info.package_name.as_deref(), Some("demo-app"));
        assert!(
            info.custom_profile_dir_names
                .iter()
                .any(|d| d == "release-lto")
        );
        assert!(
            info.custom_profile_dir_names
                .iter()
                .any(|d| d == "dist-out")
        );
        assert!(!info.custom_profile_dir_names.iter().any(|d| d == "dist"));
    }
}
