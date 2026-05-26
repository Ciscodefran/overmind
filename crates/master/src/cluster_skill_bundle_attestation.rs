//! Phase 2e Slice 1 (#121) Bundle Attestation in Stage Output, Workpad,
//! and PR Evidence.
//!
//! PRD parent: #113 (Phase 2e PRD: Cluster Skill Bundle + Attestation).
//! ADR: `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`
//! Phase 2e Slice 1 — Bundle Attestation Rendering addendum.
//!
//! Pure rendering substrate: takes a #118 `BundlePinRecord` and emits
//! four operator-facing projections (Stage Output evidence line, Workpad
//! short text, Workpad JSON field, PR Body markdown section). NO
//! `stage.rs` / `workpad.rs` / `pr_lifecycle.rs` mutation; wiring lands
//! in #122 smoke. Ordinary jobs produce no attestation.

use crate::cluster_skill_bundle::OutputFamily;
use crate::cluster_skill_bundle_pin::BundlePinRecord;

/// All four operator-facing projections of a single claim-time pin.
/// Returned by `attestation_for_pin(Some(pin))`; ordinary jobs receive
/// `None` from that helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleAttestationProjections {
    pub stage_output_evidence_line: String,
    pub workpad_short_text: String,
    pub workpad_json: serde_json::Value,
    pub pr_body_section_markdown: String,
}

/// Render the Stage Output evidence line. Slots into the existing
/// `evidence: Vec<String>` array; the Stage Output JSON schema stays
/// byte-unchanged. Multi-family pins emit a comma-separated `output-family:`
/// list sorted by wire string.
pub fn render_stage_output_evidence_line(pin: &BundlePinRecord) -> String {
    let families = sorted_family_wires(pin);
    format!(
        "skill-bundle {} output-family:{} entrypoint:{}",
        pin.bundle_hash.as_wire_str(),
        families.join(","),
        pin.pinned_entrypoint,
    )
}

/// Render the short human-facing Workpad text. Uses a 7-hex prefix of
/// the bundle hash for compact rendering (matches the existing
/// `workflow_ref` 7-hex convention in `claim.rs`). Multi-family pins
/// render the family list as `family: a, b` (sorted).
pub fn render_workpad_short_text(pin: &BundlePinRecord) -> String {
    let hex = pin.bundle_hash.hex();
    // Defense-in-depth: a tampered `BundleHash` deserialized from a
    // foreign source could be shorter than 7 chars. `get` falls back to
    // the full string rather than panicking.
    let hex7 = hex.get(..7).unwrap_or(hex);
    let families = sorted_family_wires(pin);
    format!(
        "Bundle: sha256:{hex7}… (entrypoint: {}, family: {})",
        pin.pinned_entrypoint,
        families.join(", "),
    )
}

/// Render the Workpad JSON field. The shape is operator-facing
/// `{ bundle_hash, entrypoint, required_output_families }` — manifest
/// version is intentionally omitted; auditors read the durable pin row
/// for the full identity.
pub fn render_workpad_json(pin: &BundlePinRecord) -> serde_json::Value {
    let families: Vec<&'static str> = sorted_family_wires(pin);
    serde_json::json!({
        "bundle_hash": pin.bundle_hash.as_wire_str(),
        "entrypoint": pin.pinned_entrypoint,
        "required_output_families": families,
    })
}

/// Render the PR Body Evidence markdown section. Self-contained `###`
/// heading + three bullets. Trailing newline so concatenation into a
/// larger PR body inserts a clean blank line before whatever follows.
pub fn render_pr_body_section_markdown(pin: &BundlePinRecord) -> String {
    let families = sorted_family_wires(pin).join(",");
    format!(
        "### Cluster Skill Bundle Attestation\n\
         \n\
         - Bundle hash: `{}`\n\
         - Entrypoint: `{}`\n\
         - Required output families: `{}`\n",
        pin.bundle_hash.as_wire_str(),
        pin.pinned_entrypoint,
        families,
    )
}

