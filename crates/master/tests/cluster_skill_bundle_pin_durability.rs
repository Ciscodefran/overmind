//! Integration test: claim-time Cluster Skill Bundle pin survives across
//! StateStore reopens, ordinary jobs have no pin row, and publishing a
//! newer bundle hash for a different job does not mutate a running job's
//! claim-time pin. Mirrors the Phase 2d cross-crate fake-seam discipline.

use overmind::cluster_skill_bundle::{BundleHash, OutputFamily, SkillContractVersion};
use overmind::cluster_skill_bundle_pin::{
    render_skill_bundle_artifact_bytes, BundlePinArtifactWriter, BundlePinRecord,
    FakeBundlePinArtifactWriter, SkillBundleArtifact,
};

fn sample_pin(job_id: &str, hash_seed: char, version: &str, ts: &str) -> BundlePinRecord {
    BundlePinRecord {
        job_id: job_id.into(),
        bundle_hash: BundleHash::from_sha256_hex(hash_seed.to_string().repeat(64)),
        manifest_bundle_name: "cluster-skills".into(),
        manifest_version: version.into(),
        manifest_contract_version: SkillContractVersion::V1,
        pinned_entrypoint: "to-issues".into(),
        required_output_families: vec![OutputFamily::IssueDependencyGraphV1],
        pinned_at: ts.into(),
    }
}

#[tokio::test]
async fn integration_pin_survives_store_reopen() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("state.db");
    let url = format!("sqlite://{}", db_path.display());
    {
        let store = overmind::state::StateStore::open(&url).await.expect("open");
        let pin = sample_pin("job-1", 'a', "0.1.0", "2026-05-26T07:00:00.000Z");
        store.persist_bundle_pin(&pin).await.expect("persist");
    }
    let store = overmind::state::StateStore::open(&url)
        .await
        .expect("reopen");
    let pin = store
        .load_bundle_pin("job-1")
        .await
        .expect("load")
        .expect("present");
    assert_eq!(pin.bundle_hash.hex(), "a".repeat(64));
    assert_eq!(pin.manifest_version, "0.1.0");
}

#[tokio::test]
async fn integration_ordinary_job_has_no_pin_row() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let url = format!("sqlite://{}", tmp.path().join("state.db").display());
    let store = overmind::state::StateStore::open(&url).await.expect("open");
    assert_eq!(
        store.load_bundle_pin("ordinary-job").await.expect("load"),
        None
    );
}

#[tokio::test]
async fn integration_future_publish_does_not_mutate_running_job() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let url = format!("sqlite://{}", tmp.path().join("state.db").display());
    let store = overmind::state::StateStore::open(&url).await.expect("open");
    let running = sample_pin("running", 'a', "0.1.0", "2026-05-26T07:00:00.000Z");
    store
        .persist_bundle_pin(&running)
        .await
        .expect("persist running");
    let published_later = sample_pin("future-job", 'b', "0.2.0", "2026-05-26T08:00:00.000Z");
    store
        .persist_bundle_pin(&published_later)
        .await
        .expect("persist future");
    let back = store
        .load_bundle_pin("running")
        .await
        .expect("load")
        .expect("running present");
    assert_eq!(
        back, running,
        "running job's claim-time pin must be unchanged"
    );
}

#[test]
fn integration_artifact_bytes_round_trip() {
    let pin = sample_pin("job-7", 'a', "0.1.0", "2026-05-26T07:00:00.000Z");
    let artifact = SkillBundleArtifact::from_pin(&pin);
    let bytes = render_skill_bundle_artifact_bytes(&artifact);
    let s = String::from_utf8(bytes.clone()).expect("utf8");
    assert!(s.contains("\"bundle_hash\":\"sha256:"));
    assert!(s.contains("\"entrypoint\":\"to-issues\""));
    assert!(s.contains("\"manifest_version\":\"0.1.0\""));
    assert!(s.contains("\"issue_dependency_graph.v1\""));
    let writer = FakeBundlePinArtifactWriter::new();
    writer
        .write(
            std::path::Path::new("/tmp/job-7/.overmind/skill-bundle.json"),
            &bytes,
        )
        .expect("write");
    assert_eq!(writer.snapshot().len(), 1);
}
