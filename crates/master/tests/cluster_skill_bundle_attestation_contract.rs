//! Integration test: bundle attestation projections are stable + deterministic
//! across the crate boundary. Mirrors Phase 2d fake-seam discipline.

use overmind::cluster_skill_bundle::{BundleHash, OutputFamily, SkillContractVersion};
use overmind::cluster_skill_bundle_attestation::{
    attestation_for_pin, render_pr_body_section_markdown,
    render_stage_output_evidence_line, render_workpad_json, render_workpad_short_text,
};
use overmind::cluster_skill_bundle_pin::BundlePinRecord;

fn pin(hash_seed: char) -> BundlePinRecord {
    BundlePinRecord {
        job_id: "job-7".into(),
        bundle_hash: BundleHash::from_sha256_hex(hash_seed.to_string().repeat(64)),
        manifest_bundle_name: "cluster-skills".into(),
        manifest_version: "0.1.0".into(),
        manifest_contract_version: SkillContractVersion::V1,
        pinned_entrypoint: "to-issues".into(),
        required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
        pinned_at: "2026-05-26T07:00:00.000Z".into(),
    }
}

#[test]
fn integration_attestation_for_pin_none_is_none() {
    assert!(attestation_for_pin(None).is_none());
}

#[test]
fn integration_all_renderers_are_deterministic_across_two_calls() {
    let p = pin('a');
    let a1 = render_stage_output_evidence_line(&p);
    let a2 = render_stage_output_evidence_line(&p);
    assert_eq!(a1, a2);
    let b1 = render_workpad_short_text(&p);
    let b2 = render_workpad_short_text(&p);
    assert_eq!(b1, b2);
    let c1 = render_workpad_json(&p);
    let c2 = render_workpad_json(&p);
    assert_eq!(c1, c2);
    let d1 = render_pr_body_section_markdown(&p);
    let d2 = render_pr_body_section_markdown(&p);
    assert_eq!(d1, d2);
}

#[test]
fn integration_evidence_line_contains_full_64_hex_hash() {
    let p = pin('b');
    let line = render_stage_output_evidence_line(&p);
    let expected = format!("sha256:{}", "b".repeat(64));
    assert!(line.contains(&expected));
}

#[test]
fn integration_workpad_short_text_uses_7_hex_prefix() {
    let p = pin('c');
    let s = render_workpad_short_text(&p);
    assert!(s.contains("sha256:ccccccc…"));
    // Must NOT contain the full hash in the short form.
    assert!(!s.contains(&"c".repeat(64)));
}

#[test]
fn integration_pr_body_section_contains_full_hash_entrypoint_and_family() {
    let p = pin('d');
    let md = render_pr_body_section_markdown(&p);
    assert!(md.contains(&format!("sha256:{}", "d".repeat(64))));
    assert!(md.contains("to-issues"));
    assert!(md.contains("issue_dependency_graph.v1"));
}
