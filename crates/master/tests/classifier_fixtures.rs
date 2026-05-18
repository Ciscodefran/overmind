//! Issue 60 (AC2/AC3) — realistic provider fixtures prove parse-first,
//! fallback-second, ambiguous-hold, and the 8 non-exhaustion causes,
//! with NO live provider calls.

use overmind::token_classifier::{
    classify_token_exhaustion, Classification, ClassifierInput, NonExhaustionCause,
};

fn fixture(name: &str) -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/cooldown_fixtures")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {p:?}: {e}"))
}

fn input_from(provider: &str, body: &str) -> ClassifierInput {
    // Derive a realistic structured signal only when the fixture itself
    // carries one (the 429 fixture). Everything else is pure text.
    let http_status = if body.contains("429") {
        Some(429)
    } else {
        None
    };
    let retry_after = body
        .lines()
        .find_map(|l| {
            l.strip_prefix("retry-after: ")
                .map(|v| v.trim().parse().ok())
        })
        .flatten();
    ClassifierInput {
        provider: provider.into(),
        structured_code: None,
        http_status,
        retry_after_seconds: retry_after,
        reset_at_rfc3339: None,
        headers: match retry_after {
            Some(v) => vec![("retry-after".into(), v.to_string())],
            None => vec![],
        },
        stdout_tail: String::new(),
        stderr_tail: body.into(),
        nonzero_exit: true,
    }
}

#[test]
fn parse_first_claude_429() {
    let c = classify_token_exhaustion(&input_from("claude", &fixture("claude_429_ratelimit.txt")));
    assert!(
        matches!(c, Classification::ExhaustedParsed { .. }),
        "got {c:?}"
    );
}

#[test]
fn fallback_second_codex_quota() {
    let c = classify_token_exhaustion(&input_from("codex", &fixture("codex_quota_fallback.txt")));
    assert!(
        matches!(c, Classification::ExhaustedFallback { .. }),
        "got {c:?}"
    );
}

#[test]
fn ambiguous_hold_gemini() {
    let c = classify_token_exhaustion(&input_from("gemini", &fixture("gemini_ambiguous.txt")));
    assert!(
        matches!(c, Classification::AmbiguousProviderFailure { .. }),
        "got {c:?}"
    );
}

#[test]
fn the_eight_non_exhaustion_causes_never_cooldown() {
    let cases = [
        (
            "non_exhaustion_test_failure.txt",
            NonExhaustionCause::TestFailure,
        ),
        (
            "non_exhaustion_compile_failure.txt",
            NonExhaustionCause::CompileFailure,
        ),
        (
            "non_exhaustion_github_api.txt",
            NonExhaustionCause::GithubApiFailure,
        ),
        (
            "non_exhaustion_runner_failure.txt",
            NonExhaustionCause::RunnerFailure,
        ),
        (
            "non_exhaustion_missing_auth.txt",
            NonExhaustionCause::MissingAuth,
        ),
        ("non_exhaustion_timeout.txt", NonExhaustionCause::Timeout),
        (
            "non_exhaustion_malformed.txt",
            NonExhaustionCause::MalformedResponse,
        ),
        (
            "non_exhaustion_model_unavailable.txt",
            NonExhaustionCause::ModelUnavailable,
        ),
    ];
    for (f, want) in cases {
        let c = classify_token_exhaustion(&input_from("claude", &fixture(f)));
        match c {
            Classification::NotExhaustion { cause } => {
                assert_eq!(cause, want, "fixture {f}");
                assert!(!Classification::NotExhaustion { cause }.may_auto_cooldown());
            }
            other => panic!("fixture {f}: expected NotExhaustion({want:?}), got {other:?}"),
        }
    }
}
