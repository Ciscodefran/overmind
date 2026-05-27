use overmind::dependency_parser::{DepBlock, DependencyRef};
use overmind::dependency_resolver::{resolve_all, DependencyStatus as S, IssueFacts, LabelDecision};

fn afk_root(n: u64) -> IssueFacts {
    IssueFacts { number: n, is_afk_slice: true, labels: vec![], open: true,
        closed_reason: None, duplicate_of: vec![], block: Some(DepBlock::Root) }
}
fn dep(n: u64, on: &[u64]) -> IssueFacts {
    IssueFacts { number: n, is_afk_slice: true, labels: vec![], open: true,
        closed_reason: None, duplicate_of: vec![],
        block: Some(DepBlock::Edges(on.iter().map(|u| DependencyRef { repo: None, number: *u, raw: format!("#{u}") }).collect())) }
}
fn status_of<'a>(d: &'a [LabelDecision], n: u64) -> &'a S {
    &d.iter().find(|x| x.issue == n).unwrap().status
}

#[test]
fn afk_slice_no_block_is_ready() {
    let out = resolve_all(&[afk_root(1)]);
    assert_eq!(status_of(&out, 1), &S::Ready);
    assert_eq!(out.iter().find(|x| x.issue == 1).unwrap().desired, Some("ready-for-agent"));
}

#[test]
fn open_blocker_is_blocked() {
    let out = resolve_all(&[afk_root(1), dep(2, &[1])]);
    assert_eq!(status_of(&out, 2), &S::Blocked);
}

#[test]
fn completed_blocker_resolves_downstream() {
    let mut one = afk_root(1);
    one.open = false;
    one.closed_reason = Some("completed".into());
    let out = resolve_all(&[one, dep(2, &[1])]);
    assert_eq!(status_of(&out, 2), &S::Resolved);
    assert_eq!(out.iter().find(|x| x.issue == 2).unwrap().desired, Some("ready-for-agent"));
}

#[test]
fn non_afk_is_never_promoted() {
    let mut x = afk_root(1);
    x.is_afk_slice = false;
    let out = resolve_all(&[x]);
    assert_eq!(status_of(&out, 1), &S::NotAfk);
    assert_eq!(out.iter().find(|x| x.issue == 1).unwrap().desired, None);
}
