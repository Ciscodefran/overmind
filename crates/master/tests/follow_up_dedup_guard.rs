//! Acceptance integration tests for Issue #90 — Follow-up Dedup +
//! Backlog-Pollution Guard. Walks the AC matrix end-to-end through
//! `run_create_follow_up_issues`, seeding the parent Workpad with
//! realistic `follow_up_evidence` and asserting on the resulting
//! `created_follow_ups` + `held_follow_ups` shapes (the machine
//! source of truth). Uses inline `InjectedFollowUpIssueCreator` +
//! `InjectedWorkpadStore` stubs (mirroring #87's pattern) because
//! the master crate's fakes are `#[cfg(test)]`-gated.

use anyhow::{Context, Result};
use async_trait::async_trait;
use overmind::follow_up_issue_creation::{
    normalize_title, run_create_follow_up_issues, sha256_content_key, CreatedFollowUpResult,
    FollowUpIssueCreator,
};
use overmind::follow_up_validation::FollowUpEvidence;
use overmind::stage::FollowUpKind;
use overmind::workpad::{
    extract_json_block, render_workpad_body, WorkpadClaim, WorkpadComment, WorkpadState,
    WorkpadStore,
};

#[derive(Default)]
struct InjectedWorkpadStore {
    inner: std::sync::Mutex<std::collections::HashMap<u64, WorkpadComment>>,
    next_id: std::sync::atomic::AtomicU64,
}
impl InjectedWorkpadStore {
    fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(std::collections::HashMap::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }
}

#[async_trait]
impl WorkpadStore for InjectedWorkpadStore {
    async fn find(&self, issue: u64) -> Result<Option<WorkpadComment>> {
        Ok(self.inner.lock().unwrap().get(&issue).cloned())
    }
    async fn create(&self, issue: u64, body: &str) -> Result<WorkpadComment> {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .to_string();
        let c = WorkpadComment {
            id,
            body: body.to_string(),
        };
        self.inner.lock().unwrap().insert(issue, c.clone());
        Ok(c)
    }
    async fn update(&self, issue: u64, comment_id: &str, body: &str) -> Result<()> {
        let mut g = self.inner.lock().unwrap();
        let c = g
            .get_mut(&issue)
            .filter(|c| c.id == comment_id)
            .context("inject: update of unknown Workpad")?;
        c.body = body.to_string();
        Ok(())
    }
}

struct InjectedFollowUpIssueCreator {
    repo: String,
    next_id: std::sync::atomic::AtomicU64,
    issued: std::sync::Mutex<Vec<String>>, // captured titles for assertions
}
impl InjectedFollowUpIssueCreator {
    fn new(repo: &str) -> Self {
        Self {
            repo: repo.into(),
            next_id: std::sync::atomic::AtomicU64::new(1000),
            issued: std::sync::Mutex::new(Vec::new()),
        }
    }
    fn issued_titles(&self) -> Vec<String> {
        self.issued.lock().unwrap().clone()
    }
    fn created_count(&self) -> usize {
        self.issued.lock().unwrap().len()
    }
}

#[async_trait]
impl FollowUpIssueCreator for InjectedFollowUpIssueCreator {
    async fn create_issue(
        &self,
        _parent_issue: u64,
        evidence: &FollowUpEvidence,
    ) -> Result<CreatedFollowUpResult> {
        let n = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.issued.lock().unwrap().push(evidence.title.clone());
        Ok(CreatedFollowUpResult {
            issue_number: n,
            issue_url: format!("https://github.com/{}/issues/{}", self.repo, n),
            kind: evidence.kind,
        })
    }
}

async fn seed(parent_issue: u64, evidence: Vec<FollowUpEvidence>) -> InjectedWorkpadStore {
    let store = InjectedWorkpadStore::new();
    let claim = WorkpadClaim {
        job_id: format!("job-{parent_issue}"),
        attempt_id: format!("job-{parent_issue}-1"),
        issue_number: parent_issue,
        state: WorkpadState::Planning,
        workflow_ref: "OVERMIND_WORKFLOW.md@deadbee".into(),
        workflow_hash: "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".into(),
        account: "acct-1".into(),
        lane: "lane-0".into(),
        stage: "plan".into(),
        updated_at: "2026-05-25T00:00:00Z".into(),
        last_heartbeat_at: None,
        blocked: None,
        non_blocking_follow_ups: vec![],
        follow_up_evidence: evidence,
        created_follow_ups: vec![],
        held_follow_ups: vec![],
        dry_run_audit: None,
    };
    let body = render_workpad_body(&claim);
    store.create(parent_issue, &body).await.unwrap();
    store
}

async fn workpad_claim(store: &InjectedWorkpadStore, issue: u64) -> WorkpadClaim {
    let wp = store.find(issue).await.unwrap().unwrap();
    let json = extract_json_block(&wp.body).unwrap();
    serde_json::from_str(&json).unwrap()
}

fn nb_evidence(title: &str, body: &str) -> FollowUpEvidence {
    FollowUpEvidence {
        kind: FollowUpKind::NonBlocking,
        title: title.into(),
        body: body.into(),
        labels: vec![],
        depends_on: vec![],
        blocks_current_job: false,
    }
}