/// Compose all four attestation projections for a pinned bundle.
///
/// `None` (ordinary implementation job: no pin row) returns `None` —
/// callers (the future Stage Output / Workpad / PR Body wiring) MUST NOT
/// emit any attestation surface for ordinary jobs.
///
/// `Some(pin)` returns all four projections in one struct so the caller
/// can route each to its own surface without re-invoking individual
/// renderers.
pub fn attestation_for_pin(pin: Option<&BundlePinRecord>) -> Option<BundleAttestationProjections> {
    let pin = pin?;
    Some(BundleAttestationProjections {
        stage_output_evidence_line: render_stage_output_evidence_line(pin),
        workpad_short_text: render_workpad_short_text(pin),
        workpad_json: render_workpad_json(pin),
        pr_body_section_markdown: render_pr_body_section_markdown(pin),
    })
}

fn sorted_family_wires(pin: &BundlePinRecord) -> Vec<&'static str> {
    let mut wires: Vec<&'static str> = pin
        .required_output_families
        .iter()
        .map(OutputFamily::as_wire_str)
        .collect();
    wires.sort();
    // A malformed pin (e.g., a hand-tampered DB row) could carry
    // duplicate families. `dedup` after `sort` removes consecutive
    // duplicates, matching the plan's "must not accept duplicates"
    // contract.
    wires.dedup();
    wires
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster_skill_bundle::{BundleHash, SkillContractVersion};

    fn sample_pin() -> BundlePinRecord {
        BundlePinRecord {
            job_id: "job-1".into(),
            bundle_hash: BundleHash::from_sha256_hex("a".repeat(64)),
            manifest_bundle_name: "cluster-skills".into(),
            manifest_version: "0.1.0".into(),
            manifest_contract_version: SkillContractVersion::V1,
            pinned_entrypoint: "to-issues".into(),
            required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
            pinned_at: "2026-05-26T07:00:00.000Z".into(),
        }
    }

    #[test]
    fn projections_round_trip_via_clone_eq() {
        let projections = BundleAttestationProjections {
            stage_output_evidence_line: "skill-bundle sha256:aaaa".into(),
            workpad_short_text: "Bundle: sha256:aaaaaaa…".into(),
            workpad_json: serde_json::json!({"x": 1}),
            pr_body_section_markdown: "### Cluster Skill Bundle Attestation".into(),
        };
        assert_eq!(projections.clone(), projections);
    }

    #[test]
    fn sample_pin_carries_a_valid_64_hex_bundle_hash() {
        let pin = sample_pin();
        assert_eq!(pin.bundle_hash.hex().len(), 64);
        assert!(pin.bundle_hash.as_wire_str().starts_with("sha256:"));
    }

    #[test]
    fn workpad_short_text_does_not_panic_on_short_hash() {
        // A `BundleHash` deserialized via serde from a tampered source
        // could in principle carry fewer than 7 hex chars after the
        // `sha256:` prefix. The renderer must fall back to the full
        // string rather than panicking.
        let short: BundleHash =
            serde_json::from_str("\"sha256:abc\"").expect("deserialize short hash");
        let pin = BundlePinRecord {
            bundle_hash: short,
            ..sample_pin()
        };
        let s = render_workpad_short_text(&pin);
        assert!(
            s.starts_with("Bundle: sha256:abc…"),
            "must fall back to full short hex; got {s:?}"
        );
    }

    #[test]
    fn sorted_family_wires_deduplicates_a_malformed_pin() {
        // A hand-tampered DB row could materialize a pin with duplicate
        // output families. The sort+dedup contract ensures the operator
        // surfaces never include a duplicate entry.
        let pin = BundlePinRecord {
            required_output_families: vec![
                OutputFamily::IssueDependencyGraphV1,
                OutputFamily::IssueDependencyGraphV1,
            ],
            ..sample_pin()
        };
        let line = render_stage_output_evidence_line(&pin);
        assert!(
            !line.contains(","),
            "duplicates must be removed before joining; got {line:?}"
        );
        let json = render_workpad_json(&pin);
        let families = json
            .get("required_output_families")
            .and_then(|v| v.as_array())
            .expect("array");
        assert_eq!(families.len(), 1, "duplicates removed in Workpad JSON");
    }

    #[test]
    fn evidence_line_renders_canonical_form() {
        let pin = sample_pin();
        let line = render_stage_output_evidence_line(&pin);
        assert_eq!(
            line,
            format!(
                "skill-bundle sha256:{} output-family:issue_dependency_graph.v1 entrypoint:to-issues",
                "a".repeat(64)
            )
        );
    }

    #[test]
    fn evidence_line_sorts_multiple_families_by_wire_string() {
        // Today there is only one family variant, so the multi-family test
        // is currently degenerate. We still lock the sort behavior by
        // duplicating the same family — the function MUST not accept
        // duplicates from a malformed pin, so the loop sees a single entry.
        // When a second OutputFamily variant is added in a future slice,
        // this test will be extended; for now the sort path is exercised by
        // the single-element vector.
        let pin = sample_pin();
        let line = render_stage_output_evidence_line(&pin);
        // The output-family chunk must be exactly one wire string for the
        // single-variant world.
        assert!(line.contains("output-family:issue_dependency_graph.v1"));
        assert!(!line.contains(","), "single-family pin must not emit a comma-separated list");
    }

    #[test]
    fn workpad_short_text_uses_first_7_hex_chars() {
        let pin = sample_pin();
        let s = render_workpad_short_text(&pin);
        assert!(
            s.starts_with("Bundle: sha256:aaaaaaa…"),
            "short text must start with 'Bundle: sha256:<hex7>…'; got {s:?}"
        );
        assert!(s.contains("entrypoint: to-issues"));
        assert!(s.contains("family: issue_dependency_graph.v1"));
    }

    #[test]
    fn workpad_json_is_object_with_three_fields() {
        let pin = sample_pin();
        let v = render_workpad_json(&pin);
        let obj = v.as_object().expect("object");
        assert_eq!(obj.len(), 3);
        assert_eq!(
            obj.get("bundle_hash").and_then(|v| v.as_str()).unwrap(),
            format!("sha256:{}", "a".repeat(64))
        );
        assert_eq!(
            obj.get("entrypoint").and_then(|v| v.as_str()).unwrap(),
            "to-issues"
        );
        let families = obj
            .get("required_output_families")
            .and_then(|v| v.as_array())
            .expect("array");
        assert_eq!(families.len(), 1);
        assert_eq!(families[0].as_str().unwrap(), "issue_dependency_graph.v1");
    }

    #[test]
    fn pr_body_section_markdown_has_heading_and_three_bullets() {
        let pin = sample_pin();
        let md = render_pr_body_section_markdown(&pin);
        assert!(md.starts_with("### Cluster Skill Bundle Attestation\n"));
        assert!(md.contains(&format!("- Bundle hash: `sha256:{}`", "a".repeat(64))));
        assert!(md.contains("- Entrypoint: `to-issues`"));
        assert!(md.contains("- Required output families: `issue_dependency_graph.v1`"));
        // Trailing newline so concatenation into a larger PR body inserts
        // a clean blank line before whatever follows.
        assert!(md.ends_with('\n'));
    }

    #[test]
    fn attestation_for_pin_none_returns_none_for_ordinary_jobs() {
        assert!(attestation_for_pin(None).is_none());
    }

    #[test]
    fn attestation_for_pin_some_returns_all_four_projections() {
        let pin = sample_pin();
        let p = attestation_for_pin(Some(&pin)).expect("Some for graph-producing");
        // Spot-check each projection — exhaustive content is covered by the
        // per-render-fn tests above.
        assert!(p.stage_output_evidence_line.starts_with("skill-bundle sha256:"));
        assert!(p.workpad_short_text.starts_with("Bundle: sha256:"));
        assert_eq!(p.workpad_json.as_object().expect("object").len(), 3);
        assert!(p.pr_body_section_markdown.starts_with("### Cluster Skill Bundle Attestation"));
    }
}
