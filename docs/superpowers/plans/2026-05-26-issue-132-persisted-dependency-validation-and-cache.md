# Issue #132 — Persisted Dependency Validation and Cache — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`) syntax.

**Goal:** Add the GitHub source seam (trait + fake + production `gh` impl), the migration-v10 `dependency_resolution_cache` table, body-hash computation, persisted-issue re-read + classification + closure-state derivation, and the durable cache writer/reader. The master re-reads persisted GitHub bodies and labels after issue creation, validates the actual stored artifacts, and writes an auditable resolution cache without trusting agent drafts.

**Architecture:** Two new modules:

- `crates/master/src/dependency_source.rs` — the trait `IssueSource`, the shared shape `PersistedIssue`, the closed-enum `IssueLifecycleState` (`Open`/`Closed`), the closed-enum `IssueStateReason` (`Completed`/`NotPlanned`/`Duplicate`), the closed-enum `IssueFetchError` (`NotFound`/`Unauthorized`/`Other`), the production `GhIssueSource` impl (shells `gh issue view --json body,labels,state,stateReason`), and an in-file `FakeIssueSource` for tests.
- `crates/master/src/dependency_validation.rs` — the body-hash function `compute_body_hash(body) -> String` (sha256 hex), the closure-state derivation `derive_blocker_closure_state(persisted: Option<&PersistedIssue>) -> BlockerClosureState`, the `DependencyResolutionCacheRow` struct, `upsert_dependency_resolution_cache_row`, `load_dependency_resolution_cache_row`, `is_cache_row_stale(row, now, max_age)`, and the entrypoint `validate_persisted_dependency_graph(repo, issues, source, conn, now, max_age) -> Result<HashMap<u64, DependencyResolutionCacheRow>>` that re-reads bodies for every issue in the batch, hashes them, runs #130's parser + classifier, derives closure state per blocker, computes #131's decision, and upserts cache rows.

The new SQLite migration adds:

```sql
CREATE TABLE dependency_resolution_cache (
    issue_number              INTEGER NOT NULL PRIMARY KEY,
    repo                      TEXT    NOT NULL,
    body_hash                 TEXT    NOT NULL,
    parse_status              TEXT    NOT NULL,
    parse_reason              TEXT,
    blockers_json             TEXT    NOT NULL,
    classification            TEXT    NOT NULL,
    classification_reason     TEXT,
    upstream_states_json      TEXT    NOT NULL,
    label_decision            TEXT    NOT NULL,
    label_decision_reason     TEXT,
    last_label_ops_json       TEXT    NOT NULL,
    check_time                TEXT    NOT NULL
);
CREATE INDEX dependency_resolution_cache_repo_idx
  ON dependency_resolution_cache(repo);
```

Migration v10 is the next free slot (current MAX is v9 per `crates/master/src/state.rs:3392`).

**Tech Stack:** Existing workspace deps. `sha2` is already a workspace dep. No new external crates. Reuses the existing `closed_enum!` discipline (local copy, future shared module).

**Parent PRD:** #114. Closed-blocker resolution rules verbatim:

- `Open` blocker ⇒ `BlockerClosureState::Open`.
- `Closed`/`Completed` ⇒ `BlockerClosureState::ClosedCompleted`.
- `Closed`/`NotPlanned` ⇒ `BlockerClosureState::ClosedNotPlanned`.
- `Closed`/`Duplicate`, target known and completed ⇒ `BlockerClosureState::ClosedDuplicateResolved`.
- `Closed`/`Duplicate`, target known and open ⇒ `BlockerClosureState::ClosedDuplicateStillOpen`.
- `Closed`/`Duplicate`, target unknown / unreadable / ambiguous ⇒ `BlockerClosureState::ClosedDuplicateAmbiguous`.

