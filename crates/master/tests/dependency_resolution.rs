use overmind::dependency_parser::{DepBlock, DependencyRef};
use overmind::dependency_resolver::{
    resolve_all, DependencyStatus as S, IssueFacts, LabelDecision,
};

fn afk_root(n: u64) -> IssueFacts {
    IssueFacts {
        number: n,
        is_afk_slice: true,
        labels: vec![],
        open: true,
        closed_reason: None,
        duplicate_of: vec![],
        block: Some(DepBlock::Root),
    }
}
fn dep(n: u64, on: &[u64]) -> IssueFacts {
    IssueFacts {
        number: n,
        is_afk_slice: true,
        labels: vec![],
        open: true,
        closed_reason: None,
        duplicate_of: vec![],
        block: Some(DepBlock::Edges(
            on.iter()
                .map(|u| DependencyRef {
                    repo: None,
                    number: *u,
                    raw: format!("#{u}"),
                })
                .collect(),
        )),
    }
}
fn status_of(d: &[LabelDecision], n: u64) -> &S {
    &d.iter().find(|x| x.issue == n).unwrap().status
}

#[test]
fn afk_slice_no_block_is_ready() {
    let out = resolve_all(&[afk_root(1)]);
    assert_eq!(status_of(&out, 1), &S::Ready);
    assert_eq!(
        out.iter().find(|x| x.issue == 1).unwrap().desired,
        Some("ready-for-agent")
    );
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
    assert_eq!(
        out.iter().find(|x| x.issue == 2).unwrap().desired,
        Some("ready-for-agent")
    );
}

#[test]
fn non_afk_is_never_promoted() {
    let mut x = afk_root(1);
    x.is_afk_slice = false;
    let out = resolve_all(&[x]);
    assert_eq!(status_of(&out, 1), &S::NotAfk);
    assert_eq!(out.iter().find(|x| x.issue == 1).unwrap().desired, None);
}

fn closed(n: u64, reason: &str) -> IssueFacts {
    IssueFacts {
        number: n,
        is_afk_slice: true,
        labels: vec![],
        open: false,
        closed_reason: Some(reason.into()),
        duplicate_of: vec![],
        block: Some(DepBlock::Root),
    }
}

#[test]
fn chain_a_b_c_only_a_ready() {
    let out = resolve_all(&[afk_root(1), dep(2, &[1]), dep(3, &[2])]);
    assert_eq!(status_of(&out, 1), &S::Ready);
    assert_eq!(status_of(&out, 2), &S::Blocked);
    assert_eq!(status_of(&out, 3), &S::Blocked);
}

#[test]
fn fan_in_blocked_until_all_complete() {
    let out = resolve_all(&[closed(1, "completed"), afk_root(2), dep(3, &[1, 2])]);
    assert_eq!(status_of(&out, 3), &S::Blocked);
}

#[test]
fn cycle_members_are_attention() {
    let out = resolve_all(&[dep(1, &[2]), dep(2, &[1])]);
    assert!(matches!(status_of(&out, 1), S::Attention(_)));
    assert!(matches!(status_of(&out, 2), S::Attention(_)));
}

#[test]
fn not_planned_blocker_is_attention() {
    let out = resolve_all(&[closed(1, "not_planned"), dep(2, &[1])]);
    assert!(matches!(status_of(&out, 2), S::Attention(_)));
}

#[test]
fn missing_ref_is_attention() {
    let out = resolve_all(&[dep(2, &[999])]);
    assert!(matches!(status_of(&out, 2), S::Attention(_)));
}

#[test]
fn duplicate_blocker_completed_resolves_open_blocks_ambiguous_attention() {
    let mut up = closed(1, "duplicate");
    up.duplicate_of = vec![DependencyRef {
        repo: None,
        number: 5,
        raw: "#5".into(),
    }];
    let out = resolve_all(&[up.clone(), closed(5, "completed"), dep(2, &[1])]);
    assert_eq!(status_of(&out, 2), &S::Resolved);
    let out = resolve_all(&[up.clone(), afk_root(5), dep(2, &[1])]);
    assert_eq!(status_of(&out, 2), &S::Blocked);
    let out = resolve_all(&[up, dep(2, &[1])]);
    assert!(matches!(status_of(&out, 2), S::Attention(_)));
}

#[test]
fn unreadable_body_is_attention() {
    let mut x = afk_root(1);
    x.block = None;
    let out = resolve_all(&[x]);
    assert!(matches!(status_of(&out, 1), S::Attention(_)));
}

#[test]
fn downstream_of_cycle_is_attention() {
    // 1<->2 cycle; 3 depends on cycle member 2. 3 must NOT be merely Blocked;
    // depending on an untrusted (cyclic) upstream graph => attention.
    use overmind::dependency_resolver::AttentionReason;
    let out = resolve_all(&[dep(1, &[2]), dep(2, &[1]), dep(3, &[2])]);
    match status_of(&out, 3) {
        S::Attention(AttentionReason::UntrustedUpstream) => {}
        other => panic!("expected UntrustedUpstream, got {other:?}"),
    }
}

#[test]
fn self_loop_is_self_dependency_not_cycle() {
    use overmind::dependency_resolver::AttentionReason;
    let out = resolve_all(&[dep(1, &[1])]);
    match status_of(&out, 1) {
        S::Attention(AttentionReason::SelfDependency) => {}
        other => panic!("expected SelfDependency, got {other:?}"),
    }
}

#[test]
fn fan_in_one_attention_one_open_is_attention() {
    // #3 depends on a not_planned (#1) and an open (#2). First-attention wins.
    let out = resolve_all(&[closed(1, "not_planned"), afk_root(2), dep(3, &[1, 2])]);
    assert!(matches!(status_of(&out, 3), S::Attention(_)));
}

#[test]
fn three_node_cycle_all_attention() {
    let out = resolve_all(&[dep(1, &[2]), dep(2, &[3]), dep(3, &[1])]);
    for n in [1u64, 2, 3] {
        assert!(matches!(status_of(&out, n), S::Attention(_)));
    }
}

#[test]
fn cross_repo_ref_is_untrusted_attention() {
    use overmind::dependency_resolver::AttentionReason;
    let mut f = afk_root(1);
    f.block = Some(DepBlock::Edges(vec![DependencyRef {
        repo: Some("o/r".into()),
        number: 7,
        raw: "o/r#7".into(),
    }]));
    let out = resolve_all(&[f]);
    assert!(matches!(
        status_of(&out, 1),
        S::Attention(AttentionReason::UntrustedUpstream)
    ));
}

#[test]
fn duplicate_refs_in_block_is_attention() {
    use overmind::dependency_resolver::AttentionReason;
    let mut f = afk_root(2);
    f.block = Some(DepBlock::Edges(vec![
        DependencyRef {
            repo: None,
            number: 1,
            raw: "#1".into(),
        },
        DependencyRef {
            repo: None,
            number: 1,
            raw: "#1".into(),
        },
    ]));
    let out = resolve_all(&[f, afk_root(1)]);
    assert!(matches!(
        status_of(&out, 2),
        S::Attention(AttentionReason::DuplicateRefs)
    ));
}