// ----------------------------------------------------------------------
// AC1 — Idempotent retry: re-running the orchestrator on the same Stage
// Output / Workpad does NOT create a duplicate GitHub issue. The
// content_key match (D4 rule 1) is the durable defense: the second run
// sees `created_follow_ups[i].content_key == key` and Reuses.
// ----------------------------------------------------------------------
#[tokio::test]
async fn ac1_idempotent_retry_does_not_create_duplicate_issue() {
    let store = seed(90, vec![nb_evidence("clean up later", "free-form body")]).await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");

    run_create_follow_up_issues(90, &creator, &store)
        .await
        .unwrap();
    run_create_follow_up_issues(90, &creator, &store)
        .await
        .unwrap();

    // Exactly one `gh issue create` ever fired.
    assert_eq!(
        creator.created_count(),
        1,
        "idempotent: second run must NOT create another issue"
    );
    // The Workpad records exactly one created entry.
    let claim = workpad_claim(&store, 90).await;
    assert_eq!(claim.created_follow_ups.len(), 1);
    assert!(claim.held_follow_ups.is_empty());
    // The content_key on the recorded entry is the digest of the
    // normalized title + body (proving the dedup field was populated).
    let expected_key = sha256_content_key(&normalize_title("clean up later"), "free-form body");
    assert_eq!(claim.created_follow_ups[0].content_key, expected_key);
    assert_eq!(
        claim.created_follow_ups[0].title_normalized,
        "clean up later"
    );
}

