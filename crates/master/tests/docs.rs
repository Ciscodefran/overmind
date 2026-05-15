//! Slice 8: guard that Brainstorming.md PRD §16 names verify-phase-1 as
//! the formal Phase 1 exit criterion. Catches accidental regressions
//! when future slices rewrite the roadmap section.

#[test]
fn brainstorming_phase_1_references_verify() {
    // Test cwd is the crate root (crates/master/) when run via `cargo test
    // -p overmind`; back up two levels to reach the repo root.
    let s = std::fs::read_to_string("../../Brainstorming.md")
        .expect("Brainstorming.md must be readable from the master test cwd");
    // Locate "Phase 1 — Cluster Foundation" heading and the next "### " heading.
    let start = s
        .find("### Phase 1 — Cluster Foundation")
        .expect("Phase 1 heading must exist in Brainstorming.md");
    let rest = &s[start..];
    let end_offset = rest[3..]
        .find("\n### ")
        .map(|i| i + 3)
        .unwrap_or(rest.len());
    let section = &rest[..end_offset];
    assert!(
        regex::Regex::new(r"overmind\s+verify-phase-1")
            .unwrap()
            .is_match(section),
        "Phase 1 section must reference 'overmind verify-phase-1' (was: it doesn't); section content:\n{section}"
    );
}
