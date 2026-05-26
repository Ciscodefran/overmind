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

#[test]
fn context_defines_master_restart_recovery_after_dispatch_guard() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    let guard = s
        .find("**Reconciliation-First Dispatch Guard**:")
        .expect("the #72 term must exist");
    let restart = s
        .find("**Master Restart Recovery**:")
        .expect("the #73 term must exist");
    let liveness = s
        .find("**Workpad Liveness Exposure**:")
        .expect("the next term must exist");
    assert!(
        guard < restart && restart < liveness,
        "Master Restart Recovery must sit AFTER the #72 guard term and \
         BEFORE Workpad Liveness Exposure (guard={guard} restart={restart} \
         liveness={liveness})"
    );
    let body = &s[restart..liveness];
    for needle in [
        "#73",
        "reconcile_before_dispatch",
        "list_non_terminal_jobs",
        "try_transition",
        "assert_forward_stage",
        "NEVER creates a PR",
    ] {
        assert!(
            body.contains(needle),
            "the #73 term body must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_worker_session_recovery_after_master_restart_recovery() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    let restart = s
        .find("**Master Restart Recovery**:")
        .expect("the #73 term must exist");
    let worker = s
        .find("**Worker Session Recovery**:")
        .expect("the #74 term must exist");
    let liveness = s
        .find("**Workpad Liveness Exposure**:")
        .expect("the next term must exist");
    assert!(
        restart < worker && worker < liveness,
        "Worker Session Recovery must sit AFTER the #73 term and BEFORE \
         Workpad Liveness Exposure (restart={restart} worker={worker} \
         liveness={liveness})"
    );
    let body = &s[worker..liveness];
    for needle in [
        "#74",
        "classify_lane_recovery",
        "active_lease_for_job",
        "LaneState",
        "ResumeSameWorker",
        "no magical recovery",
        "fail-closed",
        "#75",
        "#76",
    ] {
        assert!(
            body.contains(needle),
            "the #74 term body must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_stage_output_trust_after_worker_session_recovery() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    let worker = s
        .find("**Worker Session Recovery**:")
        .expect("the #74 term must exist");
    let trust = s
        .find("**Stage Output Trust**:")
        .expect("the #75 term must exist");
    let liveness = s
        .find("**Workpad Liveness Exposure**:")
        .expect("the next term must exist");
    assert!(
        worker < trust && trust < liveness,
        "Stage Output Trust must sit AFTER the #74 Worker Session \
         Recovery term and BEFORE Workpad Liveness Exposure \
         (worker={worker} trust={trust} liveness={liveness})"
    );
    let body = &s[trust..liveness];
    for needle in [
        "#75",
        "classify_stage_output_trust",
        "StageOutputTrust",
        "Trusted",
        "Stale",
        "Contradictory",
        "fail-closed",
        "cannot override canonical",
        "#76",
        "evidence path",
    ] {
        assert!(
            body.contains(needle),
            "the #75 term body must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_workpad_pending_attach_guide_after_stage_output_trust() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    let trust = s
        .find("**Stage Output Trust**:")
        .expect("the #75 term must exist");
    let guide = s
        .find("**Workpad Pending Attach Guide**:")
        .expect("the #76 term must exist");
    let liveness = s
        .find("**Workpad Liveness Exposure**:")
        .expect("the next term must exist");
    assert!(
        trust < guide && guide < liveness,
        "Workpad Pending Attach Guide must sit AFTER the #75 Stage \
         Output Trust term and BEFORE Workpad Liveness Exposure \
         (trust={trust} guide={guide} liveness={liveness})"
    );
    let body = &s[guide..liveness];
    for needle in [
        "#76",
        "pending_attach",
        "render_pending_attach_guides",
        "RecoveryReason",
        "single-comment",
        "sanitiz",
        "never",
        "fail-closed",
        "#77",
    ] {
        assert!(
            body.contains(needle),
            "the #76 term body must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_recovery_smoke_after_workpad_pending_attach_guide() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    let guide = s
        .find("**Workpad Pending Attach Guide**:")
        .expect("the #76 term must exist");
    let smoke = s
        .find("**Recovery Smoke**:")
        .expect("the #77 term must exist");
    let liveness = s
        .find("**Workpad Liveness Exposure**:")
        .expect("the next term must exist");
    assert!(
        guide < smoke && smoke < liveness,
        "Recovery Smoke must sit AFTER the #76 Workpad Pending Attach \
         Guide term and BEFORE Workpad Liveness Exposure \
         (guide={guide} smoke={smoke} liveness={liveness})"
    );
    let body = &s[smoke..liveness];
    for needle in [
        "#77",
        "recovery_smoke",
        "slice77_e2e",
        "duplicate-PR",
        "Plan",
        "Execute",
        "Verify",
        "idempotent",
        "#42",
    ] {
        assert!(
            body.contains(needle),
            "the #77 term body must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_follow_up_request_validation_after_non_blocking_follow_up() {
    let s = std::fs::read_to_string("../../CONTEXT.md")
        .expect("CONTEXT.md must be readable from the master test cwd");
    let fuv = s
        .find("**Follow-up Request Validation**:")
        .expect("CONTEXT.md must define 'Follow-up Request Validation'");
    let prior = s
        .find("**Non-Blocking Follow-up**:")
        .expect("CONTEXT.md must define 'Non-Blocking Follow-up' (the term Follow-up Request Validation ordering depends on)");
    assert!(
        fuv > prior,
        "'Follow-up Request Validation' must appear AFTER 'Non-Blocking Follow-up' in CONTEXT.md (fuv offset={fuv}, prior offset={prior})"
    );
    // House style: `_Avoid_:` clause must follow the term in the same
    // paragraph. The term is a single dense paragraph covering the
    // validator + closed enum + carry-forward + cross-references, so it
    // legitimately runs longer than the more compact merged terms — the
    // bound is "in the same paragraph", verified by `_Avoid_:` appearing
    // before the NEXT bold term (`**`). 3500 is a comfortable ceiling.
    let term_section = &s[fuv..];
    let avoid_offset = term_section.find("_Avoid_:").expect(
        "Follow-up Request Validation term must include an `_Avoid_:` clause in the house style",
    );
    assert!(
        avoid_offset < 3500,
        "_Avoid_: clause should appear within ~3500 chars of the term start (was {avoid_offset})"
    );
    // The term body must mention the typed code + the seam to #87.
    let term_body = &term_section[..avoid_offset];
    assert!(
        term_body.contains("invalid_follow_up_request"),
        "term body must name the typed ReasonCode wire string"
    );
    assert!(
        term_body.contains("FollowUpRejection"),
        "term body must name the typed sub-reason enum (FollowUpRejection)"
    );
    assert!(
        term_body.contains("non_blocking_follow_ups") || term_body.contains("carry"),
        "term body must describe the carry-forward seam"
    );
    // D-IMP6 cross-reference: the term must mention the existing
    // pr_lifecycle prior art (the defensive PR-time blocker check) so
    // the relationship between the new validator and the merged
    // `has_blocking_follow_up` is documented.
    assert!(
        term_body.contains("pr_lifecycle"),
        "term body must cross-reference pr_lifecycle (D-IMP6 cross-link)"
    );
}

#[test]
fn context_defines_merge_readiness_evidence_after_follow_up_dedup_guard() {
    // (#88) Position guard: the new "Merge Readiness Evidence" term must
    // sit AFTER the (#90) "Follow-up Dedup Guard" term and BEFORE the
    // merged "Duplicate-Dispatch Guard" term in CONTEXT.md.
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md must be readable");
    let mre = s
        .find("**Merge Readiness Evidence**:")
        .expect("CONTEXT.md must define 'Merge Readiness Evidence'");
    let prior = s
        .find("**Follow-up Dedup Guard**:")
        .expect("CONTEXT.md must define 'Follow-up Dedup Guard'");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("CONTEXT.md must define 'Duplicate-Dispatch Guard'");
    assert!(
        mre > prior,
        "'Merge Readiness Evidence' must appear AFTER 'Follow-up Dedup Guard' \
         (mre={mre}, prior={prior})"
    );
    assert!(
        mre < ddg,
        "'Merge Readiness Evidence' must appear BEFORE 'Duplicate-Dispatch Guard' \
         (mre={mre}, ddg={ddg})"
    );
    let term_section = &s[mre..];
    let avoid_offset = term_section
        .find("_Avoid_:")
        .expect("Merge Readiness Evidence term must include an `_Avoid_:` clause");
    assert!(
        avoid_offset < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid_offset})"
    );
    let body = &term_section[..avoid_offset];
    // Four anchor strings — the closed-enum type name + the three
    // wire status verbs operators see in the rendered bullets/JSON.
    for needle in [
        "MergeReadinessStatus",
        "policy_missing",
        "not_ready",
        "ready",
    ] {
        assert!(
            body.contains(needle),
            "Merge Readiness Evidence term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_auto_merge_dry_run_after_merge_readiness_evidence() {
    // (#89) Position guard: the new "Auto-merge Dry-Run" term must
    // sit AFTER the (#88) "Merge Readiness Evidence" term and BEFORE
    // the merged "Duplicate-Dispatch Guard" term in CONTEXT.md.
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md must be readable");
    let amdr = s
        .find("**Auto-merge Dry-Run**:")
        .expect("CONTEXT.md must define 'Auto-merge Dry-Run'");
    let prior = s
        .find("**Merge Readiness Evidence**:")
        .expect("CONTEXT.md must define 'Merge Readiness Evidence'");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("CONTEXT.md must define 'Duplicate-Dispatch Guard'");
    assert!(
        amdr > prior,
        "'Auto-merge Dry-Run' must appear AFTER 'Merge Readiness Evidence' \
         (amdr={amdr}, prior={prior})"
    );
    assert!(
        amdr < ddg,
        "'Auto-merge Dry-Run' must appear BEFORE 'Duplicate-Dispatch Guard' \
         (amdr={amdr}, ddg={ddg})"
    );
    let term_section = &s[amdr..];
    let avoid_offset = term_section
        .find("_Avoid_:")
        .expect("Auto-merge Dry-Run term must include an `_Avoid_:` clause");
    assert!(
        avoid_offset < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid_offset})"
    );
    let body = &term_section[..avoid_offset];
    // Four anchor strings — the closed-enum type name + the three
    // wire verdict verbs operators see in the rendered bullets/JSON.
    for needle in [
        "DryRunVerdict",
        "eligible",
        "not_eligible",
        "policy_missing",
    ] {
        assert!(
            body.contains(needle),
            "Auto-merge Dry-Run term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_follow_up_dedup_guard_after_follow_up_issue_creation() {
    // (#90) Position guard: the new "Follow-up Dedup Guard" term must
    // sit AFTER the (#87) "Follow-up Issue Creation" term and BEFORE
    // the merged "Duplicate-Dispatch Guard" term in CONTEXT.md.
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md must be readable");
    let fic = s
        .find("**Follow-up Issue Creation**:")
        .expect("CONTEXT.md must define 'Follow-up Issue Creation'");
    let dedup = s
        .find("**Follow-up Dedup Guard**:")
        .expect("CONTEXT.md must define 'Follow-up Dedup Guard'");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("CONTEXT.md must define 'Duplicate-Dispatch Guard'");
    assert!(
        fic < dedup && dedup < ddg,
        "'Follow-up Dedup Guard' must appear AFTER 'Follow-up Issue Creation' \
         and BEFORE 'Duplicate-Dispatch Guard' (fic={fic}, dedup={dedup}, ddg={ddg})"
    );
    let term_section = &s[dedup..];
    let avoid_offset = term_section
        .find("_Avoid_:")
        .expect("Follow-up Dedup Guard term must include an `_Avoid_:` clause");
    assert!(
        avoid_offset < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid_offset})"
    );
    let body = &term_section[..avoid_offset];
    // Four anchor strings — the closed-enum classifier name + the
    // three wire output verbs operators see on stdout.
    for needle in ["DedupAction", "create", "reuse", "hold"] {
        assert!(
            body.contains(needle),
            "Follow-up Dedup Guard term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_follow_up_issue_creation_after_follow_up_request_validation() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md must be readable");
    let fic = s
        .find("**Follow-up Issue Creation**:")
        .expect("CONTEXT.md must define 'Follow-up Issue Creation'");
    let prior = s
        .find("**Follow-up Request Validation**:")
        .expect("CONTEXT.md must define 'Follow-up Request Validation'");
    assert!(
        fic > prior,
        "'Follow-up Issue Creation' must appear AFTER 'Follow-up Request Validation'"
    );
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("CONTEXT.md must define 'Duplicate-Dispatch Guard'");
    assert!(
        fic < ddg,
        "'Follow-up Issue Creation' must appear BEFORE 'Duplicate-Dispatch Guard' (fic={fic}, ddg={ddg})"
    );
    let term_section = &s[fic..];
    let avoid_offset = term_section
        .find("_Avoid_:")
        .expect("term must include `_Avoid_:` clause");
    assert!(
        avoid_offset < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid_offset})"
    );
    let body = &term_section[..avoid_offset];
    assert!(body.contains("FollowUpIssueCreator"));
    assert!(body.contains("created_follow_ups"));
    assert!(body.contains("gh issue create"));
    assert!(body.contains("source_index"));
}

#[test]
fn context_defines_follow_up_and_merge_readiness_smoke_after_auto_merge_dry_run() {
    // (#91) Position guard: the new "Follow-up + Merge Readiness Smoke"
    // term must sit AFTER the (#89) "Auto-merge Dry-Run" term and
    // BEFORE the merged "Duplicate-Dispatch Guard" term in CONTEXT.md.
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md must be readable");
    let smoke = s
        .find("**Follow-up + Merge Readiness Smoke**:")
        .expect("CONTEXT.md must define 'Follow-up + Merge Readiness Smoke'");
    let prior = s
        .find("**Auto-merge Dry-Run**:")
        .expect("CONTEXT.md must define 'Auto-merge Dry-Run'");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("CONTEXT.md must define 'Duplicate-Dispatch Guard'");
    assert!(
        smoke > prior,
        "smoke term must appear AFTER 'Auto-merge Dry-Run'"
    );
    assert!(
        smoke < ddg,
        "smoke term must appear BEFORE 'Duplicate-Dispatch Guard'"
    );
    let term_section = &s[smoke..];
    let avoid_offset = term_section
        .find("_Avoid_:")
        .expect("term must include _Avoid_: clause");
    assert!(avoid_offset < 3500, "_Avoid_: within 3500 chars");
    let body = &term_section[..avoid_offset];
    assert!(body.contains("slice91_e2e.sh"));
    assert!(body.contains("OVERMIND_E2E"));
    assert!(
        body.contains("no-default-auto-merge")
            || body.contains("no default auto-merge")
            || body.contains("never merges by default")
    );
    assert!(body.contains("#86") && body.contains("#87"));
}

#[test]
fn adr_0001_phase_2d_ubuntu_hardening_exists_with_closed_decisions() {
    // (#98) ADR-0001 is the first ADR in the repo; it must exist at the
    // canonical path and carry the closed D1..D7 decision rows so that
    // implementation slices #99-#104 have a stable cross-reference.
    let s = std::fs::read_to_string("../../docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md")
        .expect("ADR-0001 must exist at docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md");
    // Status MUST be Accepted before downstream slices reference it.
    assert!(
        s.contains("Status: Accepted"),
        "ADR-0001 must carry `Status: Accepted` once #98 ships; body:\n{s}"
    );
    // Closed decision rows — implementation slices grep these.
    for anchor in [
        "## Context",
        "## Decisions",
        "## Consequences",
        "## Cross-references",
        "D1:",
        "D2:",
        "D3:",
        "D4:",
        "D5:",
        "D6:",
        "D7:",
        // macOS is explicitly out of scope here, not deferred-and-then-creeping.
        "macOS",
        // Warm pool decision must point at #103 for the final disposition.
        "#103",
        // The PRD cross-reference link.
        "2026-05-25-phase-2d-ubuntu-hardening.md",
    ] {
        assert!(
            s.contains(anchor),
            "ADR-0001 must contain {anchor:?}; body:\n{s}"
        );
    }
}

#[test]
fn phase_2d_prd_exists_with_all_ac_sections() {
    // (#98) The Phase 2d PRD is the canonical contract implementation
    // slices #99-#104 reference. Each of the eight AC headings must
    // appear verbatim so slice grep-anchors stay stable.
    let s = std::fs::read_to_string(
        "../../docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    )
    .expect(
        "Phase 2d PRD must exist at \
         docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    );
    // Heading shape — implementation slices grep these.
    for heading in [
        "## §1 Platform Assumptions",
        "## §2 Lane Resource Isolation Baseline",
        "## §3 Disk and Build-Cache Cleanup Policy",
        "## §4 Disk Pressure Dispatch Guard",
        "## §5 Container Startup Measurement",
        "## §6 Warm Pool Feasibility Decision Criteria",
        "## §7 Operator-Visible Failure Modes and Evidence",
        "## §8 Out of Scope",
    ] {
        assert!(
            s.contains(heading),
            "Phase 2d PRD must contain heading {heading:?}; body excerpt:\n{}",
            &s[..s.len().min(800)]
        );
    }
    // Closed contract names locked by #98 for downstream slices.
    for name in [
        "LaneResourceLimits",
        "ResourceLimitFailureEvidence",
        "BuildCacheCleanupReport",
        "DiskPressureGuardEvidence",
        "StartupMeasurementRun",
        // macOS is deliberately out of scope; the PRD must say so.
        "macOS",
        // The warm pool deferral cross-reference to #103.
        "#103",
        // Phase 4 ops features stay deferred — name two anchors.
        "Prometheus",
        "Telegram",
    ] {
        assert!(
            s.contains(name),
            "Phase 2d PRD must contain locked-name anchor {name:?}",
        );
    }
}

#[test]
fn context_defines_phase_2d_ubuntu_hardening_after_follow_up_smoke() {
    // (#98) Position guard: the new "Phase 2d Ubuntu Hardening" term
    // must sit AFTER the (#91) "Follow-up + Merge Readiness Smoke"
    // term and BEFORE the merged "Duplicate-Dispatch Guard" tail
    // anchor in CONTEXT.md.
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md must be readable");
    let new_term = s
        .find("**Phase 2d Ubuntu Hardening**:")
        .expect("CONTEXT.md must define 'Phase 2d Ubuntu Hardening'");
    let prior = s
        .find("**Follow-up + Merge Readiness Smoke**:")
        .expect("CONTEXT.md must define 'Follow-up + Merge Readiness Smoke'");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("CONTEXT.md must define 'Duplicate-Dispatch Guard'");
    assert!(
        new_term > prior,
        "'Phase 2d Ubuntu Hardening' must appear AFTER \
         'Follow-up + Merge Readiness Smoke' (new={new_term} prior={prior})"
    );
    assert!(
        new_term < ddg,
        "'Phase 2d Ubuntu Hardening' must appear BEFORE \
         'Duplicate-Dispatch Guard' (new={new_term} ddg={ddg})"
    );
    let term_section = &s[new_term..];
    let avoid_offset = term_section
        .find("_Avoid_:")
        .expect("term must include an `_Avoid_:` clause in house style");
    assert!(
        avoid_offset < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid_offset})"
    );
    let body = &term_section[..avoid_offset];
    for needle in [
        "Ubuntu 24.04",
        "LaneResourceLimits",
        "BuildCacheCleanupReport",
        "DiskPressureGuardEvidence",
        "StartupMeasurementRun",
        "ADR-0001",
        // Out-of-scope reminder so the term itself reinforces D1+D7.
        "macOS",
        // Cross-references to the slice issues.
        "#99",
        "#100",
        "#101",
        "#102",
        "#103",
        "#104",
    ] {
        assert!(
            body.contains(needle),
            "'Phase 2d Ubuntu Hardening' term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn brainstorming_phase_2d_drops_macos_bullet_and_links_prd() {
    // (#98) The original Brainstorming Phase 2d bullet listed
    // "macOS 부트스트랩 분기" — that contradicts the parent issue #44 and
    // the #98 ADR-0001 D1 decision. #98 corrects it.
    let s = std::fs::read_to_string("../../Brainstorming.md")
        .expect("Brainstorming.md must be readable");
    let start = s
        .find("**2d — Hardening + macOS (1주)**")
        .or_else(|| s.find("**2d — Hardening"))
        .or_else(|| s.find("**2d — Ubuntu Hardening"))
        .expect("Phase 2d sub-heading must exist in Brainstorming.md");
    // The next "**" prefix or "###" heading terminates the section.
    let rest = &s[start..];
    let end_offset = rest[3..]
        .find("\n### ")
        .map(|i| i + 3)
        .or_else(|| rest[3..].find("\n**").map(|i| i + 3))
        .unwrap_or(rest.len());
    let section = &rest[..end_offset];
    // macOS bootstrap bullet must be GONE.
    assert!(
        !section.contains("macOS 부트스트랩"),
        "Brainstorming Phase 2d section must not mention macOS bootstrap \
         (D1 of ADR-0001 is Ubuntu-only); section:\n{section}"
    );
    // The PRD cross-reference must be PRESENT.
    assert!(
        section.contains("2026-05-25-phase-2d-ubuntu-hardening.md"),
        "Brainstorming Phase 2d section must link the new PRD; \
         section:\n{section}"
    );
    // ADR-0001 cross-reference must be PRESENT.
    assert!(
        section.contains("ADR-0001"),
        "Brainstorming Phase 2d section must link ADR-0001; section:\n{section}"
    );
}

#[test]
fn phase_2d_prd_section_2_names_99_module_symbols() {
    // (#99) The Phase 2d PRD §2 names the closed contract shapes that
    // the #99 implementation slice must export. This guard pins the
    // module-symbol cross-reference so a future doc edit does not
    // silently rename a public symbol.
    let s = std::fs::read_to_string(
        "../../docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    )
    .expect("Phase 2d PRD must be readable");
    let start = s
        .find("## §2 Lane Resource Isolation Baseline")
        .expect("PRD §2 heading must exist");
    let rest = &s[start..];
    let end_offset = rest[1..]
        .find("\n## §")
        .map(|i| i + 1)
        .unwrap_or(rest.len());
    let section = &rest[..end_offset];
    for anchor in [
        "LaneResourceLimits",
        "ResourceLimitFailureEvidence",
        "LimitKind",
        "cpu_quota_us",
        "cpu_period_us",
        "memory_bytes",
        "pids_max",
        "tmpfs_size_bytes",
        "tmpfs_mount",
    ] {
        assert!(
            section.contains(anchor),
            "PRD §2 must name {anchor:?}; section:\n{section}"
        );
    }
}

#[test]
fn phase_2d_prd_section_3_names_100_module_symbols() {
    let s = std::fs::read_to_string(
        "../../docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    )
    .expect("PRD readable");
    let start = s
        .find("## §3 Disk and Build-Cache Cleanup Policy")
        .expect("PRD §3 heading must exist");
    let rest = &s[start..];
    let end_offset = rest[1..]
        .find("\n## §")
        .map(|i| i + 1)
        .unwrap_or(rest.len());
    let section = &rest[..end_offset];
    for anchor in [
        "BuildCacheCleanupReport",
        "CleanupMode",
        "DryRun",
        "Apply",
        "scratch_max_age_secs",
        "cargo_target_max_bytes",
        "docker_max_bytes",
        "FakeFilesystem",
        "protected_paths",
    ] {
        assert!(
            section.contains(anchor),
            "PRD §3 must name {anchor:?}; section:\n{section}"
        );
    }
}

#[test]
fn phase_2d_prd_section_4_names_101_module_symbols() {
    let s = std::fs::read_to_string(
        "../../docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    )
    .expect("PRD readable");
    let start = s
        .find("## §4 Disk Pressure Dispatch Guard")
        .expect("PRD §4 heading must exist");
    let rest = &s[start..];
    let end_offset = rest[1..]
        .find("\n## §")
        .map(|i| i + 1)
        .unwrap_or(rest.len());
    let section = &rest[..end_offset];
    for anchor in [
        "DiskPressureGuardEvidence",
        "DispatchDecision",
        "Allow",
        "HoldAfterCleanup",
        "HoldNoCleanup",
        "threshold_bytes_free",
        "observed_bytes_free",
        "cleanup_outcome",
    ] {
        assert!(
            section.contains(anchor),
            "PRD §4 must name {anchor:?}; section:\n{section}"
        );
    }
}

#[test]
fn phase_2d_prd_section_5_names_102_module_symbols() {
    let s = std::fs::read_to_string(
        "../../docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md",
    )
    .expect("PRD readable");
    let start = s
        .find("## §5 Container Startup Measurement")
        .expect("PRD §5 heading must exist");
    let rest = &s[start..];
    let end_offset = rest[1..]
        .find("\n## §")
        .map(|i| i + 1)
        .unwrap_or(rest.len());
    let section = &rest[..end_offset];
    for anchor in [
        "StartupMeasurementRun",
        "MeasurementSummary",
        "MeasurementKind",
        "Cold",
        "Warm",
        "sample_count",
        "cold_p50_ms",
        "warm_p50_ms",
        "delta_p50_ms",
        "OVERMIND_STARTUP_MEASURE",
    ] {
        assert!(
            section.contains(anchor),
            "PRD §5 must name {anchor:?}; section:\n{section}"
        );
    }
}

#[test]
fn adr_0001_includes_103_warm_pool_addendum() {
    let s = std::fs::read_to_string("../../docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md")
        .expect("ADR-0001 must be readable");
    assert!(
        s.contains("## Warm Pool Decision Addendum (Issue #103)"),
        "ADR-0001 must carry #103's addendum heading; body:\n{s}"
    );
    for anchor in [
        // The chosen disposition; one of three closed dispositions in PRD §6.
        "Disposition: defer-to-phase-4",
        // Criteria evaluation cross-reference to ADR D6 numerical bars.
        "Criteria evaluation",
        "cold P50",
        "warm path",
        // The #102 measurement substrate the decision depends on.
        "Measurement substrate",
        "#102",
        "StartupMeasurementRun",
        // Phase 2d non-implementation re-assertion (AC4).
        "Phase 2d non-implementation",
        "no productionized warm pool",
    ] {
        assert!(
            s.contains(anchor),
            "ADR-0001 #103 addendum must mention {anchor:?}; body:\n{s}"
        );
    }
}

#[test]
fn context_defines_phase_2d_hardening_acceptance_smoke_after_phase_2d_term() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**Phase 2d Ubuntu Hardening**:")
        .expect("Phase 2d Ubuntu Hardening term must exist");
    let new_term = s
        .find("**Phase 2d Ubuntu Hardening Acceptance Smoke**:")
        .expect("Phase 2d Hardening Acceptance Smoke term must exist");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("Duplicate-Dispatch Guard term must exist");
    assert!(
        prior < new_term && new_term < ddg,
        "ordering: prior={prior} new={new_term} ddg={ddg}"
    );
    let section = &s[new_term..];
    let avoid = section.find("_Avoid_:").expect("term carries _Avoid_:");
    assert!(
        avoid < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid})"
    );
    let body = &section[..avoid];
    for needle in [
        "phase_2d_hardening_acceptance",
        "slice104_e2e.sh",
        "OVERMIND_E2E",
        "#99",
        "#100",
        "#101",
        "#102",
        "FakeFilesystem",
        "FakeDocker",
        "FakeDiskFreeSpace",
        "FakeStartupRunner",
        "macOS",
        "Prometheus",
        "Telegram",
    ] {
        assert!(
            body.contains(needle),
            "term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_cluster_skill_bundle_manifest_after_phase_2d_hardening_acceptance_smoke() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**Phase 2d Ubuntu Hardening Acceptance Smoke**:")
        .expect("Phase 2d Ubuntu Hardening Acceptance Smoke term must exist");
    let new_term = s
        .find("**Cluster Skill Bundle Manifest**:")
        .expect("Cluster Skill Bundle Manifest term must exist");
    let tail_anchor = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("Duplicate-Dispatch Guard term must exist");
    assert!(
        prior < new_term && new_term < tail_anchor,
        "ordering: prior={prior} new={new_term} tail_anchor={tail_anchor}"
    );
    let section = &s[new_term..];
    let avoid = section.find("_Avoid_:").expect("term carries _Avoid_:");
    assert!(
        avoid < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid})"
    );
    let body = &section[..avoid];
    for needle in [
        "BundleValidationFailure",
        "BundleHash",
        "compute_bundle_hash_pure",
        "OutputFamily",
        "CompatibleRunner",
        "IssueDependencyGraphV1",
        "sha256:<hex64>",
    ] {
        assert!(
            body.contains(needle),
            "term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_required_output_families_section_after_cluster_skill_bundle_manifest() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**Cluster Skill Bundle Manifest**:")
        .expect("Cluster Skill Bundle Manifest term must exist");
    let new_term = s
        .find("**Required Output Families Section**:")
        .expect("Required Output Families Section term must exist");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("Duplicate-Dispatch Guard term must exist");
    assert!(
        prior < new_term && new_term < ddg,
        "ordering: prior={prior} new={new_term} ddg={ddg}"
    );
    let section = &s[new_term..];
    let avoid = section.find("_Avoid_:").expect("term carries _Avoid_:");
    assert!(
        avoid < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid})"
    );
    let body = &section[..avoid];
    for needle in [
        "## Required Output Families",
        "classify_issue_body",
        "GraphProducingClassification::Ordinary",
        "GraphProducingClassification::GraphProducing",
        "RequiredOutputFamiliesParseError",
        "OutputFamily::as_wire_str",
        "labels",
        "comments",
    ] {
        assert!(
            body.contains(needle),
            "term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_claim_time_bundle_pin_after_required_output_families_section() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**Required Output Families Section**:")
        .expect("Required Output Families Section term must exist");
    let new_term = s
        .find("**Claim-Time Bundle Pin**:")
        .expect("Claim-Time Bundle Pin term must exist");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("Duplicate-Dispatch Guard term must exist");
    assert!(
        prior < new_term && new_term < ddg,
        "ordering: prior={prior} new={new_term} ddg={ddg}"
    );
    let section = &s[new_term..];
    let avoid = section.find("_Avoid_:").expect("term carries _Avoid_:");
    assert!(
        avoid < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid})"
    );
    let body = &section[..avoid];
    for needle in [
        "cluster_skill_bundle_pins",
        "BundlePinRecord",
        "SkillBundleArtifact",
        ".overmind/skill-bundle.json",
        "manifest_bundle_name",
        "manifest_version",
        "manifest_contract_version",
        "ordinary implementation jobs",
        "no row",
    ] {
        assert!(
            body.contains(needle),
            "term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_cluster_skill_bundle_mount_after_claim_time_bundle_pin() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**Claim-Time Bundle Pin**:")
        .expect("Claim-Time Bundle Pin term must exist");
    let new_term = s
        .find("**Cluster Skill Bundle Mount**:")
        .expect("Cluster Skill Bundle Mount term must exist");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("Duplicate-Dispatch Guard term must exist");
    assert!(
        prior < new_term && new_term < ddg,
        "ordering: prior={prior} new={new_term} ddg={ddg}"
    );
    let section = &s[new_term..];
    let avoid = section.find("_Avoid_:").expect("term carries _Avoid_:");
    assert!(
        avoid < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid})"
    );
    let body = &section[..avoid];
    for needle in [
        "/overmind/skill-bundle",
        "skill-bundles/sha256",
        "read-only",
        "current",
        "ordinary implementation jobs",
        "HostConfig",
    ] {
        assert!(
            body.contains(needle),
            "term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_invalid_skill_bundle_reason_code_after_cluster_skill_bundle_mount() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**Cluster Skill Bundle Mount**:")
        .expect("Cluster Skill Bundle Mount term must exist");
    let new_term = s
        .find("**invalid_skill_bundle Reason Code**:")
        .expect("invalid_skill_bundle Reason Code term must exist");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("Duplicate-Dispatch Guard term must exist");
    assert!(
        prior < new_term && new_term < ddg,
        "ordering: prior={prior} new={new_term} ddg={ddg}"
    );
    let section = &s[new_term..];
    let avoid = section.find("_Avoid_:").expect("term carries _Avoid_:");
    assert!(
        avoid < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid})"
    );
    let body = &section[..avoid];
    for needle in [
        "evaluate_skill_bundle_preflight",
        "GraphProducingClassification",
        "ValidatedBundle",
        "BundleValidationFailure",
        "operator-facing detail",
        "before agent execution",
        "ordinary implementation jobs",
    ] {
        assert!(
            body.to_lowercase().contains(&needle.to_lowercase()),
            "term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_cluster_skill_bundle_attestation_after_invalid_skill_bundle_reason_code() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**invalid_skill_bundle Reason Code**:")
        .expect("invalid_skill_bundle Reason Code term must exist");
    let new_term = s
        .find("**Cluster Skill Bundle Attestation**:")
        .expect("Cluster Skill Bundle Attestation term must exist");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("Duplicate-Dispatch Guard term must exist");
    assert!(
        prior < new_term && new_term < ddg,
        "ordering: prior={prior} new={new_term} ddg={ddg}"
    );
    let section = &s[new_term..];
    let avoid = section.find("_Avoid_:").expect("term carries _Avoid_:");
    assert!(
        avoid < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid})"
    );
    let body = &section[..avoid];
    for needle in [
        "skill-bundle sha256:",
        "output-family:",
        "entrypoint:",
        "Bundle: sha256:",
        "### Cluster Skill Bundle Attestation",
        "attestation_for_pin",
        ".overmind/skill-bundle.json",
        "ordinary implementation jobs",
    ] {
        assert!(
            body.contains(needle),
            "term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn context_defines_phase_2e_slice_1_acceptance_smoke_after_cluster_skill_bundle_attestation() {
    let s = std::fs::read_to_string("../../CONTEXT.md").expect("CONTEXT.md readable");
    let prior = s
        .find("**Cluster Skill Bundle Attestation**:")
        .expect("Cluster Skill Bundle Attestation term must exist");
    let new_term = s
        .find("**Phase 2e Slice 1 Cluster Skill Bundle Acceptance Smoke**:")
        .expect("Phase 2e Slice 1 Cluster Skill Bundle Acceptance Smoke term must exist");
    let ddg = s
        .find("**Duplicate-Dispatch Guard**:")
        .expect("Duplicate-Dispatch Guard term must exist");
    assert!(
        prior < new_term && new_term < ddg,
        "ordering: prior={prior} new={new_term} ddg={ddg}"
    );
    let section = &s[new_term..];
    let avoid = section.find("_Avoid_:").expect("term carries _Avoid_:");
    assert!(
        avoid < 3500,
        "_Avoid_: clause within 3500 chars (was {avoid})"
    );
    let body = &section[..avoid];
    for needle in [
        "phase_2e_slice_1_acceptance",
        "slice122_e2e.sh",
        "OVERMIND_E2E",
        "FakeBundleFilesystem",
        "FakeBundlePinArtifactWriter",
        "ac1_graph_producing_with_valid_bundle_allows_dispatch_and_emits_attestation",
        "ac5_publish_after_claim_does_not_mutate_running_jobs_pin_or_attestation",
        "composite_full_pipeline_graph_producing_issue_runs_attests_and_isolates",
    ] {
        assert!(
            body.contains(needle),
            "term must mention {needle:?}; body:\n{body}"
        );
    }
}

#[test]
fn adr_0001_includes_phase_2e_slice_1_closing_addendum() {
    let s = std::fs::read_to_string("../../docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md")
        .expect("ADR-0001 readable");
    assert!(s.contains("## Phase 2e Slice 1 — End-to-End Smoke (Issue #122) Addendum"));
    assert!(s.contains("Phase 2e Slice 1 (Cluster Skill Bundle + Attestation) is complete"));
}
