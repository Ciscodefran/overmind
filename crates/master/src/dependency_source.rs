//! Phase 2e Slice 2 (#132) GitHub Issue Source seam.
//!
//! PRD parent: #114. Slice plan:
//! `docs/superpowers/plans/2026-05-26-issue-132-persisted-dependency-validation-and-cache.md`
//!
//! Trait + closed enums + production `gh` shell + in-file fake.
//! The master re-reads persisted GitHub issue bodies + labels via this
//! seam after issue creation; agent drafts are NEVER trusted.

use crate::dependency_graph::DependencyRef;
use anyhow::{Context, Result};
use async_trait::async_trait;
use std::collections::HashSet;

macro_rules! closed_enum {
    ($name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn as_str(&self) -> &'static str {
                match self { $($name::$variant => $s),+ }
            }
            pub fn parse(s: &str) -> Option<$name> {
                $name::ALL.iter().copied().find(|v| v.as_str() == s)
            }
        }
    };
}

closed_enum!(IssueLifecycleState {
    Open   => "open",
    Closed => "closed",
});

closed_enum!(IssueStateReason {
    Completed   => "completed",
    NotPlanned  => "not_planned",
    Duplicate   => "duplicate",
});

/// Why `IssueSource::fetch` failed for a single issue.
///
/// `NotFound` is for a same-repo or cross-repo issue that GitHub returned
/// 404 for. `Unauthorized` is for cross-repo refs the master cannot read.
/// `Other` is the conservative fail-closed bucket for any non-404 / non-403
/// error; the caller maps it to `BlockerClosureState::UnreadableRef`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueFetchError {
    NotFound,
    Unauthorized,
    Other(String),
}

impl IssueFetchError {
    /// Stable wire string used in cache rows (`parse_reason` etc.) to
    /// distinguish 404 / 403 / fail-closed-other without leaking the
    /// underlying `Other(String)` payload.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::Unauthorized => "unauthorized",
            Self::Other(_) => "other",
        }
    }
}

impl std::fmt::Display for IssueFetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("issue not found"),
            Self::Unauthorized => f.write_str("issue not readable (unauthorized)"),
            Self::Other(s) => write!(f, "issue fetch failed: {s}"),
        }
    }
}

impl std::error::Error for IssueFetchError {}

/// One persisted GitHub issue's master-visible shape.
///
/// `body` and `labels` are exactly what `gh issue view --json
/// body,labels,state,stateReason` returned, normalized so the dependency
/// modules see one canonical struct regardless of source impl.
/// `duplicate_of` is always `None` for the production source in v1;
/// the fake source CAN set it to exercise the duplicate-target branches
/// in `BlockerClosureState` derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedIssue {
    pub repo: String,
    pub issue_number: u64,
    pub body: String,
    pub labels: HashSet<String>,
    pub state: IssueLifecycleState,
    pub state_reason: Option<IssueStateReason>,
    pub duplicate_of: Option<DependencyRef>,
}

/// Trait the master uses to re-read persisted issue bodies + labels.
///
/// `repo` is the canonical `owner/name` slug. `issue_number` is the
/// per-repo issue id. Returns `Ok(persisted)` on success, `Err(closed
/// IssueFetchError)` on a per-issue failure. Anyhow errors are reserved
/// for infrastructure (network down, gh binary missing, etc.) and bubble
/// up unchanged.
#[async_trait]
pub trait IssueSource: Send + Sync {
    async fn fetch(
        &self,
        repo: &str,
        issue_number: u64,
    ) -> Result<std::result::Result<PersistedIssue, IssueFetchError>>;
}

#[cfg(test)]
pub use fake::FakeIssueSource;

#[cfg(test)]
mod fake {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// In-memory `IssueSource` for tests. Pre-populate via `insert_ok` /
    /// `insert_err`; every fetch matches by `(repo, issue_number)`.
    pub struct FakeIssueSource {
        ok: Mutex<HashMap<(String, u64), PersistedIssue>>,
        err: Mutex<HashMap<(String, u64), IssueFetchError>>,
    }

    impl FakeIssueSource {
        pub fn new() -> Self {
            Self {
                ok: Mutex::new(HashMap::new()),
                err: Mutex::new(HashMap::new()),
            }
        }
        pub fn insert_ok(&self, p: PersistedIssue) {
            self.ok
                .lock()
                .unwrap()
                .insert((p.repo.clone(), p.issue_number), p);
        }
        pub fn insert_err(&self, repo: &str, issue: u64, e: IssueFetchError) {
            self.err.lock().unwrap().insert((repo.into(), issue), e);
        }
    }

    impl Default for FakeIssueSource {
        fn default() -> Self {
            Self::new()
        }
    }

    #[async_trait]
    impl IssueSource for FakeIssueSource {
        async fn fetch(
            &self,
            repo: &str,
            issue_number: u64,
        ) -> Result<std::result::Result<PersistedIssue, IssueFetchError>> {
            let key = (repo.to_string(), issue_number);
            if let Some(e) = self.err.lock().unwrap().get(&key).cloned() {
                return Ok(Err(e));
            }
            if let Some(p) = self.ok.lock().unwrap().get(&key).cloned() {
                return Ok(Ok(p));
            }
            // Default to NotFound so unseeded fixtures behave like a real 404.
            Ok(Err(IssueFetchError::NotFound))
        }
    }
}

