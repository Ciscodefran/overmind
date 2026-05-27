mod common;
use common::FakeGithub;
use overmind::dependency_reconcile::RawIssue;

#[tokio::test]
async fn fake_github_records_label_ops_and_one_note_per_issue() {
    let gh = FakeGithub {
        issues: vec![RawIssue { number: 1, labels: vec!["afk-slice".into()], open: true,
            closed_reason: None, body: String::new(), duplicate_of: vec![] }],
        ..Default::default()
    };
    use overmind::dependency_reconcile::GithubDependencySource;
    gh.add_label(1, "ready-for-agent").await.unwrap();
    gh.upsert_attention_note(1, "a").await.unwrap();
    gh.upsert_attention_note(1, "b").await.unwrap();
    assert_eq!(gh.added.lock().unwrap().len(), 1);
    assert_eq!(gh.notes.lock().unwrap().iter().filter(|(i, _)| *i == 1).count(), 1);
    assert_eq!(gh.notes.lock().unwrap()[0].1, "b"); // last write wins
}
