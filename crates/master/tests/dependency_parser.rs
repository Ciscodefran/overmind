use overmind::dependency_parser::{parse_blocked_by, DepBlock, DependencyRef};

#[test]
fn no_section_is_root() {
    let body = "Some description.\n\nNothing here.";
    assert_eq!(parse_blocked_by(body).unwrap(), DepBlock::Root);
}

#[test]
fn same_repo_refs_parse_as_edges() {
    let body = "Intro.\n\n## Blocked by\n\n- #142\n- #143\n";
    let got = parse_blocked_by(body).unwrap();
    assert_eq!(
        got,
        DepBlock::Edges(vec![
            DependencyRef { repo: None, number: 142, raw: "#142".into() },
            DependencyRef { repo: None, number: 143, raw: "#143".into() },
        ])
    );
}

#[test]
fn cross_repo_refs_parse_as_edges() {
    let body = "## Blocked by\n\n- owner/repo#7\n";
    let got = parse_blocked_by(body).unwrap();
    assert_eq!(
        got,
        DepBlock::Edges(vec![DependencyRef {
            repo: Some("owner/repo".into()),
            number: 7,
            raw: "owner/repo#7".into()
        }])
    );
}

#[test]
fn none_sentinel_body_is_root() {
    let body = "## Blocked by\n\nNone - can start immediately\n";
    assert_eq!(parse_blocked_by(body).unwrap(), DepBlock::Root);
}