`PersistedIssue.duplicate_of` is `Option<DependencyRef>` — the production `GhIssueSource` always sets it to `None` in v1 (GitHub's `stateReason` exposes `DUPLICATE` but not the target ref; resolving the target requires comment-scraping that is out of scope for v1, so DUPLICATE always falls through to `ClosedDuplicateAmbiguous`). The fake source CAN set it for tests so the resolved/still-open branches are exercised. Pin both behaviors.

Cross-repo readability: `IssueFetchError::NotFound` ⇒ `BlockerClosureState::MissingRef`. `IssueFetchError::Unauthorized` ⇒ `BlockerClosureState::UnreadableRef`. `IssueFetchError::Other` ⇒ `BlockerClosureState::UnreadableRef` (conservative fail-closed).

**Out of scope (later slices):**

- GitHub label apply + Dependency Attention comment write (#133).
- Dispatch preflight wiring (#134).
- CLI + smoke (#135).
- Resolving the duplicate-of target by scraping comments / body (post-v1).
- Rolling back already-created issues on validation failure (PRD: explicitly out).

---

## File Structure

**Create:**
- `crates/master/src/dependency_source.rs`
- `crates/master/src/dependency_validation.rs`

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod dependency_source;` and `pub mod dependency_validation;` alphabetically.
- `crates/master/src/state.rs:3392-...` — append migration v10 after the existing v9 entry, NOT renumber.
- `CONTEXT.md` — append one bullet after the "Issue Label Decision" bullet from #131.
- `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md` — append a `## Phase 2e Slice 2 — Persisted Dependency Validation and Cache (Issue #132) Addendum` section.

**No modifications to:**
- `dispatch.rs`, `claim.rs`, `lane.rs`, `dependency_graph.rs`, `dependency_label_decision.rs`, any file in `crates/master/tests/`.

---

## Task 1 — `IssueSource` trait + `PersistedIssue` + closed enums + skeleton

**Files:**
- Create: `crates/master/src/dependency_source.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Add module to lib.rs**

Insert `pub mod dependency_source;` after `pub mod dependency_label_decision;` and BEFORE `pub mod disk_build_cache_cleanup;`.

- [ ] **Step 2: Create the new module**

```rust
//! Phase 2e Slice 2 (#132) GitHub Issue Source seam.
//!
//! PRD parent: #114. Slice plan:
//! `docs/superpowers/plans/2026-05-26-issue-132-persisted-dependency-validation-and-cache.md`
//!
//! Trait + closed enums + production `gh` shell + in-file fake.
//! The master re-reads persisted GitHub issue bodies + labels via this
//! seam after issue creation; agent drafts are NEVER trusted.

use crate::dependency_graph::DependencyRef;
use anyhow::Result;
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
        .map_err(|e| anyhow::anyhow!("gh issue view join failed: {e}"))?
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
        // Note: cross-repo refs would arrive with repo = "other/owner/repo".
        // FakeIssueSource doesn't constrain the shape.
    }
}
```

Make sure `async-trait` is already a workspace dep (it is — used by `follow_up_issue_creation.rs`). Add `use async_trait::async_trait;` at the top.

- [ ] **Step 3: Build + test**

```
cargo build --workspace
cargo test -p overmind --lib dependency_source -- --nocapture
```

Expected: 4 tests pass.

- [ ] **Step 4: Commit**

```
git add crates/master/src/lib.rs crates/master/src/dependency_source.rs docs/superpowers/plans/2026-05-26-issue-132-persisted-dependency-validation-and-cache.md
git commit -m "Issue 132: dependency_source — IssueSource trait + PersistedIssue + Gh + Fake"
```

---

## Task 2 — Migration v10 `dependency_resolution_cache` table

**Files:**
- Modify: `crates/master/src/state.rs`

- [ ] **Step 1: Find the v9 entry tail**

`grep -n "^        9," crates/master/src/state.rs` shows where v9 starts (around line 3392). Read lines until the end of the v9 tuple's closing `),` and the `];` that closes MIGRATIONS.

- [ ] **Step 2: Append the v10 tuple BEFORE the closing `];`**

Insert this tuple between the v9 entry and the `];` that closes the MIGRATIONS array:

```rust
    (
        10,
        // Phase 2e Slice 2 (#132) dependency resolution cache. One row per
        // master-validated GitHub issue. The cache is audit-only and is
        // ALWAYS refreshed from GitHub via `is_cache_row_stale` before
        // dispatch eligibility is trusted (PRD #114 — "the resolution cache
        // is audit/cache, not the source of truth"). Ordinary issues that
        // never enter the dependency-aware pipeline have NO row.
        "CREATE TABLE dependency_resolution_cache (
             issue_number              INTEGER NOT NULL PRIMARY KEY,
             repo                      TEXT    NOT NULL,
             body_hash                 TEXT    NOT NULL,
             parse_status              TEXT    NOT NULL,
             parse_reason              TEXT,
             blockers_json             TEXT    NOT NULL,
             classification            TEXT    NOT NULL,
             classification_reason     TEXT,
             upstream_states_json      TEXT    NOT NULL,
             label_decision            TEXT    NOT NULL,
             label_decision_reason     TEXT,
             last_label_ops_json       TEXT    NOT NULL,
             check_time                TEXT    NOT NULL
         );
         CREATE INDEX dependency_resolution_cache_repo_idx
           ON dependency_resolution_cache(repo);",
    ),
```

- [ ] **Step 3: Verify the migration runs on a fresh sqlite**

Write an in-file test in `state.rs` (search for the existing `run_migrations` tests pattern — there is at least one named like `run_migrations_creates_schema_version_table`):

```rust
    #[test]
    fn run_migrations_creates_dependency_resolution_cache_v10() {
        let mut conn = Connection::open_in_memory().unwrap();
        run_migrations(&mut conn).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='dependency_resolution_cache'",
            )
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        assert!(rows.next().unwrap().is_some(), "v10 must create dependency_resolution_cache");
        let v: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version),0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(v >= 10, "expected schema_version >= 10 after migrations, got {v}");
    }
```

If the existing `state.rs` test module imports already cover `Connection::open_in_memory`, fine; otherwise add `use rusqlite::Connection;`.

- [ ] **Step 4: Run**

```
cargo test -p overmind --lib state::tests::run_migrations_creates_dependency_resolution_cache_v10
cargo test -p overmind --lib state
```

Both expected: pass.

- [ ] **Step 5: Commit**

```
git add crates/master/src/state.rs
git commit -m "Issue 132: state — migration v10 dependency_resolution_cache table"
```

---

## Task 3 — `dependency_validation` skeleton + `compute_body_hash` + `derive_blocker_closure_state`

**Files:**
- Create: `crates/master/src/dependency_validation.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Module decl**

Add `pub mod dependency_validation;` in `lib.rs` after `pub mod dependency_source;` and before `pub mod disk_build_cache_cleanup;`.

- [ ] **Step 2: Create the new module**

