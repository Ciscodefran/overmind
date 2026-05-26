//! Phase 2e Slice 1 (#120) invalid_skill_bundle dispatch block.
//!
//! PRD parent: #113 (Phase 2e PRD: Cluster Skill Bundle + Attestation).
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
//! Phase 2e Slice 1 — invalid_skill_bundle Dispatch Block addendum.
//!
//! Pure preflight: combines the #117 `GraphProducingClassification` with
//! a caller-supplied bundle-validation outcome (either a #116
//! `ValidatedBundle` or a #116 `BundleValidationFailure`) into a single
//! dispatch-time decision. Ordinary jobs and well-validated
//! graph-producing jobs are `Allow`ed; everything else surfaces the
//! single Reason Code `invalid_skill_bundle` plus an operator-facing
//! detail string. NO dispatch wiring (lands in #122).

use crate::cluster_skill_bundle::{BundleValidationFailure, ValidatedBundle};
use crate::graph_producing_preflight::GraphProducingClassification;

/// The single Reason Code wire string Phase 2e Slice 1 adds for
/// Cluster Skill Bundle preflight failures. All sub-reasons (missing
/// field, hash mismatch, symlink, path escape, unsupported output
/// family, incompatible runner) are surfaced via the operator-facing
/// detail string, NOT as separate Reason Codes.
pub const INVALID_SKILL_BUNDLE_REASON: &str = "invalid_skill_bundle";

/// Closed outcome of the master-owned preflight. The master applies the
/// decision BEFORE the agent executes; agent self-reporting cannot
/// produce a `BlockedInvalidSkillBundle` outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillBundlePreflightOutcome {
    Allow,
    BlockedInvalidSkillBundle { operator_detail: String },
}

/// Caller-supplied bundle-validation result. `Validated` carries a
/// successful #116 `ValidatedBundle`; `Failed` carries a typed #116
/// failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillBundleValidation {
    Validated(ValidatedBundle),
    Failed(BundleValidationFailure),
}