// ----------------------------------------------------------------------
// AC2 — Exact content match against an entry already in
// `created_follow_ups` reuses the existing link without creating a
// new GitHub issue. The classifier returns ReuseExisting and the
// orchestrator emits the `[reuse]` verb but performs NO create.
// ----------------------------------------------------------------------
#[tokio::test]
async fn ac2_exact_content_match_reuses_existing_link_without_new_issue() {
    // Two evidence entries with byte-identical title + body. The first
    // is Created; the second is Reused (exact content_key match).
    let store = seed(
        90,
        vec![
            nb_evidence("Same Title", "same body content"),
            nb_evidence("Same Title", "same body content"),
        ],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");

    run_create_follow_up_issues(90, &creator, &store)
        .await
        .unwrap();

    // Only one create call — the second evidence index was Reused.
    assert_eq!(
        creator.created_count(),
        1,
        "second exact-match evidence must NOT trigger a new create"
    );
    let claim = workpad_claim(&store, 90).await;
    assert_eq!(
        claim.created_follow_ups.len(),
        1,
        "Workpad records exactly one created entry"
    );
    assert!(
        claim.held_follow_ups.is_empty(),
        "exact match is Reuse, not Hold"
    );
}

// ----------------------------------------------------------------------
// AC3 — Title matches an existing created entry but body differs → the
// new evidence is HELD for operator attention (NOT created, NOT
// silently merged). The held_follow_ups entry records source_index +
// similar_to_created_index + the new content_key so the operator can
// compare and decide.
// ----------------------------------------------------------------------
#[tokio::test]
async fn ac3_title_match_body_diff_holds_for_operator_attention() {
    // First evidence is Created. Second evidence has the same title
    // (case-insensitive, trimmed) but a different body → Hold.
    let store = seed(
        90,
        vec![
            nb_evidence("Clean Up Later", "original body"),
            nb_evidence("  clean up later  ", "DIFFERENT body"),
        ],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");

    run_create_follow_up_issues(90, &creator, &store)
        .await
        .unwrap();

    // Only one GitHub issue was created. The duplicate-by-title was held.
    assert_eq!(
        creator.created_count(),
        1,
        "title-match-body-diff evidence must NOT trigger a new create"
    );
    let claim = workpad_claim(&store, 90).await;
    assert_eq!(claim.created_follow_ups.len(), 1);
    assert_eq!(
        claim.held_follow_ups.len(),
        1,
        "exactly one held entry recorded for operator attention"
    );
    let held = &claim.held_follow_ups[0];
    assert_eq!(held.source_index, 1);
    assert_eq!(held.similar_to_created_index, 0);
    assert_eq!(held.title_normalized, "clean up later");
    // The held entry's content_key is the digest of the NEW body
    // (so a future tool can diff against the created entry).
    let new_key = sha256_content_key(&normalize_title("  clean up later  "), "DIFFERENT body");
    assert_eq!(held.content_key, new_key);
}

// ----------------------------------------------------------------------
// AC4 — The Workpad shows all three operator-visible dispositions
// (created, reuse, hold) in one render: the JSON machine block carries
// the structured Vecs, AND the human-readable `## Created Follow-Ups`
// + `## Held Follow-Ups` sections name the disposition per entry.
// ----------------------------------------------------------------------
#[tokio::test]
async fn ac4_workpad_shows_created_reuse_and_hold_dispositions() {
    // Three evidence entries:
    //   [0] Unique → Create
    //   [1] Same title + same body as [0] → Reuse
    //   [2] Same title as [0] + different body → Hold
    let store = seed(
        90,
        vec![
            nb_evidence("alpha task", "body-a"),
            nb_evidence("alpha task", "body-a"),
            nb_evidence("alpha task", "body-B"),
        ],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");

    run_create_follow_up_issues(90, &creator, &store)
        .await
        .unwrap();

    // Exactly one create fired (entry [0]).
    assert_eq!(creator.created_count(), 1, "only the unique entry creates");
    let claim = workpad_claim(&store, 90).await;
    assert_eq!(claim.created_follow_ups.len(), 1);
    assert_eq!(claim.held_follow_ups.len(), 1);
    assert_eq!(claim.held_follow_ups[0].source_index, 2);
    assert_eq!(claim.held_follow_ups[0].similar_to_created_index, 0);

    // The rendered Workpad body shows both sections.
    let wp = store.find(90).await.unwrap().unwrap();
    assert!(
        wp.body.contains("## Created Follow-Ups"),
        "Created section present"
    );
    assert!(
        wp.body.contains("## Held Follow-Ups"),
        "Held section present"
    );
    // The Held section names the similar created issue (#1000 — the
    // first id from the injected creator) so the operator can compare.
    assert!(
        wp.body.contains("- (similar to #1000) — alpha task"),
        "Held line points to the similar created issue: body=\n{}",
        wp.body
    );
}

// ----------------------------------------------------------------------
// AC5 — Clearly distinct follow-up requests (different titles) from
// the same parent job are ALL Created — none Held. The classifier
// only Holds on title-match-AND-body-differs; different titles always
// take the Create branch. This is the locked D8 invariant.
// ----------------------------------------------------------------------
#[tokio::test]
async fn ac5_distinct_titled_follow_ups_are_all_created_not_held() {
    let store = seed(
        90,
        vec![
            nb_evidence("first distinct title", "body 1"),
            nb_evidence("second distinct title", "body 2"),
            nb_evidence("third distinct title", "body 3"),
        ],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");

    run_create_follow_up_issues(90, &creator, &store)
        .await
        .unwrap();

    // All three distinct entries triggered a real create.
    assert_eq!(
        creator.created_count(),
        3,
        "distinct titles must all create — never held"
    );
    let titles = creator.issued_titles();
    assert!(titles.iter().any(|t| t == "first distinct title"));
    assert!(titles.iter().any(|t| t == "second distinct title"));
    assert!(titles.iter().any(|t| t == "third distinct title"));
    let claim = workpad_claim(&store, 90).await;
    assert_eq!(claim.created_follow_ups.len(), 3);
    assert!(
        claim.held_follow_ups.is_empty(),
        "distinct titles must NEVER be held: {:?}",
        claim.held_follow_ups
    );
}

// ----------------------------------------------------------------------
// AC6 — Mixed classification across ONE orchestrator run: the
// classifier handles Create + Reuse + Hold + a clearly-distinct
// fourth entry IN A SINGLE PASS, populating the Workpad with the
// correct mix of created_follow_ups + held_follow_ups.
// ----------------------------------------------------------------------
#[tokio::test]
async fn ac6_mixed_classification_across_one_run() {
    // Four evidence entries:
    //   [0] "alpha"        / body A  → Create (new)
    //   [1] "alpha"        / body A  → Reuse  (exact match of [0])
    //   [2] "alpha"        / body Z  → Hold   (title match, body diff)
    //   [3] "beta"         / body B  → Create (distinct title)
    let store = seed(
        90,
        vec![
            nb_evidence("alpha", "body A"),
            nb_evidence("alpha", "body A"),
            nb_evidence("alpha", "body Z"),
            nb_evidence("beta", "body B"),
        ],
    )
    .await;
    let creator = InjectedFollowUpIssueCreator::new("Ciscodefran/overmind");

    run_create_follow_up_issues(90, &creator, &store)
        .await
        .unwrap();

    // Exactly two creates: [0] alpha and [3] beta.
    assert_eq!(creator.created_count(), 2);
    let titles = creator.issued_titles();
    assert_eq!(titles, vec!["alpha".to_string(), "beta".to_string()]);

    let claim = workpad_claim(&store, 90).await;
    assert_eq!(claim.created_follow_ups.len(), 2);
    // [0] = alpha (source_index 0), [1] = beta (source_index 3).
    assert_eq!(claim.created_follow_ups[0].source_index, 0);
    assert_eq!(claim.created_follow_ups[0].title_normalized, "alpha");
    assert_eq!(claim.created_follow_ups[1].source_index, 3);
    assert_eq!(claim.created_follow_ups[1].title_normalized, "beta");

    // Exactly one held: source_index 2 (alpha body Z), similar to
    // created index 0 (alpha body A).
    assert_eq!(claim.held_follow_ups.len(), 1);
    let held = &claim.held_follow_ups[0];
    assert_eq!(held.source_index, 2);
    assert_eq!(held.similar_to_created_index, 0);
    assert_eq!(held.title_normalized, "alpha");
}
