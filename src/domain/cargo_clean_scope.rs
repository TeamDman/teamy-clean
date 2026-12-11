use arbitrary::Arbitrary;
use facet::Facet;

/// Which subset of recognized Cargo artifacts inside each `target/` directory to plan for cleanup.
#[derive(Facet, Arbitrary, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[facet(rename_all = "kebab-case")]
#[repr(u8)]
pub enum CargoCleanScope {
    /// All recognized Cargo-toolchain (and optional rust-analyzer ecosystem) artifacts.
    #[default]
    All,
    /// Only generated rustdoc directories (`doc/` and `<triple>/doc/`).
    Doc,
    /// Only the selected profile directory (`--profile <name>`, e.g. `debug` or `release`).
    Profile,
}
