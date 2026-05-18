//! Phase 2b (#60) provider-neutral token-exhaustion classifier + the
//! pure cooldown-duration resolution.
//!
//! PURE leaf module: NO I/O, no sqlite, no tokio, no provider calls. It
//! depends only on `crate::accounts::sanitize_detail` (which reaches
//! `is_credential_like` transitively) for the sanitized operator summary.
//! Classifier results are a SEPARATE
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifierInput {
    pub provider: String,
    pub structured_code: Option<String>,
    pub http_status: Option<u16>,
    pub retry_after_seconds: Option<u64>,
    pub reset_at_rfc3339: Option<String>,
    pub headers: Vec<(String, String)>,
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub nonzero_exit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetHint {
    pub retry_after_seconds: Option<u64>,
    pub reset_at_rfc3339: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Classification {
    ExhaustedParsed {
        reason: ClassifierReason,
        confidence: Confidence,
        source: ClassificationSource,
        reset_hint: Option<ResetHint>,
    },
    ExhaustedFallback {
        reason: ClassifierReason,
        confidence: Confidence,
        source: ClassificationSource,
    },
    AmbiguousProviderFailure {
        reason: ClassifierReason,
        source: ClassificationSource,
    },
    NotExhaustion {
        cause: NonExhaustionCause,
    },
}

impl Classification {
    /// Only these two may create an automatic cooldown (#60 design).
    pub fn may_auto_cooldown(&self) -> bool {
        matches!(
            self,
            Classification::ExhaustedParsed { .. } | Classification::ExhaustedFallback { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CooldownPolicy {
    pub default_seconds: u64,
    pub min_seconds: u64,
    pub max_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCooldown {
    pub cooldown_until_rfc3339: String,
    pub clamp_evidence: Option<String>,
}

// Conservative, high-precision fallback exhaustion phrases. Deliberately
// small — a miss becomes AmbiguousProviderFailure (operator review),
// never a false NotExhaustion or a false cooldown.
const EXHAUSTION_FALLBACK: &[(&str, ClassifierReason)] = &[
    (
        "exceeded your current quota",
        ClassifierReason::QuotaExhausted,
    ),
    ("quota exceeded", ClassifierReason::QuotaExhausted),
    ("insufficient credit", ClassifierReason::CreditExhausted),
    ("billing hard limit", ClassifierReason::CreditExhausted),
    ("rate limit exceeded", ClassifierReason::RateLimited),
    ("too many requests", ClassifierReason::RateLimited),
    ("overloaded_error", ClassifierReason::ProviderUnavailable),
];

// High-precision non-exhaustion markers (AC3). Checked FIRST so an
// ordinary failure is never mistaken for exhaustion.
const NON_EXHAUSTION: &[(&str, NonExhaustionCause)] = &[
    ("test result: failed", NonExhaustionCause::TestFailure),
    ("test failed", NonExhaustionCause::TestFailure),
    ("error[e", NonExhaustionCause::CompileFailure),
    ("could not compile", NonExhaustionCause::CompileFailure),
    (
        "could not resolve to a repository",
        NonExhaustionCause::GithubApiFailure,
    ),
    ("gh: ", NonExhaustionCause::GithubApiFailure),
    (
        "oci runtime create failed",
        NonExhaustionCause::RunnerFailure,
    ),
    (
        "error response from daemon",
        NonExhaustionCause::RunnerFailure,
    ),
    ("not logged in", NonExhaustionCause::MissingAuth),
    ("missing anthropic_api_key", NonExhaustionCause::MissingAuth),
    ("timed out", NonExhaustionCause::Timeout),
    ("deadline exceeded", NonExhaustionCause::Timeout),
    (
        "unexpected end of json",
        NonExhaustionCause::MalformedResponse,
    ),
    ("invalid json", NonExhaustionCause::MalformedResponse),
    (
        "is unavailable or does not exist",
        NonExhaustionCause::ModelUnavailable,
    ),
    ("model not found", NonExhaustionCause::ModelUnavailable),
];

fn hay(i: &ClassifierInput) -> String {
    format!("{}\n{}", i.stdout_tail, i.stderr_tail).to_ascii_lowercase()
}

fn reset_hint_of(i: &ClassifierInput) -> Option<ResetHint> {
    if i.retry_after_seconds.is_some() || i.reset_at_rfc3339.is_some() {
        Some(ResetHint {
            retry_after_seconds: i.retry_after_seconds,
            reset_at_rfc3339: i.reset_at_rfc3339.clone(),
        })
    } else {
        None
    }
}

pub fn classify_token_exhaustion(i: &ClassifierInput) -> Classification {
    let h = hay(i);
    // (1) known non-exhaustion FIRST (AC3) — never cooldown these.
    for (m, cause) in NON_EXHAUSTION {
        if h.contains(m) {
            return Classification::NotExhaustion { cause: *cause };
        }
    }
    // (2) structured exhaustion: provider code / 429 / rate-limit header
    //     / explicit reset hint -> ExhaustedParsed.
    let has_rl_header = i
        .headers
        .iter()
        .any(|(k, _)| k == "retry-after" || k == "x-ratelimit-remaining" || k == "ratelimit-reset");
    let structured = i.structured_code.as_deref().map(|c| {
        let cl = c.to_ascii_lowercase();
        if cl.contains("rate") {
            ClassifierReason::RateLimited
        } else if cl.contains("quota") {
            ClassifierReason::QuotaExhausted
        } else if cl.contains("credit") || cl.contains("billing") {
            ClassifierReason::CreditExhausted
        } else if cl.contains("overloaded") || cl.contains("unavailable") {
            ClassifierReason::ProviderUnavailable
        } else {
            ClassifierReason::Unknown
        }
    });
    if let Some(reason) = structured {
        if reason != ClassifierReason::Unknown {
            return Classification::ExhaustedParsed {
                reason,
                confidence: Confidence::High,
                source: ClassificationSource::StructuredCode,
                reset_hint: reset_hint_of(i),
            };
        }
    }
    if i.http_status == Some(429) || has_rl_header {
        return Classification::ExhaustedParsed {
            reason: ClassifierReason::RateLimited,
            confidence: Confidence::High,
            source: if i.http_status == Some(429) {
                ClassificationSource::HttpStatus
            } else {
                ClassificationSource::Header
            },
            reset_hint: reset_hint_of(i),
        };
    }
    if reset_hint_of(i).is_some() {
        return Classification::ExhaustedParsed {
            reason: ClassifierReason::RateLimited,
            confidence: Confidence::Medium,
            source: ClassificationSource::ResetHint,
            reset_hint: reset_hint_of(i),
        };
    }
    // (3) conservative fallback patterns -> ExhaustedFallback.
    for (m, reason) in EXHAUSTION_FALLBACK {
        if h.contains(m) {
            return Classification::ExhaustedFallback {
                reason: *reason,
                confidence: Confidence::Medium,
                source: ClassificationSource::FallbackPattern,
            };
        }
    }
    // (4) provider-side but unrecognized -> ambiguous hold (NO cooldown).
    if i.nonzero_exit {
        return Classification::AmbiguousProviderFailure {
            reason: ClassifierReason::Unknown,
            source: ClassificationSource::NoneSource,
        };
    }
    // (5) nothing failure-like -> not exhaustion.
    Classification::NotExhaustion {
        cause: NonExhaustionCause::Other,
    }
}

fn parse_rfc3339_to_epoch(s: &str) -> Option<i64> {
    // Minimal: rely on chrono (already a workspace dep via protocol.rs).
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.timestamp())
}

fn epoch_to_rfc3339(epoch: i64) -> String {
    // SecondsFormat::Millis to match `protocol::now_rfc3339()` and every
    // peer timestamp in the codebase, so a raw SQLite string compare of
    // `cooldown_until` vs `now` is byte-correct (MAJOR-2; the
    // `mark_stale` strftime precedent's intent, kept format-consistent).
    chrono::DateTime::<chrono::Utc>::from_timestamp(epoch, 0)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

pub fn resolve_cooldown_until(
    c: &Classification,
    policy: &CooldownPolicy,
    now_rfc3339: &str,
) -> Result<ResolvedCooldown, String> {
    let now = parse_rfc3339_to_epoch(now_rfc3339)
        .ok_or_else(|| format!("bad now timestamp {now_rfc3339:?}"))?;
    let reset_hint = match c {
        Classification::ExhaustedParsed { reset_hint, .. } => reset_hint.clone(),
        _ => None,
    };
    let (hinted_secs, raw_desc): (Option<u64>, Option<String>) = match &reset_hint {
        Some(ResetHint {
            retry_after_seconds: Some(s),
            ..
        }) => {
            // NOTE: no '=' in this string — `accounts::is_credential_like`
            // flags any '=' and `sanitize_detail` would redact the whole
            // clamp evidence to "[redacted]" (MAJOR-1). Use a space.
            (Some(*s), Some(format!("retry_after {s}s")))
        }
        Some(ResetHint {
            reset_at_rfc3339: Some(ts),
            ..
        }) => {
            let secs = parse_rfc3339_to_epoch(ts)
                .map(|e| (e - now).max(0) as u64)
                .ok_or_else(|| format!("bad reset_at {ts:?}"))?;
            // `ts` is the only externally-influenced component. Sanitize
            // ONLY that token (short → the blob heuristic won't false-
            // positive; a real secret-shaped token → "[redacted]" for
            // that token only). The rest is master-authored.
            let safe_ts = crate::accounts::sanitize_detail(Some(ts))
                .unwrap_or_else(|| "[redacted]".to_string());
            (Some(secs), Some(format!("reset_at {safe_ts}")))
        }
        _ => (None, None),
    };
    let chosen = hinted_secs.unwrap_or(policy.default_seconds);
    let clamped = chosen.clamp(policy.min_seconds, policy.max_seconds);
    // The clamp evidence is MASTER-AUTHORED structured text built only
    // from a fixed phrase + integers + the already-sanitized `raw_desc`
    // — it cannot contain a credential. It is deliberately NOT re-run
    // through `sanitize_detail`: that sanitizer's >=32-char entropy-blob
    // rule (on the whitespace-collapsed value) would FALSELY redact this
    // long human sentence to "[redacted]", hollowing AC5's audit
    // evidence (the deeper MAJOR-1 root cause — sanitize_detail is for
    // short UNTRUSTED input, not master-composed structured strings).
    let clamp_evidence = if clamped != chosen {
        Some(format!(
            "provider hint {} ({}s) clamped to {}s by min {} max {}",
            raw_desc.as_deref().unwrap_or("none"),
            chosen,
            clamped,
            policy.min_seconds,
            policy.max_seconds
        ))
    } else {
        None
    };
    Ok(ResolvedCooldown {
        cooldown_until_rfc3339: epoch_to_rfc3339(now + clamped as i64),
        clamp_evidence,
    })
}

/// Input record for `StateStore::record_cooldown` (plain data, no I/O).
/// The caller projects a `Classification` + account info into this struct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CooldownRecordInput {
    pub account_id: String,
    pub provider: String,
    /// `ClassifierReason::as_str()` output
    pub classifier_reason: String,
    /// `Confidence::as_str()` output
    pub confidence: String,
    /// `ClassificationSource::as_str()` output
    pub source: String,
    pub stage_attempt_id: Option<String>,
    pub cooldown_started_at: String,
    pub cooldown_until: String,
    /// Sanitized clamp evidence from `resolve_cooldown_until`, if any.
    pub clamp_evidence: Option<String>,
}

/// Outcome of `StateStore::clear_cooldown` (closed, idempotent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CooldownClearOutcome {
    Cleared,
    NoActiveCooldown,
}

/// A lazily-resolved active cooldown (read view; sanitized fields only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveCooldown {
    pub cooldown_id: String,
    pub account_id: String,    // internal — NEVER rendered to operator
    pub account_alias: String, // sanitized display snapshot
    pub account_group: String, // sanitized display snapshot
    pub provider: String,
    pub classifier_reason: String,
    pub confidence: String,
    pub cooldown_until: String,
    pub raw_evidence_ref: Option<String>,
}

/// Operator-visible one-liner: alias/group/reason/confidence/until +
/// the restricted-evidence REF id only. Omits raw errors, credential
/// refs, billing, emails, and the raw internal account_id (D8/AC7).
pub fn sanitize_cooldown_summary(a: &ActiveCooldown) -> String {
    let alias = crate::accounts::sanitize_detail(Some(&a.account_alias))
        .unwrap_or_else(|| "[redacted]".into());
    let group = crate::accounts::sanitize_detail(Some(&a.account_group))
        .unwrap_or_else(|| "[redacted]".into());
    format!(
        "account {alias} (group {group}) cooling down: {} ({}) until {} [evidence:{}]",
        a.classifier_reason,
        a.confidence,
        a.cooldown_until,
        a.raw_evidence_ref.as_deref().unwrap_or("none")
    )
}

/// Bound + control-strip MASTER-AUTHORED audit text (closed-enum reasons +
/// the master-composed clamp evidence from `resolve_cooldown_until`). It is
/// NOT run through `accounts::sanitize_detail`'s credential/entropy-blob
/// redaction because no raw provider evidence ever reaches an audit `detail`
/// (raw evidence goes ONLY to the restricted 0600 file — D8/D9); the only
/// inputs here are closed-enum `as_str()` values and the master-composed
/// clamp string from `resolve_cooldown_until`. Same rationale as
/// `resolve_cooldown_until`'s no-sanitize note: `sanitize_detail`'s ≥32-char
/// entropy-blob rule would falsely redact long master-authored sentences to
/// `"[redacted]"`, hollowing AC5's audit evidence.
pub fn bounded_master_detail(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let t = cleaned.trim();
    t.chars().take(256).collect()
}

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

    fn base(provider: &str) -> ClassifierInput {
        ClassifierInput {
            provider: provider.into(),
            structured_code: None,
            http_status: None,
            retry_after_seconds: None,
            reset_at_rfc3339: None,
            headers: vec![],
            stdout_tail: String::new(),
            stderr_tail: String::new(),
            nonzero_exit: true,
        }
    }

    #[test]
    fn parse_first_structured_rate_limit() {
        let mut i = base("claude");
        i.http_status = Some(429);
        i.headers = vec![("retry-after".into(), "120".into())];
        i.retry_after_seconds = Some(120);
        match classify_token_exhaustion(&i) {
            Classification::ExhaustedParsed {
                reason,
                source,
                reset_hint,
                ..
            } => {
                assert_eq!(reason, ClassifierReason::RateLimited);
                assert!(matches!(
                    source,
                    ClassificationSource::HttpStatus
                        | ClassificationSource::Header
                        | ClassificationSource::ResetHint
                ));
                assert!(reset_hint.is_some());
            }
            other => panic!("expected ExhaustedParsed, got {other:?}"),
        }
    }

    #[test]
    fn fallback_second_when_no_structured_signal() {
        let mut i = base("codex");
        i.stderr_tail =
            "Error: you have exceeded your current quota, please check your plan".into();
        match classify_token_exhaustion(&i) {
            Classification::ExhaustedFallback { reason, source, .. } => {
                assert_eq!(source, ClassificationSource::FallbackPattern);
                assert_eq!(reason, ClassifierReason::QuotaExhausted);
            }
            other => panic!("expected ExhaustedFallback, got {other:?}"),
        }
    }

    #[test]
    fn ambiguous_hold_for_unrecognized_provider_failure() {
        let mut i = base("gemini");
        i.stderr_tail = "the model returned an unexpected internal error xyz".into();
        assert!(matches!(
            classify_token_exhaustion(&i),
            Classification::AmbiguousProviderFailure { .. }
        ));
    }

    #[test]
    fn known_non_exhaustion_causes_never_cooldown() {
        let cases = [
            (
                "test result: FAILED. 3 passed; 1 failed",
                NonExhaustionCause::TestFailure,
            ),
            (
                "error[E0382]: borrow of moved value",
                NonExhaustionCause::CompileFailure,
            ),
            (
                "gh: API rate limit? no — GraphQL: Could not resolve to a Repository",
                NonExhaustionCause::GithubApiFailure,
            ),
            (
                "docker: Error response from daemon: OCI runtime create failed",
                NonExhaustionCause::RunnerFailure,
            ),
            (
                "error: missing ANTHROPIC_API_KEY / not logged in",
                NonExhaustionCause::MissingAuth,
            ),
            (
                "operation timed out after 600 seconds",
                NonExhaustionCause::Timeout,
            ),
            (
                "unexpected end of JSON input while parsing stage output",
                NonExhaustionCause::MalformedResponse,
            ),
            (
                "model `claude-x-not-real` is unavailable or does not exist",
                NonExhaustionCause::ModelUnavailable,
            ),
        ];
        for (txt, want) in cases {
            let mut i = base("claude");
            i.stderr_tail = txt.into();
            match classify_token_exhaustion(&i) {
                Classification::NotExhaustion { cause } => assert_eq!(cause, want, "txt={txt:?}"),
                other => panic!("txt={txt:?} expected NotExhaustion({want:?}), got {other:?}"),
            }
        }
    }

    #[test]
    fn resolve_cooldown_reset_hint_precedence_and_clamp() {
        let policy = CooldownPolicy {
            default_seconds: 7200,
            min_seconds: 60,
            max_seconds: 86400,
        };
        // no hint -> default
        let c = Classification::ExhaustedFallback {
            reason: ClassifierReason::QuotaExhausted,
            confidence: Confidence::Medium,
            source: ClassificationSource::FallbackPattern,
        };
        let r = resolve_cooldown_until(&c, &policy, "2026-05-18T00:00:00Z").unwrap();
        assert_eq!(r.cooldown_until_rfc3339, "2026-05-18T02:00:00.000Z");
        assert!(r.clamp_evidence.is_none());
        // hint below min -> clamped up, evidence recorded WITH CONTENT
        // (MAJOR-1: must NOT be "[redacted]").
        let c2 = Classification::ExhaustedParsed {
            reason: ClassifierReason::RateLimited,
            confidence: Confidence::High,
            source: ClassificationSource::ResetHint,
            reset_hint: Some(ResetHint {
                retry_after_seconds: Some(5),
                reset_at_rfc3339: None,
            }),
        };
        let r2 = resolve_cooldown_until(&c2, &policy, "2026-05-18T00:00:00Z").unwrap();
        assert_eq!(r2.cooldown_until_rfc3339, "2026-05-18T00:01:00.000Z"); // clamped to min 60s
        let e2 = r2.clamp_evidence.as_deref().expect("clamp evidence");
        assert_ne!(e2, "[redacted]", "clamp evidence must carry content");
        assert!(e2.contains("clamped to 60s"), "evidence={e2:?}");
        assert!(e2.contains("retry_after 5s"), "evidence={e2:?}");
        // hint above max -> clamped down
        let c3 = Classification::ExhaustedParsed {
            reason: ClassifierReason::QuotaExhausted,
            confidence: Confidence::High,
            source: ClassificationSource::ResetHint,
            reset_hint: Some(ResetHint {
                retry_after_seconds: Some(999999),
                reset_at_rfc3339: None,
            }),
        };
        let r3 = resolve_cooldown_until(&c3, &policy, "2026-05-18T00:00:00Z").unwrap();
        assert_eq!(r3.cooldown_until_rfc3339, "2026-05-19T00:00:00.000Z"); // clamped to max 86400s
        let e3 = r3.clamp_evidence.as_deref().expect("clamp evidence");
        assert_ne!(e3, "[redacted]");
        assert!(e3.contains("clamped to 86400s"), "evidence={e3:?}");
    }
}
