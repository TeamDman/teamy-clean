use arbitrary::Arbitrary;
use facet::Facet;

/// Diagnostic format for stderr tracing output.
#[derive(Arbitrary, Facet, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[facet(rename_all = "kebab-case")]
#[repr(u8)]
pub enum LogFormat {
    #[default]
    Text,
    Ndjson,
}
