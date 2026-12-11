use facet::Facet;

/// Category of a recognized Cargo-toolchain or Rust-ecosystem artifact inside a `target/` directory.
#[derive(Facet, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[facet(rename_all = "kebab-case")]
#[repr(u8)]
pub enum CargoArtifactKind {
    ProfileDir,
    CrossTargetDir,
    DocDir,
    PackageDir,
    TmpDir,
    TimingsDir,
    MetabuildDir,
    SharedStorageDir,
    RootMetadataFile,
    EcosystemRustAnalyzerDir,
}
