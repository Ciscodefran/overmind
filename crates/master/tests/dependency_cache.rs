use overmind::state::{DependencyEdgeRow, DependencyResolutionRow, StateStore};

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("state.db");
    (dir, format!("sqlite://{}", p.display()))
}

#[tokio::test]
async fn replace_and_read_edges_for_issue() {
    let (_d, url) = tmp_url();
    let st = StateStore::open(&url).await.unwrap();
    st.replace_dependency_edges(
        1,
        &[
            DependencyEdgeRow { downstream_issue: 1, upstream_repo: None, upstream_issue: 2,
                source_body_hash: "h1".into(), checked_at: "2026-01-01T00:00:00Z".into() },
            DependencyEdgeRow { downstream_issue: 1, upstream_repo: Some("o/r".into()), upstream_issue: 3,
                source_body_hash: "h1".into(), checked_at: "2026-01-01T00:00:00Z".into() },
        ],
    )
    .await
    .unwrap();
    st.replace_dependency_edges(
        1,
        &[DependencyEdgeRow { downstream_issue: 1, upstream_repo: None, upstream_issue: 2,
            source_body_hash: "h2".into(), checked_at: "2026-01-02T00:00:00Z".into() }],
    )
    .await
    .unwrap();
    let got = st.edges_for_issue(1).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].upstream_issue, 2);
    assert_eq!(got[0].source_body_hash, "h2");
}

#[tokio::test]
async fn upsert_and_read_resolution() {
    let (_d, url) = tmp_url();
    let st = StateStore::open(&url).await.unwrap();
    let row = DependencyResolutionRow {
        issue_number: 5,
        status: "blocked".into(),
        reason_code: None,
        source_body_hash: "h".into(),
        checked_at: "2026-01-01T00:00:00Z".into(),
        label_result: "dependency-blocked".into(),
        evidence: "{}".into(),
    };
    st.upsert_dependency_resolution(&row).await.unwrap();
    let mut row2 = row.clone();
    row2.status = "ready".into();
    row2.label_result = "ready-for-agent".into();
    st.upsert_dependency_resolution(&row2).await.unwrap();
    let got = st.dependency_resolution(5).await.unwrap().unwrap();
    assert_eq!(got.status, "ready");
    assert_eq!(got.label_result, "ready-for-agent");
}