/// Production `gh issue view` shell. NOT exercised by default `cargo test`
/// (the wire path needs an authenticated `gh`); the unit tests use the
/// `FakeIssueSource`. Integration tests under `OVERMIND_E2E` (#135) exercise
/// the real binary.
pub struct GhIssueSource;

impl GhIssueSource {
    pub fn new() -> Self {
        Self
    }
}

impl Default for GhIssueSource {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl IssueSource for GhIssueSource {
    async fn fetch(
        &self,
        repo: &str,
        issue_number: u64,
    ) -> Result<std::result::Result<PersistedIssue, IssueFetchError>> {
        let repo_arg = repo.to_string();
        tokio::task::spawn_blocking(move || -> Result<std::result::Result<PersistedIssue, IssueFetchError>> {
            let output = std::process::Command::new("gh")
                .args([
                    "issue",
                    "view",
                    &issue_number.to_string(),
                    "--repo",
                    &repo_arg,
                    "--json",
                    "body,labels,state,stateReason",
                ])
                .output()
                .map_err(|e| anyhow::anyhow!("failed to spawn gh: {e}"))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                // gh emits "Could not resolve to an Issue with the number" or
                // "Not Found" for 404s; "HTTP 403" for unauthorized.
                if stderr.contains("Could not resolve") || stderr.contains("Not Found") {
                    return Ok(Err(IssueFetchError::NotFound));
                }
                if stderr.contains("HTTP 403") || stderr.contains("Unauthorized") {
                    return Ok(Err(IssueFetchError::Unauthorized));
                }
                return Ok(Err(IssueFetchError::Other(stderr.trim().to_string())));
            }
            #[derive(serde::Deserialize)]
            struct Raw {
                body: String,
                #[serde(default)]
                labels: Vec<RawLabel>,
                state: String,
                #[serde(rename = "stateReason")]
                state_reason: Option<String>,
            }
            #[derive(serde::Deserialize)]
            struct RawLabel {
                name: String,
            }
            let raw: Raw = serde_json::from_slice(&output.stdout)
                .map_err(|e| anyhow::anyhow!("parse gh issue view json: {e}"))?;
            let state = match raw.state.to_ascii_lowercase().as_str() {
                "open" => IssueLifecycleState::Open,
                "closed" => IssueLifecycleState::Closed,
                other => {
                    return Ok(Err(IssueFetchError::Other(format!(
                        "unexpected state from gh: {other}"
                    ))));
                }
            };
            let state_reason = match raw.state_reason.as_deref() {
                None | Some("") => None,
                Some(other) => match other.to_ascii_lowercase().as_str() {
                    "completed" => Some(IssueStateReason::Completed),
                    "not_planned" => Some(IssueStateReason::NotPlanned),
                    "duplicate" => Some(IssueStateReason::Duplicate),
                    _ => {
                        return Ok(Err(IssueFetchError::Other(format!(
                            "unexpected stateReason from gh: {other}"
                        ))));
                    }
                },
            };
            let labels: HashSet<String> = raw.labels.into_iter().map(|l| l.name).collect();
            Ok(Ok(PersistedIssue {
                repo: repo_arg,
                issue_number,
                body: raw.body,
                labels,
                state,
                state_reason,
                duplicate_of: None,
            }))
        })
        .await
        .with_context(|| "gh issue view join")?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_lifecycle_state_wire_strings() {
        assert_eq!(IssueLifecycleState::ALL.len(), 2);
        assert_eq!(IssueLifecycleState::Open.as_str(), "open");
        assert_eq!(IssueLifecycleState::Closed.as_str(), "closed");
    }

    #[test]
    fn issue_state_reason_wire_strings() {
        assert_eq!(IssueStateReason::ALL.len(), 3);
        let expected = [
            ("completed",   IssueStateReason::Completed),
            ("not_planned", IssueStateReason::NotPlanned),
            ("duplicate",   IssueStateReason::Duplicate),
        ];
        for (w, c) in expected.iter() {
            assert_eq!(c.as_str(), *w);
            assert_eq!(IssueStateReason::parse(w), Some(*c));
        }
    }

    #[tokio::test]
    async fn fake_returns_not_found_for_unseeded_issue() {
        let s = FakeIssueSource::new();
        let r = s.fetch("Ciscodefran/overmind", 9999).await.unwrap();
        assert_eq!(r.unwrap_err(), IssueFetchError::NotFound);
    }

    #[tokio::test]
    async fn fake_returns_seeded_persisted_issue() {
        let s = FakeIssueSource::new();
        let p = PersistedIssue {
            repo: "Ciscodefran/overmind".into(),
            issue_number: 130,
            body: "## Blocked by\n\n- #100\n".into(),
            labels: ["afk-slice".to_string()].into_iter().collect(),
            state: IssueLifecycleState::Open,
            state_reason: None,
            duplicate_of: None,
        };
        s.insert_ok(p.clone());
        let r = s.fetch("Ciscodefran/overmind", 130).await.unwrap();
        assert_eq!(r.unwrap(), p);
    }

    #[tokio::test]
    async fn fake_returns_seeded_fetch_error() {
        let s = FakeIssueSource::new();
        s.insert_err("other/owner/repo", 42, IssueFetchError::Unauthorized);
        let r = s.fetch("other/owner/repo", 42).await.unwrap();
        assert_eq!(r.unwrap_err(), IssueFetchError::Unauthorized);
    }
}