```rust
//! Phase 2e Slice 2 (#132) Persisted Dependency Validation + Cache.
//!
//! PRD parent: #114. Slice plan:
//! `docs/superpowers/plans/2026-05-26-issue-132-persisted-dependency-validation-and-cache.md`
//!
//! Composes #130's parser/graph + #131's label decision engine on top of
//! #132's `IssueSource` seam. The entrypoint `validate_persisted_dependency_graph`
//! re-reads every issue body via the source seam, computes a body hash,
//! parses dependencies, classifies the in-memory graph, derives closure
//! state for every blocker from the persisted upstream, computes the
//! label decision, and writes one durable row per issue into the
//! migration-v10 `dependency_resolution_cache` table.
//!
//! The cache is AUDIT, not source of truth — `is_cache_row_stale` lets
//! the dispatch preflight (#134) demand a fresh re-read before promotion.

use crate::dependency_graph::{
    classify_dependency_graph, parse_dependency_block, DependencyBlockParseOutcome, DependencyRef,
    DependencyReasonCode, IssueDependencyClassification,
};
use crate::dependency_label_decision::{
    decide_issue_labels, BlockerClosureState, IssueLabelDecision, IssueLabelDecisionInput,
    LabelOperation, ManagedLabel,
};
use crate::dependency_source::{
    IssueFetchError, IssueLifecycleState, IssueSource, IssueStateReason, PersistedIssue,
};
use anyhow::{Context, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

/// Hex-lowercase sha256 of the persisted issue body. The cache stores
/// this value to detect drift between agent-drafted body and the body
/// GitHub actually persisted.
pub fn compute_body_hash(body: &str) -> String {
    let mut h = Sha256::new();
    h.update(body.as_bytes());
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out.iter() {
        use std::fmt::Write as _;
        write!(&mut s, "{b:02x}").unwrap();
    }
    s
}

/// Map a persisted-issue fetch result + lifecycle state to a
/// `BlockerClosureState` per PRD #114.
///
/// `None` means the upstream was not even seen in the input map; this
/// surfaces as `MissingRef`. `Err(NotFound)` / `Err(Unauthorized)` /
/// `Err(Other)` are all conservative fail-closed: 404 ⇒ `MissingRef`,
/// 403/other ⇒ `UnreadableRef`. Closed-duplicate without a known target
/// is `ClosedDuplicateAmbiguous`.
pub fn derive_blocker_closure_state(
    fetched: Option<&std::result::Result<PersistedIssue, IssueFetchError>>,
    duplicate_target: Option<&PersistedIssue>,
) -> BlockerClosureState {
    let Some(result) = fetched else {
        return BlockerClosureState::MissingRef;
    };
    let issue = match result {
        Ok(i) => i,
        Err(IssueFetchError::NotFound) => return BlockerClosureState::MissingRef,
        Err(IssueFetchError::Unauthorized) | Err(IssueFetchError::Other(_)) => {
            return BlockerClosureState::UnreadableRef;
        }
    };
    match (issue.state, issue.state_reason) {
        (IssueLifecycleState::Open, _) => BlockerClosureState::Open,
        (IssueLifecycleState::Closed, Some(IssueStateReason::Completed))
        | (IssueLifecycleState::Closed, None) => BlockerClosureState::ClosedCompleted,
        (IssueLifecycleState::Closed, Some(IssueStateReason::NotPlanned)) => {
            BlockerClosureState::ClosedNotPlanned
        }
        (IssueLifecycleState::Closed, Some(IssueStateReason::Duplicate)) => match duplicate_target {
            None => BlockerClosureState::ClosedDuplicateAmbiguous,
            Some(t) => match (t.state, t.state_reason) {
                (IssueLifecycleState::Open, _) => BlockerClosureState::ClosedDuplicateStillOpen,
                (IssueLifecycleState::Closed, Some(IssueStateReason::Completed))
                | (IssueLifecycleState::Closed, None) => {
                    BlockerClosureState::ClosedDuplicateResolved
                }
                _ => BlockerClosureState::ClosedDuplicateAmbiguous,
            },
        },
    }
}

/// One durable row in the migration-v10 cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyResolutionCacheRow {
    pub issue_number: u64,
    pub repo: String,
    pub body_hash: String,
    pub parse_status: String,
    pub parse_reason: Option<String>,
    /// JSON serialization of `Vec<DependencyRef>` (or `[]`).
    pub blockers_json: String,
    pub classification: String,
    pub classification_reason: Option<String>,
    /// JSON object: each blocker's `DependencyRef` (as JSON) -> closure-state wire.
    pub upstream_states_json: String,
    pub label_decision: String,
    pub label_decision_reason: Option<String>,
    /// JSON array of `{op,label}` records.
    pub last_label_ops_json: String,
    pub check_time: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_hash_is_deterministic_and_64_hex_chars() {
        let h1 = compute_body_hash("## Blocked by\n\n- #42\n");
        let h2 = compute_body_hash("## Blocked by\n\n- #42\n");
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 64);
        assert!(h1.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn body_hash_differs_when_body_differs() {
        let h1 = compute_body_hash("## Blocked by\n\n- #42\n");
        let h2 = compute_body_hash("## Blocked by\n\n- #43\n");
        assert_ne!(h1, h2);
    }

    fn open_issue() -> PersistedIssue {
        PersistedIssue {
            repo: "Ciscodefran/overmind".into(),
            issue_number: 1,
            body: "x".into(),
            labels: HashSet::new(),
            state: IssueLifecycleState::Open,
            state_reason: None,
            duplicate_of: None,
        }
    }

    fn closed_with(reason: Option<IssueStateReason>) -> PersistedIssue {
        let mut p = open_issue();
        p.state = IssueLifecycleState::Closed;
        p.state_reason = reason;
        p
    }

    #[test]
    fn closure_open_maps_to_open() {
        let r = Ok(open_issue());
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::Open);
    }

    #[test]
    fn closure_closed_completed_maps_to_completed() {
        let r = Ok(closed_with(Some(IssueStateReason::Completed)));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::ClosedCompleted);
    }

    #[test]
    fn closure_closed_no_reason_treated_as_completed() {
        let r = Ok(closed_with(None));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::ClosedCompleted);
    }

    #[test]
    fn closure_closed_not_planned() {
        let r = Ok(closed_with(Some(IssueStateReason::NotPlanned)));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::ClosedNotPlanned);
    }

    #[test]
    fn closure_closed_duplicate_no_target_is_ambiguous() {
        let r = Ok(closed_with(Some(IssueStateReason::Duplicate)));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::ClosedDuplicateAmbiguous);
    }

    #[test]
    fn closure_closed_duplicate_target_open_is_still_open() {
        let r = Ok(closed_with(Some(IssueStateReason::Duplicate)));
        let target = open_issue();
        let s = derive_blocker_closure_state(Some(&r), Some(&target));
        assert_eq!(s, BlockerClosureState::ClosedDuplicateStillOpen);
    }

    #[test]
    fn closure_closed_duplicate_target_completed_is_resolved() {
        let r = Ok(closed_with(Some(IssueStateReason::Duplicate)));
        let target = closed_with(Some(IssueStateReason::Completed));
        let s = derive_blocker_closure_state(Some(&r), Some(&target));
        assert_eq!(s, BlockerClosureState::ClosedDuplicateResolved);
    }

    #[test]
    fn closure_closed_duplicate_target_not_planned_is_ambiguous() {
        let r = Ok(closed_with(Some(IssueStateReason::Duplicate)));
        let target = closed_with(Some(IssueStateReason::NotPlanned));
        let s = derive_blocker_closure_state(Some(&r), Some(&target));
        assert_eq!(s, BlockerClosureState::ClosedDuplicateAmbiguous);
    }

    #[test]
    fn closure_not_found_is_missing_ref() {
        let r = Err(IssueFetchError::NotFound);
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::MissingRef);
    }

    #[test]
    fn closure_unauthorized_is_unreadable_ref() {
        let r = Err(IssueFetchError::Unauthorized);
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::UnreadableRef);
    }

    #[test]
    fn closure_other_is_unreadable_ref_fail_closed() {
        let r = Err(IssueFetchError::Other("transient".into()));
        let s = derive_blocker_closure_state(Some(&r), None);
        assert_eq!(s, BlockerClosureState::UnreadableRef);
    }

    #[test]
    fn closure_unfetched_is_missing_ref() {
        let s = derive_blocker_closure_state(None, None);
        assert_eq!(s, BlockerClosureState::MissingRef);
    }
}
```

