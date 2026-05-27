mod common;
use common::FakeGithub;
use overmind::dependency_reconcile::{reconcile_dependencies, RawIssue};
use overmind::state::StateStore;

#[tokio::test]
async fn fake_github_records_label_ops_and_one_note_per_issue() {
    let gh = FakeGithub {
        issues: vec![RawIssue {
            number: 1,
            labels: vec!["afk-slice".into()],
            open: true,
            closed_reason: None,
            body: String::new(),
            duplicate_of: vec![],
        }],
        ..Default::default()
    };
    use overmind::dependency_reconcile::GithubDependencySource;
    gh.add_label(1, "ready-for-agent").await.unwrap();
    gh.upsert_attention_note(1, "a").await.unwrap();
    gh.upsert_attention_note(1, "b").await.unwrap();
    assert_eq!(gh.added.lock().unwrap().len(), 1);
    assert_eq!(
        gh.notes
            .lock()
            .unwrap()
            .iter()
            .filter(|(i, _)| *i == 1)
            .count(),
        1
    );
    assert_eq!(gh.notes.lock().unwrap()[0].1, "b"); // last write wins
}

fn tmp() -> (tempfile::TempDir, String) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("s.db");
    (d, format!("sqlite://{}", p.display()))
}
fn issue(n: u64, labels: &[&str], body: &str) -> RawIssue {
    RawIssue {
        number: n,
        labels: labels.iter().map(|s| s.to_string()).collect(),
        open: true,
        closed_reason: None,
        body: body.into(),
        duplicate_of: vec![],
    }
}

#[tokio::test]
async fn stale_ready_removed_when_blocker_open() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub {
        issues: vec![
            issue(1, &["afk-slice"], ""),
            issue(
                2,
                &["afk-slice", "ready-for-agent"],
                "## Blocked by\n\n- #1\n",
            ),
        ],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "2026-01-01T00:00:00Z")
        .await
        .unwrap();
    assert!(gh
        .removed
        .lock()
        .unwrap()
        .iter()
        .any(|(i, l)| *i == 2 && l == "ready-for-agent"));
    assert!(gh
        .added
        .lock()
        .unwrap()
        .iter()
        .any(|(i, l)| *i == 2 && l == "dependency-blocked"));
    assert!(
        gh.notes.lock().unwrap().is_empty(),
        "no note for normal blocked transition"
    );
}

#[tokio::test]
async fn never_mutates_unowned_labels() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub {
        issues: vec![issue(
            1,
            &["afk-slice", "needs-triage", "bug", "agent-foo"],
            "",
        )],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    for (_, l) in gh
        .removed
        .lock()
        .unwrap()
        .iter()
        .chain(gh.added.lock().unwrap().iter())
    {
        assert!(
            matches!(
                l.as_str(),
                "ready-for-agent" | "dependency-blocked" | "dependency-attention"
            ),
            "touched unowned label {l}"
        );
    }
}

#[tokio::test]
async fn normal_promotion_no_comment() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub {
        issues: vec![issue(1, &["afk-slice"], "")],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    assert!(
        gh.notes.lock().unwrap().is_empty(),
        "no note for normal promotion"
    );
    assert!(gh
        .added
        .lock()
        .unwrap()
        .iter()
        .any(|(i, l)| *i == 1 && l == "ready-for-agent"));
}

#[tokio::test]
async fn attention_note_idempotent() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub {
        issues: vec![issue(1, &["afk-slice"], "## Blocked by\n\n- #1\n")],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    reconcile_dependencies(&gh, &st, "t2").await.unwrap();
    let notes = gh.notes.lock().unwrap();
    assert_eq!(notes.iter().filter(|(i, _)| *i == 1).count(), 1);
    assert!(notes[0].1.contains("## Dependency Attention"));
}

#[tokio::test]
async fn records_cache_evidence() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub {
        issues: vec![issue(1, &["afk-slice"], "")],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    let row = st.dependency_resolution(1).await.unwrap().unwrap();
    assert_eq!(row.status, "ready");
    assert_eq!(row.label_result, "ready-for-agent");
}

#[tokio::test]
async fn bounded_scan_only_touches_listed_issues() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub {
        issues: vec![issue(7, &["afk-slice"], "")],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    assert!(st.dependency_resolution(7).await.unwrap().is_some());
    assert!(st.dependency_resolution(8).await.unwrap().is_none());
}

#[tokio::test]
async fn attention_label_removed_and_no_note_when_promoted_to_ready() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    // Issue 1 currently carries a stale dependency-attention label but is a clean root afk-slice now.
    let gh = FakeGithub {
        issues: vec![issue(1, &["afk-slice", "dependency-attention"], "")],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    assert!(gh
        .removed
        .lock()
        .unwrap()
        .iter()
        .any(|(i, l)| *i == 1 && l == "dependency-attention"));
    assert!(gh
        .added
        .lock()
        .unwrap()
        .iter()
        .any(|(i, l)| *i == 1 && l == "ready-for-agent"));
    assert!(
        gh.notes.lock().unwrap().is_empty(),
        "promotion must not create a note"
    );
}
