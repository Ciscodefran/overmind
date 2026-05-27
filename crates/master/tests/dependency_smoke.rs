//! #146 merged smoke scenarios for the Dependency-Aware Ready Queue.
//! Marked #[ignore]; run via scripts/test/slice146_e2e.sh (OVERMIND_E2E=1)
//! or `cargo test -p overmind --test dependency_smoke -- --ignored`.
mod common;
use common::FakeGithub;
use overmind::dependency_reconcile::{reconcile_dependencies, RawIssue};
use overmind::state::StateStore;
use std::collections::BTreeSet;

fn tmp() -> (tempfile::TempDir, String) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("s.db");
    (d, format!("sqlite://{}", p.display()))
}

fn iss(n: u64, labels: &[&str], open: bool, closed_reason: Option<&str>, body: &str) -> RawIssue {
    RawIssue {
        number: n,
        labels: labels.iter().map(|s| s.to_string()).collect(),
        open,
        closed_reason: closed_reason.map(|s| s.to_string()),
        body: body.to_string(),
        duplicate_of: vec![],
    }
}

/// Effective labels for an issue after a reconcile run: start from the
/// seed labels, drop everything `remove_label`d, add everything
/// `add_label`ed. Models GitHub's resulting label set.
fn effective(gh: &FakeGithub, issue: u64, seed: &[&str]) -> BTreeSet<String> {
    let mut s: BTreeSet<String> = seed.iter().map(|x| x.to_string()).collect();
    for (i, l) in gh.removed.lock().unwrap().iter() {
        if *i == issue {
            s.remove(l);
        }
    }
    for (i, l) in gh.added.lock().unwrap().iter() {
        if *i == issue {
            s.insert(l.clone());
        }
    }
    s
}

fn has(set: &BTreeSet<String>, label: &str) -> bool {
    set.contains(label)
}

const READY: &str = "ready-for-agent";
const BLOCKED: &str = "dependency-blocked";
const ATTN: &str = "dependency-attention";
const AFK: &str = "afk-slice";

/// ac1: A -> B -> C stepwise promotion (3 rounds; fresh FakeGithub per round,
/// carrying forward effective labels).
#[tokio::test]
#[ignore]
async fn ac1_a_b_c_stepwise_promotion() {
    // Round 1: all open. A(1) root, B(2)->A, C(3)->B.
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh1 = FakeGithub {
        issues: vec![
            iss(1, &[AFK], true, None, ""),
            iss(2, &[AFK], true, None, "## Blocked by\n\n- #1\n"),
            iss(3, &[AFK], true, None, "## Blocked by\n\n- #2\n"),
        ],
        ..Default::default()
    };
    reconcile_dependencies(&gh1, &st, "t1").await.unwrap();
    assert!(has(&effective(&gh1, 1, &[AFK]), READY), "A ready first");
    assert!(has(&effective(&gh1, 2, &[AFK]), BLOCKED), "B blocked first");
    assert!(has(&effective(&gh1, 3, &[AFK]), BLOCKED), "C blocked first");

    // Round 2: close A (completed). B's seed carries forward its round-1 label set.
    let b_seed = effective(&gh1, 2, &[AFK]); // {afk-slice, dependency-blocked}
    let c_seed = effective(&gh1, 3, &[AFK]);
    let b_seed_v: Vec<&str> = b_seed.iter().map(|s| s.as_str()).collect();
    let c_seed_v: Vec<&str> = c_seed.iter().map(|s| s.as_str()).collect();
    let gh2 = FakeGithub {
        issues: vec![
            iss(1, &[AFK], false, Some("completed"), ""),
            iss(2, &b_seed_v, true, None, "## Blocked by\n\n- #1\n"),
            iss(3, &c_seed_v, true, None, "## Blocked by\n\n- #2\n"),
        ],
        ..Default::default()
    };
    reconcile_dependencies(&gh2, &st, "t2").await.unwrap();
    assert!(
        has(&effective(&gh2, 2, &b_seed_v), READY),
        "closing A promotes B"
    );
    assert!(
        !has(&effective(&gh2, 2, &b_seed_v), BLOCKED),
        "B no longer blocked"
    );
    assert!(
        has(&effective(&gh2, 3, &c_seed_v), BLOCKED),
        "C still blocked (B open)"
    );

    // Round 3: close B (completed). C promoted.
    let b2 = effective(&gh2, 2, &b_seed_v);
    let c2 = effective(&gh2, 3, &c_seed_v);
    let b2v: Vec<&str> = b2.iter().map(|s| s.as_str()).collect();
    let c2v: Vec<&str> = c2.iter().map(|s| s.as_str()).collect();
    let gh3 = FakeGithub {
        issues: vec![
            iss(1, &[AFK], false, Some("completed"), ""),
            iss(2, &b2v, false, Some("completed"), "## Blocked by\n\n- #1\n"),
            iss(3, &c2v, true, None, "## Blocked by\n\n- #2\n"),
        ],
        ..Default::default()
    };
    reconcile_dependencies(&gh3, &st, "t3").await.unwrap();
    assert!(
        has(&effective(&gh3, 3, &c2v), READY),
        "closing B promotes C"
    );
}