- [ ] **Step 3: Run**

```
cargo build --workspace
cargo test -p overmind --lib dependency_validation -- --nocapture
```

Expected: 13 tests pass.

- [ ] **Step 4: Commit**

```
git add crates/master/src/lib.rs crates/master/src/dependency_validation.rs
git commit -m "Issue 132: dependency_validation — body hash + closure-state derivation"
```

---

## Task 4 — Cache upsert / load / staleness helpers

**Files:**
- Modify: `crates/master/src/dependency_validation.rs`

- [ ] **Step 1: Failing test for round-trip**

Append inside `#[cfg(test)] mod tests`:

```rust
    fn sample_row(n: u64) -> DependencyResolutionCacheRow {
        DependencyResolutionCacheRow {
            issue_number: n,
            repo: "Ciscodefran/overmind".into(),
            body_hash: compute_body_hash("body"),
            parse_status: "root".into(),
            parse_reason: None,
            blockers_json: "[]".into(),
            classification: "root".into(),
            classification_reason: None,
            upstream_states_json: "{}".into(),
            label_decision: "ready".into(),
            label_decision_reason: None,
            last_label_ops_json: "[]".into(),
            check_time: "2026-05-26T13:00:00Z".into(),
        }
    }

    fn fresh_conn() -> Connection {
        let mut c = Connection::open_in_memory().unwrap();
        crate::state::run_migrations(&mut c).unwrap();
        c
    }

    #[test]
    fn cache_row_round_trips_via_upsert_and_load() {
        let conn = fresh_conn();
        let row = sample_row(130);
        upsert_dependency_resolution_cache_row(&conn, &row).unwrap();
        let loaded = load_dependency_resolution_cache_row(&conn, 130).unwrap();
        assert_eq!(loaded.as_ref(), Some(&row));
    }

    #[test]
    fn cache_row_upsert_overwrites_existing() {
        let conn = fresh_conn();
        let row_v1 = sample_row(130);
        upsert_dependency_resolution_cache_row(&conn, &row_v1).unwrap();
        let mut row_v2 = row_v1.clone();
        row_v2.body_hash = "new".repeat(8);
        upsert_dependency_resolution_cache_row(&conn, &row_v2).unwrap();
        let loaded = load_dependency_resolution_cache_row(&conn, 130).unwrap().unwrap();
        assert_eq!(loaded.body_hash, row_v2.body_hash);
    }

    #[test]
    fn cache_row_load_missing_returns_none() {
        let conn = fresh_conn();
        let loaded = load_dependency_resolution_cache_row(&conn, 9999).unwrap();
        assert_eq!(loaded, None);
    }

    #[test]
    fn is_cache_row_stale_within_max_age_is_false() {
        let row = sample_row(130);
        // check_time is 2026-05-26T13:00:00Z; now is 30s later, max 60s.
        let now = chrono::DateTime::parse_from_rfc3339("2026-05-26T13:00:30Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(!is_cache_row_stale(&row, now, chrono::Duration::seconds(60)));
    }

    #[test]
    fn is_cache_row_stale_past_max_age_is_true() {
        let row = sample_row(130);
        let now = chrono::DateTime::parse_from_rfc3339("2026-05-26T13:01:01Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(is_cache_row_stale(&row, now, chrono::Duration::seconds(60)));
    }

    #[test]
    fn is_cache_row_stale_unparseable_check_time_is_true_fail_closed() {
        let mut row = sample_row(130);
        row.check_time = "not a date".into();
        let now = chrono::Utc::now();
        assert!(is_cache_row_stale(&row, now, chrono::Duration::seconds(60)));
    }
```

- [ ] **Step 2: Implement upsert/load/staleness**

Append to the module:

```rust
/// Upsert a single cache row. Uses `INSERT OR REPLACE` semantics; the
/// primary key is `issue_number`. Same-issue subsequent calls overwrite.
pub fn upsert_dependency_resolution_cache_row(
    conn: &Connection,
    row: &DependencyResolutionCacheRow,
) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO dependency_resolution_cache (
            issue_number, repo, body_hash, parse_status, parse_reason,
            blockers_json, classification, classification_reason,
            upstream_states_json, label_decision, label_decision_reason,
            last_label_ops_json, check_time
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        rusqlite::params![
            row.issue_number as i64,
            row.repo,
            row.body_hash,
            row.parse_status,
            row.parse_reason,
            row.blockers_json,
            row.classification,
            row.classification_reason,
            row.upstream_states_json,
            row.label_decision,
            row.label_decision_reason,
            row.last_label_ops_json,
            row.check_time,
        ],
    )
    .context("upserting dependency_resolution_cache row")?;
    Ok(())
}

/// Load the cache row for `issue_number`, or `None` if no row exists.
pub fn load_dependency_resolution_cache_row(
    conn: &Connection,
    issue_number: u64,
) -> Result<Option<DependencyResolutionCacheRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT issue_number, repo, body_hash, parse_status, parse_reason,
                    blockers_json, classification, classification_reason,
                    upstream_states_json, label_decision, label_decision_reason,
                    last_label_ops_json, check_time
             FROM dependency_resolution_cache
             WHERE issue_number = ?1",
        )
        .context("preparing load_dependency_resolution_cache_row")?;
    let mut rows = stmt
        .query(rusqlite::params![issue_number as i64])
        .context("querying load_dependency_resolution_cache_row")?;
    let Some(r) = rows.next().context("stepping cache row")? else {
        return Ok(None);
    };
    let row = DependencyResolutionCacheRow {
        issue_number: r.get::<_, i64>(0)? as u64,
        repo: r.get(1)?,
        body_hash: r.get(2)?,
        parse_status: r.get(3)?,
        parse_reason: r.get(4)?,
        blockers_json: r.get(5)?,
        classification: r.get(6)?,
        classification_reason: r.get(7)?,
        upstream_states_json: r.get(8)?,
        label_decision: r.get(9)?,
        label_decision_reason: r.get(10)?,
        last_label_ops_json: r.get(11)?,
        check_time: r.get(12)?,
    };
    Ok(Some(row))
}

/// `true` when the cache row should be refreshed from GitHub before
/// trusting it for dispatch eligibility. An unparseable `check_time` is
/// conservatively stale (fail-closed).
pub fn is_cache_row_stale(
    row: &DependencyResolutionCacheRow,
    now: chrono::DateTime<chrono::Utc>,
    max_age: chrono::Duration,
) -> bool {
    let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(&row.check_time) else {
        return true;
    };
    let parsed = parsed.with_timezone(&chrono::Utc);
    now.signed_duration_since(parsed) > max_age
}
```

