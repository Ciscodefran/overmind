use overmind::dependency_parser::{parse_blocked_by, DepBlock, DepParseError, DependencyRef};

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
            DependencyRef {
                repo: None,
                number: 142,
                raw: "#142".into()
            },
            DependencyRef {
                repo: None,
                number: 143,
                raw: "#143".into()
            },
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

#[test]
fn checklist_bullet_is_malformed() {
    let body = "## Blocked by\n\n- [ ] #142\n";
    assert!(matches!(
        parse_blocked_by(body).unwrap_err(),
        DepParseError::MalformedBullet { .. }
    ));
}

#[test]
fn url_bullet_is_malformed() {
    let body = "## Blocked by\n\n- https://github.com/o/r/issues/142\n";
    assert!(matches!(
        parse_blocked_by(body).unwrap_err(),
        DepParseError::MalformedBullet { .. }
    ));
}

#[test]
fn comma_separated_refs_are_malformed() {
    let body = "## Blocked by\n\n- #142, #143\n";
    assert!(matches!(
        parse_blocked_by(body).unwrap_err(),
        DepParseError::MalformedBullet { .. }
    ));
}

#[test]
fn prose_in_section_is_rejected() {
    let body = "## Blocked by\n\nThis depends on the parser work.\n";
    assert!(matches!(
        parse_blocked_by(body).unwrap_err(),
        DepParseError::ProseInSection { .. }
    ));
}

#[test]
fn duplicate_refs_rejected() {
    let body = "## Blocked by\n\n- #142\n- #142\n";
    assert!(matches!(
        parse_blocked_by(body).unwrap_err(),
        DepParseError::DuplicateRef { .. }
    ));
}

#[test]
fn empty_section_is_root() {
    let body = "## Blocked by\n\n## Next heading\n- #1\n";
    assert_eq!(parse_blocked_by(body).unwrap(), DepBlock::Root);
}

#[test]
fn overflow_number_is_malformed_not_panic() {
    let body = "## Blocked by\n\n- #18446744073709551616\n";
    assert!(matches!(
        parse_blocked_by(body).unwrap_err(),
        DepParseError::MalformedBullet { .. }
    ));
}

#[test]
fn bare_none_sentinel_is_root() {
    let body = "## Blocked by\n\nNone\n";
    assert_eq!(parse_blocked_by(body).unwrap(), DepBlock::Root);
}
