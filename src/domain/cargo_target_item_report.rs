use super::cargo_artifact_kind::CargoArtifactKind;
use super::target_size_measurement::TargetSizeMeasurement;
use facet::Facet;

/// Summary of one recognized Cargo artifact scheduled inside a `target/` directory.
#[derive(Facet, Clone, Debug, PartialEq, Eq)]
#[facet(deny_unknown_fields)]
pub struct CargoTargetItemReport {
    pub relative_path: String,
    pub kind: CargoArtifactKind,
    pub is_dir: bool,
    pub measurement: TargetSizeMeasurement,
}
