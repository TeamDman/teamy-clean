use eyre::Result;
use eyre::bail;
use facet::Facet;
use std::fmt;

/// Validated uppercase ASCII Windows drive letter (e.g. `G`).
#[derive(Facet, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[facet(proxy = String)]
pub struct DriveLetter(char);

impl DriveLetter {
    /// Parse a drive specification such as `"g"`, `"G:"`, or `"G:\\"`.
    ///
    /// # Errors
    /// Returns an error if the input is not a single ASCII drive letter.
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw
            .trim()
            .trim_end_matches(['\\', '/'])
            .trim_end_matches(':');
        let mut chars = trimmed.chars();
        let Some(ch) = chars.next() else {
            bail!("drive letter cannot be empty");
        };
        if chars.next().is_some() || !ch.is_ascii_alphabetic() {
            bail!("invalid drive letter '{raw}' (expected a single ASCII letter such as 'G')");
        }
        Ok(Self(ch.to_ascii_uppercase()))
    }

    #[must_use]
    pub const fn as_char(self) -> char {
        self.0
    }

    /// Return the root directory path string (e.g. `"G:\\"`).
    #[must_use]
    pub fn root_path_string(self) -> String {
        format!("{}:\\", self.0)
    }
}

impl fmt::Display for DriveLetter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl TryFrom<String> for DriveLetter {
    type Error = String;

    fn try_from(value: String) -> std::result::Result<Self, Self::Error> {
        Self::parse(&value).map_err(|err| err.to_string())
    }
}

impl From<&DriveLetter> for String {
    fn from(value: &DriveLetter) -> Self {
        value.0.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_windows_drive_spellings() {
        assert_eq!(DriveLetter::parse("g").unwrap().as_char(), 'G');
        assert_eq!(DriveLetter::parse("G:").unwrap().as_char(), 'G');
        assert_eq!(DriveLetter::parse(r"g:\").unwrap().as_char(), 'G');
        assert_eq!(DriveLetter::parse("G/").unwrap().as_char(), 'G');
        let _ = DriveLetter::parse("").unwrap_err();
        let _ = DriveLetter::parse("GH").unwrap_err();
        let _ = DriveLetter::parse("1").unwrap_err();
    }
}