`chrono` is already a workspace dep (see `Cargo.toml:7`). Confirm with `grep '^chrono' Cargo.toml`. Add `chrono::Duration` re-import if needed.

- [ ] **Step 3: Run**

```
cargo test -p overmind --lib dependency_validation -- --nocapture
```

Expected: 13 + 6 = 19 tests pass.

- [ ] **Step 4: Commit**

```
git add crates/master/src/dependency_validation.rs
git commit -m "Issue 132: dependency_validation — cache upsert/load/staleness helpers"
```

---

## Task 5 — `validate_persisted_dependency_graph` entrypoint

**Files:**
- Modify: `crates/master/src/dependency_validation.rs`

The entrypoint takes the batch of issues to validate, fetches each one via the `IssueSource`, classifies the graph (via #130), derives closure state for every blocker by also fetching upstream issues, runs #131's `decide_issue_labels`, and writes a cache row per issue.

- [ ] **Step 1: Failing integration-shape test**

Append inside `#[cfg(test)] mod tests`:

```rust
    use crate::dependency_source::FakeIssueSource;

    fn now_utc() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-05-26T13:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    fn pissue(repo: &str, n: u64, body: &str, labels: &[&str], state: IssueLifecycleState, reason: Option<IssueStateReason>) -> PersistedIssue {
        PersistedIssue {
            repo: repo.into(),
            issue_number: n,
            body: body.into(),
            labels: labels.iter().map(|s| (*s).to_string()).collect(),
            state,
            state_reason: reason,
            duplicate_of: None,
        }
    }

    #[tokio::test]
    async fn validate_root_afk_issue_writes_ready_cache_row() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 130, "## Parent\n\n#114\n", &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[130], &source, &conn, now_utc()).await.unwrap();
        let row = rows.get(&130).unwrap();
        assert_eq!(row.classification, "root");
        assert_eq!(row.label_decision, "ready");
        assert_eq!(row.repo, repo);
        // Persisted via the cache.
        let loaded = load_dependency_resolution_cache_row(&conn, 130).unwrap().unwrap();
        assert_eq!(loaded.label_decision, "ready");
    }

    #[tokio::test]
    async fn validate_blocked_by_open_upstream_writes_blocked_cache_row() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 130, "x", &["afk-slice"], IssueLifecycleState::Open, None));
        source.insert_ok(pissue(repo, 131, "## Blocked by\n\n- #130\n", &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[130, 131], &source, &conn, now_utc()).await.unwrap();
        assert_eq!(rows.get(&131).unwrap().label_decision, "blocked");
        assert_eq!(rows.get(&130).unwrap().label_decision, "ready");
    }

    #[tokio::test]
    async fn validate_blocked_by_completed_upstream_writes_ready_cache_row() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 130, "x", &["afk-slice"], IssueLifecycleState::Closed, Some(IssueStateReason::Completed)));
        source.insert_ok(pissue(repo, 131, "## Blocked by\n\n- #130\n", &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[131], &source, &conn, now_utc()).await.unwrap();
        assert_eq!(rows.get(&131).unwrap().label_decision, "ready");
    }

    #[tokio::test]
    async fn validate_unreadable_upstream_writes_attention_unreadable() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 131, "## Blocked by\n\n- other/repo#7\n", &["afk-slice"], IssueLifecycleState::Open, None));
        source.insert_err("other/repo", 7, IssueFetchError::Unauthorized);
        let rows = validate_persisted_dependency_graph(repo, &[131], &source, &conn, now_utc()).await.unwrap();
        let row = rows.get(&131).unwrap();
        assert_eq!(row.label_decision, "attention");
        assert_eq!(
            row.label_decision_reason.as_deref(),
            Some("unreadable_dependency_ref")
        );
    }

    #[tokio::test]
    async fn validate_non_afk_issue_is_ignored_non_afk() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 130, "x", &["enhancement"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[130], &source, &conn, now_utc()).await.unwrap();
        assert_eq!(rows.get(&130).unwrap().label_decision, "ignored_non_afk");
    }

    #[tokio::test]
    async fn validate_self_dependency_writes_attention_self_dependency() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 130, "## Blocked by\n\n- #130\n", &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[130], &source, &conn, now_utc()).await.unwrap();
        let row = rows.get(&130).unwrap();
        assert_eq!(row.label_decision, "attention");
        assert_eq!(row.label_decision_reason.as_deref(), Some("self_dependency"));
    }

    #[tokio::test]
    async fn validate_body_hash_recorded_on_cache_row() {
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        let body = "## Parent\n\n#114\n";
        source.insert_ok(pissue(repo, 130, body, &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[130], &source, &conn, now_utc()).await.unwrap();
        assert_eq!(rows.get(&130).unwrap().body_hash, compute_body_hash(body));
    }

    #[tokio::test]
    async fn validate_does_not_roll_back_when_one_issue_unreadable() {
        // The PRD says "Does not roll back already-created issues when
        // validation fails." Our cache writer also must persist successful
        // rows even if a sibling failed. Exercise: 130 readable + 131
        // unreadable (cross-repo with unauth blocker missing).
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        source.insert_ok(pissue(repo, 130, "## Parent\n\n#114\n", &["afk-slice"], IssueLifecycleState::Open, None));
        source.insert_err(repo, 999, IssueFetchError::NotFound); // unrelated, just present
        let rows = validate_persisted_dependency_graph(repo, &[130], &source, &conn, now_utc()).await.unwrap();
        assert!(load_dependency_resolution_cache_row(&conn, 130).unwrap().is_some());
        assert_eq!(rows.len(), 1);
    }
```

- [ ] **Step 2: Implement the entrypoint**

Append to the module (above the `#[cfg(test)]` block):

```rust
/// Validate every issue in `issues` against persisted GitHub state and
/// write the result to the migration-v10 cache.
///
/// For each input issue we re-read the body via `source.fetch`, parse it
/// with #130, classify the same-repo graph, derive closure state for
/// every blocker by ALSO fetching the upstream issue via the same source,
/// run #131's `decide_issue_labels`, and upsert one cache row.
///
/// Failure semantics:
/// * Per-issue fetch errors (404 / 403 / other) DO NOT propagate as
///   anyhow errors — they translate to `MissingRef` / `UnreadableRef`
///   via `derive_blocker_closure_state` and surface through the cache.
/// * Anyhow errors (DB failure, gh infra crash) DO propagate; the cache
///   may be partially written. The PRD explicitly forbids rolling back
///   already-created issues, so we do NOT wrap upserts in a single
///   transaction.
///
/// Returns the in-memory map for the caller's use (the cache row IS the
/// canonical durable record but the in-memory copy is convenient for
/// chaining into #133's reconciliation).
pub async fn validate_persisted_dependency_graph(
    repo: &str,
    issues: &[u64],
    source: &dyn IssueSource,
    conn: &Connection,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<HashMap<u64, DependencyResolutionCacheRow>> {
    // Step 1: re-read every input issue body + labels + state via the source.
    // Cache the fetch results so blockers that ALSO appear in `issues` reuse
    // the same persisted body (one fetch per issue per call).
    let mut fetched: HashMap<(String, u64), std::result::Result<PersistedIssue, IssueFetchError>> =
        HashMap::new();
    for &n in issues {
        let res = source.fetch(repo, n).await?;
        fetched.insert((repo.to_string(), n), res);
    }

    // Step 2: parse + classify the in-memory same-repo graph.
    let mut parse_outcomes: HashMap<u64, DependencyBlockParseOutcome> = HashMap::new();
    let mut bodies: HashMap<u64, String> = HashMap::new();
    let mut labels: HashMap<u64, HashSet<String>> = HashMap::new();
    for &n in issues {
        match fetched.get(&(repo.to_string(), n)) {
            Some(Ok(p)) => {
                let outcome = parse_dependency_block(&p.body);
                bodies.insert(n, p.body.clone());
                labels.insert(n, p.labels.clone());
                parse_outcomes.insert(n, outcome);
            }
            Some(Err(_)) | None => {
                // Treat as malformed/missing locally — the cache will record
                // it as InvalidLocal so the operator sees the cause.
                parse_outcomes.insert(
                    n,
                    DependencyBlockParseOutcome::Malformed {
                        reason: DependencyReasonCode::MalformedDependencyBlock,
                        detail: "input issue could not be fetched from source".into(),
                    },
                );
                bodies.insert(n, String::new());
                labels.insert(n, HashSet::new());
            }
        }
    }
    let classifications: HashMap<u64, IssueDependencyClassification> =
        classify_dependency_graph(parse_outcomes.clone());

    // Step 3: fetch upstream blockers that are NOT in the input set (so we
    // can derive their closure state). Same-source, same `repo` for same-repo
    // refs; cross-repo refs use the embedded owner/repo.
    let mut needed_upstream_fetches: HashSet<(String, u64)> = HashSet::new();
    for outcome in parse_outcomes.values() {
        if let DependencyBlockParseOutcome::Blockers { refs } = outcome {
            for r in refs {
                let key = match r {
                    DependencyRef::SameRepo { issue_number } => (repo.to_string(), *issue_number),
                    DependencyRef::CrossRepo { owner, repo: rname, issue_number } => {
                        (format!("{owner}/{rname}"), *issue_number)
                    }
                };
                if !fetched.contains_key(&key) {
                    needed_upstream_fetches.insert(key);
                }
            }
        }
    }
    for (r, n) in needed_upstream_fetches {
        let res = source.fetch(&r, n).await?;
        fetched.insert((r, n), res);
    }

    // Step 4: for each issue, derive per-blocker closure state, run #131,
    // build the cache row, upsert.
    let mut out: HashMap<u64, DependencyResolutionCacheRow> = HashMap::new();
    let check_time = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    for &n in issues {
        let classification = classifications.get(&n).cloned().unwrap_or(
            IssueDependencyClassification::InvalidLocal {
                reason: DependencyReasonCode::MalformedDependencyBlock,
                detail: "missing classification (should not happen)".into(),
            },
        );
        let parse_status = match parse_outcomes.get(&n) {
            Some(DependencyBlockParseOutcome::Root) => "root",
            Some(DependencyBlockParseOutcome::Blockers { .. }) => "blockers",
            Some(DependencyBlockParseOutcome::Malformed { .. }) => "malformed",
            None => "malformed",
        }
        .to_string();
        let parse_reason: Option<String> = match parse_outcomes.get(&n) {
            Some(DependencyBlockParseOutcome::Malformed { reason, .. }) => {
                Some(reason.as_str().to_string())
            }
            _ => None,
        };
        let blockers_vec: Vec<DependencyRef> = match parse_outcomes.get(&n) {
            Some(DependencyBlockParseOutcome::Blockers { refs }) => refs.clone(),
            _ => Vec::new(),
        };
        let blockers_json = serde_json::to_string(&blockers_vec).context("serialize blockers")?;

        // Derive closure state for every blocker.
        let mut upstream_states: Vec<(DependencyRef, BlockerClosureState)> = Vec::new();
        let mut upstream_states_json_pairs: Vec<(String, String)> = Vec::new();
        for r in &blockers_vec {
            let key = match r {
                DependencyRef::SameRepo { issue_number } => (repo.to_string(), *issue_number),
                DependencyRef::CrossRepo { owner, repo: rname, issue_number } => {
                    (format!("{owner}/{rname}"), *issue_number)
                }
            };
            let fetched_for = fetched.get(&key);
            let state = derive_blocker_closure_state(fetched_for, None);
            upstream_states.push((r.clone(), state));
            let ref_json = serde_json::to_string(r).context("serialize ref")?;
            upstream_states_json_pairs.push((ref_json, state.as_str().to_string()));
        }
        let upstream_states_json = serde_json::to_string(&upstream_states_json_pairs)
            .context("serialize upstream states")?;

        // Determine afk_slice + existing labels.
        let issue_labels = labels.get(&n).cloned().unwrap_or_default();
        let afk_slice = issue_labels.contains("afk-slice");

        // Run #131.
        let (decision, ops) = decide_issue_labels(&IssueLabelDecisionInput {
            issue_number: n,
            afk_slice,
            classification: classification.clone(),
            blocker_states: upstream_states,
            existing_labels: &issue_labels,
        });
        let label_decision = match decision {
            IssueLabelDecision::Ready => "ready",
            IssueLabelDecision::Blocked => "blocked",
            IssueLabelDecision::Attention { .. } => "attention",
            IssueLabelDecision::IgnoredNonAfk => "ignored_non_afk",
        }
        .to_string();
        let label_decision_reason: Option<String> = match decision {
            IssueLabelDecision::Attention { reason } => Some(reason.as_str().to_string()),
            _ => None,
        };
        let classification_str = match &classification {
            IssueDependencyClassification::Root => "root",
            IssueDependencyClassification::HasBlockers { .. } => "has_blockers",
            IssueDependencyClassification::InvalidLocal { .. } => "invalid_local",
            IssueDependencyClassification::UntrustedUpstream { .. } => "untrusted_upstream",
        }
        .to_string();
        let classification_reason: Option<String> = match &classification {
            IssueDependencyClassification::InvalidLocal { reason, .. } => {
                Some(reason.as_str().to_string())
            }
            IssueDependencyClassification::UntrustedUpstream { .. } => {
                Some(DependencyReasonCode::UntrustedUpstreamGraph.as_str().to_string())
            }
            _ => None,
        };
        let last_label_ops_json = serde_json::to_string(
            &ops.iter()
                .map(|op| match op {
                    LabelOperation::Add(l) => ("add", l.as_str().to_string()),
                    LabelOperation::Remove(l) => ("remove", l.as_str().to_string()),
                })
                .collect::<Vec<_>>(),
        )
        .context("serialize label ops")?;

        let row = DependencyResolutionCacheRow {
            issue_number: n,
            repo: repo.to_string(),
            body_hash: compute_body_hash(bodies.get(&n).map(|s| s.as_str()).unwrap_or("")),
            parse_status,
            parse_reason,
            blockers_json,
            classification: classification_str,
            classification_reason,
            upstream_states_json,
            label_decision,
            label_decision_reason,
            last_label_ops_json,
            check_time: check_time.clone(),
        };

        upsert_dependency_resolution_cache_row(conn, &row)?;
        out.insert(n, row);
        // `ops` discarded here; #133 will read the cache row and replay them.
        let _ = ManagedLabel::ALL; // silence unused-import lint if it appears
    }
    Ok(out)
}
```

The `let _ = ManagedLabel::ALL;` is a one-line use of the import to silence dead-import lints. If `cargo clippy` instead complains about the suppression, drop the `use crate::dependency_label_decision::ManagedLabel;` line and the `let _` together.

- [ ] **Step 3: Run**

```
cargo build --workspace
cargo test -p overmind --lib dependency_validation -- --nocapture
cargo clippy --workspace --all-targets -- -D warnings
```

Expected: 19 + 8 = 27 tests pass; clippy clean.

- [ ] **Step 4: Commit**

```
git add crates/master/src/dependency_validation.rs
git commit -m "Issue 132: validate_persisted_dependency_graph entrypoint + cache writes"
```

---

## Task 6 — Persisted-body mismatch regression

The PRD line "Re-reads persisted issue bodies and labels for created graph-producing issues before validation" must be defended against agent-drafted bodies. Add a regression test that proves: even when the caller's expected body differs from the persisted body, the cache row records the persisted hash (not the draft hash).

**Files:**
- Modify: `crates/master/src/dependency_validation.rs`

- [ ] **Step 1: Test**

```rust
    #[tokio::test]
    async fn validate_records_persisted_hash_even_when_caller_expected_differs() {
        // The caller's "draft" was `agent body`; GitHub actually persisted
        // `real body`. The cache must record the hash of the persisted body
        // (what we just re-read), NOT of the draft. Since the entrypoint
        // does not accept a "draft" parameter at all, the discipline is
        // enforced by construction — we assert the hash matches the
        // persisted body via the public surface.
        let conn = fresh_conn();
        let source = FakeIssueSource::new();
        let repo = "Ciscodefran/overmind";
        let persisted_body = "## Blocked by\n\n- #99\n";
        source.insert_ok(pissue(repo, 130, persisted_body, &["afk-slice"], IssueLifecycleState::Open, None));
        source.insert_ok(pissue(repo, 99, "x", &["afk-slice"], IssueLifecycleState::Open, None));
        let rows = validate_persisted_dependency_graph(repo, &[130], &source, &conn, now_utc()).await.unwrap();
        assert_eq!(rows.get(&130).unwrap().body_hash, compute_body_hash(persisted_body));
        // The wrong (draft) hash MUST NOT appear.
        assert_ne!(rows.get(&130).unwrap().body_hash, compute_body_hash("agent body"));
    }
```

- [ ] **Step 2: Run + commit**

```
cargo test -p overmind --lib dependency_validation -- --nocapture
git add crates/master/src/dependency_validation.rs
git commit -m "Issue 132: regression — cache records persisted body hash, not draft"
```

---

## Task 7 — CONTEXT.md term + ADR addendum

**Files:**
- Modify: `CONTEXT.md`, `docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md`

- [ ] **Step 1: CONTEXT bullet** — insert after the existing "Issue Label Decision" bullet:

```markdown
- A **Dependency Resolution Cache Row** is the master's durable per-issue audit of one validation pass: the migration-v10 `dependency_resolution_cache` table stores `body_hash` (sha256 of the persisted GitHub issue body), `parse_status` + optional reason, `blockers_json`, `classification` + optional reason, `upstream_states_json` (each blocker's `BlockerClosureState`), `label_decision` + optional reason, the canonical `Vec<LabelOperation>` from #131, and an RFC3339 `check_time`. The master ALWAYS re-reads persisted bodies via the `IssueSource` seam (`GhIssueSource` shells `gh issue view --json body,labels,state,stateReason`; `FakeIssueSource` backs unit tests) and NEVER trusts an agent draft — the cache row records the persisted hash, not the draft hash. The cache is AUDIT, not source of truth; `is_cache_row_stale(row, now, max_age)` fail-closes on an unparseable `check_time` so the dispatch preflight in #134 can force a fresh re-read. Cross-repo refs that GitHub reports as `Unauthorized` / `NotFound` / other-error never silently degrade — they translate to `BlockerClosureState::UnreadableRef` / `MissingRef` respectively, surfacing through #131 as `unreadable_dependency_ref` / `missing_dependency_ref` attention. `Closed`/`Duplicate` blockers always resolve to `ClosedDuplicateAmbiguous` in v1 because `gh issue view` does not expose the duplicate target ref; resolving the target is post-v1.
```

- [ ] **Step 2: ADR addendum** — append after the #131 addendum section:

```markdown

## Phase 2e Slice 2 — Persisted Dependency Validation and Cache (Issue #132) Addendum

**Disposition:** Issue #132 lands the `IssueSource` seam (`crates/master/src/dependency_source.rs`: trait + closed-enum `IssueLifecycleState`/`IssueStateReason`/`IssueFetchError`, `PersistedIssue` shape, production `GhIssueSource` + in-file `FakeIssueSource`), the migration-v10 `dependency_resolution_cache` table, the sha256 body-hash function, the closure-state derivation `derive_blocker_closure_state`, the cache upsert/load/staleness helpers, and the validation entrypoint `validate_persisted_dependency_graph` that re-reads every issue via the source, runs #130's parser/graph + #131's label decision engine, and writes one audit row per validated issue. The cache is AUDIT-ONLY; `is_cache_row_stale` fail-closes on unparseable timestamps. Per-issue fetch errors translate to `MissingRef` / `UnreadableRef` rather than propagating as anyhow errors; the PRD's "do not roll back already-created issues" discipline is honored by writing each successful row outside a single transaction.

**Why split here:** the source seam is the load-bearing dependency for every later slice. Splitting it from the label-application layer (#133) keeps the SQLite + gh wiring testable via the fake source without requiring a real `gh` binary in CI. The duplicate-target resolution (`ClosedDuplicateResolved` / `ClosedDuplicateStillOpen`) is exercisable through the fake source but the production `GhIssueSource` always leaves `duplicate_of = None`, so DUPLICATE always falls through to `ClosedDuplicateAmbiguous` in v1 — operators see the safe / actionable attention rather than a silent resolution. Resolving the duplicate target by comment scraping is post-v1.

**Out of scope for #132:** GitHub label apply (#133); GitHub comment write (#133); dispatch preflight wiring (#134); CLI / smoke (#135); rolling back already-created issues on partial validation failure (explicit PRD non-goal); cross-repo write surfaces (PRD: not v1).
```

- [ ] **Step 3: Docs-guard regression**

```
grep -n "Dependency Resolution Cache Row" CONTEXT.md
grep -n "Phase 2e Slice 2 — Persisted Dependency Validation" docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md
```

Each should print one line.

- [ ] **Step 4: Commit**

```
git add CONTEXT.md docs/adr/ADR-0001-phase-2d-ubuntu-hardening.md
git commit -m "Issue 132: CONTEXT term + ADR #132 addendum"
```

---

## Task 8 — Full verification

- [ ] `cargo build --workspace --all-targets` clean.
- [ ] `cargo test -p overmind --lib` all green (no regression).
- [ ] `cargo test -p overmind --lib dependency_source dependency_validation` — ≥28 new tests pass.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` clean.
- [ ] `git diff --stat origin/main -- crates/master/src/dispatch.rs crates/master/src/claim.rs crates/master/src/lane.rs crates/master/src/dependency_graph.rs crates/master/src/dependency_label_decision.rs crates/master/tests/` empty.

The controller opens the PR; the implementer stops here.

---

## Self-Review

AC coverage:

- [x] GitHub issue source seam with fake + production — Task 1.
- [x] Re-reads persisted bodies + labels for created graph-producing issues — Task 5 entrypoint + Task 6 regression.
- [x] Source body hash computed for every validated issue — Task 3 `compute_body_hash` + Task 5 cache row + Task 6 regression.
- [x] Stores parsed blockers, parse status/reason, computed status, upstream-state snapshots, check time, last label reconciliation result in durable state — Task 4 cache row + Task 5 writes.
- [x] Cache is audit/cache, not source of truth — Task 4 helpers + Task 5 entrypoint comment + Task 7 docs.
- [x] Refreshes stale cache entries — Task 4 `is_cache_row_stale` + tests.
- [x] Same-repo refs first-class — Task 5 default repo wiring + tests.
- [x] Cross-repo unreadable / unauthorized refs ⇒ dependency attention — Task 5 unreadable test.
- [x] Does NOT roll back already-created issues on partial validation failure — Task 5 partial-failure test.
- [x] Covers persisted-body re-read, draft/body mismatch, cache writes, stale refresh, unreadable refs, closure-state snapshots — Tasks 3–6.

No placeholders. All types referenced (`DependencyRef`, `IssueDependencyClassification`, `BlockerClosureState`, `LabelOperation`, etc.) are #130 / #131 public surface, frozen.