/// Master-owned preflight decision.
///
/// - `Ordinary` classification → `Allow` (ordinary jobs unaffected; the
///   passed `bundle_validation` is ignored on this path).
/// - `GraphProducing` classification + `Some(Validated)` whose manifest
///   declares every classification family → `Allow`.
/// - Any other graph-producing combination → `BlockedInvalidSkillBundle`
///   with a non-empty operator-facing detail.
pub fn evaluate_skill_bundle_preflight(
    classification: &GraphProducingClassification,
    bundle_validation: Option<&SkillBundleValidation>,
) -> SkillBundlePreflightOutcome {
    let families = match classification {
        GraphProducingClassification::Ordinary => return SkillBundlePreflightOutcome::Allow,
        GraphProducingClassification::GraphProducing { families } => families,
    };
    let validation = match bundle_validation {
        Some(v) => v,
        None => {
            return SkillBundlePreflightOutcome::BlockedInvalidSkillBundle {
                operator_detail:
                    "no Cluster Skill Bundle selected for graph-producing work".into(),
            };
        }
    };
    match validation {
        SkillBundleValidation::Failed(failure) => {
            SkillBundlePreflightOutcome::BlockedInvalidSkillBundle {
                operator_detail: failure.display(),
            }
        }
        SkillBundleValidation::Validated(validated) => {
            for required in families {
                if !validated.manifest.required_output_families.contains(required) {
                    return SkillBundlePreflightOutcome::BlockedInvalidSkillBundle {
                        operator_detail: format!(
                            "Cluster Skill Bundle does not declare required output family `{}`",
                            required.as_wire_str()
                        ),
                    };
                }
            }
            SkillBundlePreflightOutcome::Allow
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster_skill_bundle::{
        BundleHash, ClusterSkillBundleManifest, CompatibleRunner, ManifestEntrypoint, OutputFamily,
        SkillContractVersion,
    };

    fn sample_validated() -> ValidatedBundle {
        ValidatedBundle {
            manifest: ClusterSkillBundleManifest {
                bundle_name: "cluster-skills".into(),
                version: "0.1.0".into(),
                contract_version: SkillContractVersion::V1,
                entrypoints: vec![ManifestEntrypoint {
                    name: "to-issues".into(),
                    path: "skills/to-issues/SKILL.md".into(),
                }],
                required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
                compatible_runners: vec![CompatibleRunner::LaneUbuntu2404],
            },
            hash: BundleHash::from_sha256_hex("a".repeat(64)),
        }
    }

    #[test]
    fn reason_code_wire_string_is_frozen() {
        assert_eq!(INVALID_SKILL_BUNDLE_REASON, "invalid_skill_bundle");
    }

    #[test]
    fn closed_types_round_trip_via_clone_eq() {
        let allow = SkillBundlePreflightOutcome::Allow;
        let blocked = SkillBundlePreflightOutcome::BlockedInvalidSkillBundle {
            operator_detail: "bundle missing manifest field foo".into(),
        };
        assert_eq!(allow.clone(), allow);
        assert_eq!(blocked.clone(), blocked);
        assert_ne!(allow, blocked);

        let validated = SkillBundleValidation::Validated(sample_validated());
        let failed = SkillBundleValidation::Failed(BundleValidationFailure::MissingField(
            "bundle_name".into(),
        ));
        assert_eq!(validated.clone(), validated);
        assert_eq!(failed.clone(), failed);
    }

    #[test]
    fn evaluate_returns_allow_for_ordinary_classification() {
        let out = evaluate_skill_bundle_preflight(&GraphProducingClassification::Ordinary, None);
        assert_eq!(out, SkillBundlePreflightOutcome::Allow);
    }

    #[test]
    fn evaluate_returns_allow_when_ordinary_with_unused_validation() {
        // Even if a validation is passed in by accident, an ordinary job
        // is still Allow — the contract is "ordinary jobs unaffected".
        let out = evaluate_skill_bundle_preflight(
            &GraphProducingClassification::Ordinary,
            Some(&SkillBundleValidation::Validated(sample_validated())),
        );
        assert_eq!(out, SkillBundlePreflightOutcome::Allow);
    }

    #[test]
    fn evaluate_returns_allow_for_graph_producing_with_matching_validated_bundle() {
        let out = evaluate_skill_bundle_preflight(
            &GraphProducingClassification::GraphProducing {
                families: vec![OutputFamily::IssueDependencyGraphV1],
            },
            Some(&SkillBundleValidation::Validated(sample_validated())),
        );
        assert_eq!(out, SkillBundlePreflightOutcome::Allow);
    }

    fn graph_producing_v1() -> GraphProducingClassification {
        GraphProducingClassification::GraphProducing {
            families: vec![OutputFamily::IssueDependencyGraphV1],
        }
    }

    #[test]
    fn evaluate_blocks_when_graph_producing_with_no_validation() {
        let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), None);
        match out {
            SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
                assert!(operator_detail.contains("no Cluster Skill Bundle"));
            }
            other => panic!("expected blocked, got {other:?}"),
        }
    }

    #[test]
    fn evaluate_blocks_on_missing_field_failure() {
        let validation = SkillBundleValidation::Failed(BundleValidationFailure::MissingField(
            "bundle_name".into(),
        ));
        let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
        match out {
            SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
                assert!(operator_detail.contains("bundle_name"));
                assert!(operator_detail.contains("missing"));
            }
            other => panic!("expected blocked, got {other:?}"),
        }
    }

    #[test]
    fn evaluate_blocks_on_hash_mismatch_failure() {
        let validation = SkillBundleValidation::Failed(BundleValidationFailure::HashMismatch {
            expected: BundleHash::from_sha256_hex("0".repeat(64)),
            actual: BundleHash::from_sha256_hex("a".repeat(64)),
        });
        let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
        match out {
            SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
                assert!(operator_detail.contains("hash mismatch"));
            }
            other => panic!("expected blocked, got {other:?}"),
        }
    }

    #[test]
    fn evaluate_blocks_on_symlink_failure() {
        let validation = SkillBundleValidation::Failed(BundleValidationFailure::ContainsSymlink(
            "skills/evil.md".into(),
        ));
        let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
        assert!(matches!(
            out,
            SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { .. }
        ));
    }

    #[test]
    fn evaluate_blocks_on_path_escape_failure() {
        let validation = SkillBundleValidation::Failed(BundleValidationFailure::PathEscape(
            "../escape.md".into(),
        ));
        let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
        assert!(matches!(
            out,
            SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { .. }
        ));
    }

    #[test]
    fn evaluate_blocks_on_unsupported_output_family_failure() {
        let validation = SkillBundleValidation::Failed(
            BundleValidationFailure::UnsupportedOutputFamily("issue_dependency_graph.v1".into()),
        );
        let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
        assert!(matches!(
            out,
            SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { .. }
        ));
    }

    #[test]
    fn evaluate_blocks_on_incompatible_runner_failure() {
        let validation = SkillBundleValidation::Failed(BundleValidationFailure::IncompatibleRunner(
            "lane_ubuntu_24_04".into(),
        ));
        let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
        assert!(matches!(
            out,
            SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { .. }
        ));
    }

    #[test]
    fn evaluate_blocks_when_validated_bundle_does_not_declare_required_family() {
        // Construct a `Validated` bundle whose manifest does NOT include
        // `IssueDependencyGraphV1`. (Hard to do today since the only
        // OutputFamily variant IS that one; simulate by clearing the manifest
        // families list and verify the mismatch check fires.)
        let mut v = sample_validated();
        v.manifest.required_output_families.clear();
        let validation = SkillBundleValidation::Validated(v);
        let out = evaluate_skill_bundle_preflight(&graph_producing_v1(), Some(&validation));
        match out {
            SkillBundlePreflightOutcome::BlockedInvalidSkillBundle { operator_detail } => {
                assert!(operator_detail.contains("issue_dependency_graph.v1"));
                assert!(operator_detail.contains("required output family"));
            }
            other => panic!("expected blocked, got {other:?}"),
        }
    }
}