/// ac2: stale ready removed while blocker open.
#[tokio::test]
#[ignore]
async fn ac2_stale_ready_removed_while_blocker_open() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub {
        issues: vec![
            iss(1, &[AFK], true, None, ""),
            iss(2, &[AFK, READY], true, None, "## Blocked by\n\n- #1\n"),
        ],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    let e = effective(&gh, 2, &[AFK, READY]);
    assert!(!has(&e, READY), "stale ready removed");
    assert!(has(&e, BLOCKED), "now blocked");
}

/// ac3: afk root with no dependency block promoted.
#[tokio::test]
#[ignore]
async fn ac3_afk_root_promoted() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub {
        issues: vec![iss(1, &[AFK], true, None, "")],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    assert!(has(&effective(&gh, 1, &[AFK]), READY));
}

/// ac4: cycle -> attention (and no ready).
#[tokio::test]
#[ignore]
async fn ac4_cycle_attention() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub {
        issues: vec![
            iss(1, &[AFK], true, None, "## Blocked by\n\n- #2\n"),
            iss(2, &[AFK], true, None, "## Blocked by\n\n- #1\n"),
        ],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    for n in [1u64, 2] {
        let e = effective(&gh, n, &[AFK]);
        assert!(has(&e, ATTN), "cycle member {n} attention");
        assert!(!has(&e, READY), "cycle member {n} not ready");
    }
    // one note per cycle member
    assert_eq!(
        gh.notes
            .lock()
            .unwrap()
            .iter()
            .filter(|(i, _)| *i == 1)
            .count(),
        1
    );
}

/// ac5: closed not_planned blocker -> downstream attention.
#[tokio::test]
#[ignore]
async fn ac5_not_planned_blocker_attention() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub {
        issues: vec![
            iss(1, &[AFK], false, Some("not_planned"), ""),
            iss(2, &[AFK], true, None, "## Blocked by\n\n- #1\n"),
        ],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    let e = effective(&gh, 2, &[AFK]);
    assert!(has(&e, ATTN));
    assert!(!has(&e, READY));
}

/// ac6: ambiguous duplicate blocker -> downstream attention.
/// The real adapter leaves `duplicate_of` empty, so a closed-as-duplicate
/// blocker is unreadable ⇒ attention.
#[tokio::test]
#[ignore]
async fn ac6_ambiguous_duplicate_attention() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    // Blocker #1 closed as "duplicate" but with NO readable duplicate target
    // (duplicate_of empty) ⇒ ambiguous ⇒ downstream attention.
    let mut blocker = iss(1, &[AFK], false, Some("duplicate"), "");
    blocker.duplicate_of = vec![]; // unreadable target
    let gh = FakeGithub {
        issues: vec![
            blocker,
            iss(2, &[AFK], true, None, "## Blocked by\n\n- #1\n"),
        ],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    let e = effective(&gh, 2, &[AFK]);
    assert!(has(&e, ATTN), "ambiguous duplicate ⇒ downstream attention");
    assert!(!has(&e, READY));
}

/// ac7: normal block/promotion creates NO note; attention upserts exactly one note.
#[tokio::test]
#[ignore]
async fn ac7_no_note_for_normal_one_note_for_attention() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    // normal: a root promotion + a blocked downstream ⇒ zero notes.
    let gh = FakeGithub {
        issues: vec![
            iss(1, &[AFK], true, None, ""),
            iss(2, &[AFK], true, None, "## Blocked by\n\n- #1\n"),
        ],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    assert!(
        gh.notes.lock().unwrap().is_empty(),
        "normal block/promotion ⇒ no notes"
    );

    // attention: a self-dependency ⇒ exactly one note, idempotent across runs.
    let (_d2, url2) = tmp();
    let st2 = StateStore::open(&url2).await.unwrap();
    let gh2 = FakeGithub {
        issues: vec![iss(9, &[AFK], true, None, "## Blocked by\n\n- #9\n")],
        ..Default::default()
    };
    reconcile_dependencies(&gh2, &st2, "t").await.unwrap();
    reconcile_dependencies(&gh2, &st2, "t2").await.unwrap();
    let notes = gh2.notes.lock().unwrap();
    assert_eq!(
        notes.iter().filter(|(i, _)| *i == 9).count(),
        1,
        "exactly one attention note after two runs"
    );
    assert!(notes[0].1.contains("## Dependency Attention"));
}

/// ac8: dispatch-once does not lease stale blocked work after reconciliation.
/// The live dispatch path is proven by the slice #145 integration test
/// `dep_reconcile_prunes_stale_before_listing_never_leases`. Here assert the
/// listing-contract mechanism: after reconcile, a stale blocked downstream has
/// `ready-for-agent` REMOVED, so a `--label ready-for-agent` candidate query
/// cannot return it ⇒ it is never leased. Also assert the cache records it as
/// blocked.
#[tokio::test]
#[ignore]
async fn ac8_stale_blocked_not_dispatchable_after_reconcile() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub {
        issues: vec![
            iss(1, &[AFK], true, None, ""),
            iss(2, &[AFK, READY], true, None, "## Blocked by\n\n- #1\n"),
        ],
        ..Default::default()
    };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    // #2 loses ready-for-agent ⇒ not in the ready candidate listing ⇒ never leased.
    assert!(!has(&effective(&gh, 2, &[AFK, READY]), READY));
    let row = st.dependency_resolution(2).await.unwrap().unwrap();
    assert_eq!(row.status, "blocked");
    assert_eq!(row.label_result, "dependency-blocked");
}
