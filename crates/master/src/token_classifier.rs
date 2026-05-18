//! Phase 2b (#60) provider-neutral token-exhaustion classifier + the
//! pure cooldown-duration resolution.
//!
//! PURE leaf module: NO I/O, no sqlite, no tokio, no provider calls. It
//! depends only on `crate::accounts::{sanitize_detail, is_credential_like}`
//! for the sanitized operator summary. Classifier results are a SEPARATE
//! vocabulary from operator-visible Workpad `ReasonCode`s (#60 adds no
//! new ReasonCode / WorkpadState).

// No serde derive on these closed enums: #60 persists them via `as_str()`
// only (the authoritative wire vocabulary, e.g. `none`). A serde
// `rename_all="snake_case"` would make `NoneSource` serialize as
// `"none_source"`, silently diverging from `as_str()=="none"` (MINOR-1).

macro_rules! closed_enum {
    ($name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(&self) -> &'static str { match self { $($name::$variant => $s),+ } }
            pub fn parse(s: &str) -> Option<$name> {
                $name::ALL.iter().copied().find(|v| v.as_str() == s)
            }
        }
    };
}

closed_enum!(ClassifierReason {
    RateLimited => "rate_limited",
    QuotaExhausted => "quota_exhausted",
    CreditExhausted => "credit_exhausted",
    ConcurrencyLimited => "concurrency_limited",
    ProviderUnavailable => "provider_unavailable",
    Unknown => "unknown",
});

closed_enum!(Confidence {
    High => "high",
    Medium => "medium",
    Low => "low",
});

closed_enum!(ClassificationSource {
    StructuredCode => "structured_code",
    HttpStatus => "http_status",
    Header => "header",
    ResetHint => "reset_hint",
    FallbackPattern => "fallback_pattern",
    NoneSource => "none",
});

closed_enum!(NonExhaustionCause {
    TestFailure => "test_failure",
    CompileFailure => "compile_failure",
    GithubApiFailure => "github_api_failure",
    RunnerFailure => "runner_failure",
    MissingAuth => "missing_auth",
    Timeout => "timeout",
    MalformedResponse => "malformed_response",
    ModelUnavailable => "model_unavailable",
    Other => "other",
});

#[cfg(test)]
mod token_classifier_tests {
    use super::*;

    #[test]
    fn closed_sets_pinned() {
        assert_eq!(ClassifierReason::ALL.len(), 6);
        assert_eq!(Confidence::ALL.len(), 3);
        assert_eq!(ClassificationSource::ALL.len(), 6);
        assert_eq!(NonExhaustionCause::ALL.len(), 9);
        for r in ClassifierReason::ALL {
            assert_eq!(ClassifierReason::parse(r.as_str()), Some(*r));
        }
        for c in Confidence::ALL {
            assert_eq!(Confidence::parse(c.as_str()), Some(*c));
        }
        for s in ClassificationSource::ALL {
            assert_eq!(ClassificationSource::parse(s.as_str()), Some(*s));
        }
        for n in NonExhaustionCause::ALL {
            assert_eq!(NonExhaustionCause::parse(n.as_str()), Some(*n));
        }
        assert_eq!(ClassifierReason::parse("nope"), None);
    }
}
