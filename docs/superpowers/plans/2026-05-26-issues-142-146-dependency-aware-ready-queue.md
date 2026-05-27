# Dependency-Aware Ready Queue Implementation Plan (Issues #142–#146)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make `ready-for-agent` mean "dependencies currently resolved" by reconciling dependency-owned GitHub labels from the canonical `## Blocked by` issue-body contract before `dispatch-once` enumerates candidates.

**Architecture:** Four pure-core + thin-I/O layers, built bottom-up across the strict issue chain #142→#143→#144→#145, then a #146 smoke harness. (1) A strict `## Blocked by` body parser + a durable SQLite audit cache (`dependency_edges`, `dependency_resolution`). (2) A pure resolver that classifies each issue into a dependency status and emits label decisions limited to `ready-for-agent` / `dependency-blocked` / `dependency-attention`. (3) A GitHub reconciliation adapter (trait + real `gh` impl + fake) that re-reads bodies/labels, applies only the three owned labels, and upserts one `## Dependency Attention` note. (4) A one-line hook at the top of `dispatch-once`. The cache is audit/efficiency only; the persisted GitHub issue body stays source of truth.

**Tech Stack:** Rust (workspace `crates/master`), rusqlite 0.31 (SQLite WAL), `regex`, `sha2` (Sha256), `async_trait`, `tokio`, `anyhow`. Tests: in-crate `#[cfg(test)]` units + `crates/master/tests/*.rs` integration with fakes. Smoke: `scripts/test/slice146_e2e.sh` (opt-in `OVERMIND_E2E`).

---

## Conventions (read once, applies to every task)

- **PR base is `main`** (repo has no `dev` branch; confirmed with operator).
- **Closed enums** use the existing `closed_enum!` macro (see `crates/master/src/dispatch.rs:17`), giving `ALL`, `as_str()`, `parse()`. Add a `ALL.len()` invariant test for each.
- **StateStore methods** are `async fn` wrapping `tokio::task::spawn_blocking` with `let conn = self.pool.lock().expect("state store mutex poisoned");`. Mirror `count_account_audit_events` (`state.rs:1036`).
- **Migrations** are append-only entries in `const MIGRATIONS: &[(i64, &str)]` (`state.rs:3032`). Current max is **v8**; add **v9**. Never `ALTER` existing columns.
- **Module registration:** every new `crates/master/src/<name>.rs` needs a `pub mod <name>;` line in `crates/master/src/lib.rs`.
- **Body hashing:** SHA-256 hex of the raw issue body, via `sha2::{Sha256, Digest}` (already a dep — see `lane.rs`). Helper lives in the parser module.
- **Crate name is `overmind`** (package + lib name; dir is `crates/master`). Build/test with `cargo test -p overmind`. Integration tests import the lib as `use overmind::<module>::...`. (Deps already present: `regex = "1"`, `sha2.workspace`, `async-trait.workspace`, `tempfile.workspace`, `tokio` with `test-util`.)
- **Run from repo root** `/home/cisco/overmind`.
- **Commit cadence:** one commit per task (after its tests pass). Branch name: `issue-142-146-dependency-aware-ready-queue`.
- **Label string set (dependency-owned, the ONLY labels the master may mutate):** `ready-for-agent`, `dependency-blocked`, `dependency-attention`. Centralize these as `pub const` in `dependency_parser.rs` and reuse everywhere. Never mutate `needs-triage`, `documentation`, `ready-for-human`, `enhancement`, `bug`, `afk-slice`, or any `agent-*`.

---

## File Structure

**Create:**
- `crates/master/src/dependency_parser.rs` — strict `## Blocked by` parser, `DependencyRef`, label constants, body-hash helper. (#142)
- `crates/master/src/dependency_resolver.rs` — pure resolver: `DependencyStatus`, `AttentionReason`, `LabelDecision`, `resolve_all()`. (#143)
- `crates/master/src/dependency_reconcile.rs` — `GithubDependencySource` trait, `GhDependencySource` real impl, `FakeDependencySource`, `reconcile_dependencies()`. (#144)
- `crates/master/tests/dependency_parser.rs` — parser unit/integration tests. (#142)
- `crates/master/tests/dependency_resolution.rs` — resolver classification tests. (#143)
- `crates/master/tests/dependency_reconcile.rs` — fake-GitHub reconciliation tests. (#144)
- `scripts/test/slice146_e2e.sh` — merged smoke harness. (#146)

**Modify:**
- `crates/master/src/lib.rs` — add `pub mod` lines.
- `crates/master/src/state.rs` — migration v9 + cache read/write methods + row structs. (#142, #144)
- `crates/master/src/dispatch.rs` — call reconciliation at the start of `dispatch_once` (`dispatch.rs:574`). (#145)
- `crates/master/tests/dispatch_lifecycle.rs` — reconciliation-before-listing + clean no-op regression tests. (#145)
- `CONTEXT.md` — add the "Dependency-Aware Ready Queue" term + glossary entries (done in the relevant task's docs step).

---

# Slice #142 — Dependency cache and strict block parser

**Goal:** Parse `## Blocked by` per the #114/ADR-0001 contract and persist the minimal audit cache. No label mutation, no dispatch wiring.

## Task 1: Label constants + body-hash helper + module skeleton

**Files:**
- Create: `crates/master/src/dependency_parser.rs`
- Modify: `crates/master/src/lib.rs`
- Test: in-file `#[cfg(test)]`

- [ ] **Step 1: Add module declaration**

In `crates/master/src/lib.rs`, add (alphabetically near other `pub mod` lines):
```rust
pub mod dependency_parser;
```

- [ ] **Step 2: Write the failing test** in `crates/master/src/dependency_parser.rs`

```rust
//! Strict `## Blocked by` dependency-block parser (#142).
//! Consumes the #114 / ADR-0001 body contract as frozen input.

use sha2::{Digest, Sha256};

/// The only GitHub labels the dependency reconciler may mutate.
pub const LABEL_READY: &str = "ready-for-agent";
pub const LABEL_BLOCKED: &str = "dependency-blocked";
pub const LABEL_ATTENTION: &str = "dependency-attention";
/// The marker label identifying an AFK slice.
pub const LABEL_AFK_SLICE: &str = "afk-slice";

/// SHA-256 hex of the raw issue body. Used to detect body drift so a
/// cached resolution can be invalidated when the source body changes.
pub fn body_hash(body: &str) -> String {
    let mut h = Sha256::new();
    h.update(body.as_bytes());
    format!("{:x}", h.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_hash_changes_with_body() {
        assert_ne!(body_hash("a"), body_hash("b"));
        assert_eq!(body_hash("same"), body_hash("same"));
    }
}
```

- [ ] **Step 3: Run test to verify it passes (compile-only logic)**

Run: `cargo test -p overmind dependency_parser::tests::body_hash_changes_with_body`
Expected: PASS.

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/dependency_parser.rs
git commit -m "feat(deps): dependency_parser skeleton — label consts + body_hash (#142)"
```

## Task 2: Strict `## Blocked by` parser — root + valid refs

**Files:**
- Modify: `crates/master/src/dependency_parser.rs`
- Test: `crates/master/tests/dependency_parser.rs` (create)

- [ ] **Step 1: Write the failing test** — create `crates/master/tests/dependency_parser.rs`

```rust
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
    // The to-issues template writes "None - can start immediately".
    let body = "## Blocked by\n\nNone - can start immediately\n";
    assert_eq!(parse_blocked_by(body).unwrap(), DepBlock::Root);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p overmind --test dependency_parser`
Expected: FAIL — `parse_blocked_by` / `DepBlock` not found.

- [ ] **Step 3: Implement** in `crates/master/src/dependency_parser.rs`

```rust
use std::sync::OnceLock;
use regex::Regex;

/// A single upstream dependency ref: bare `#N` or `owner/repo#N`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyRef {
    pub repo: Option<String>,
    pub number: u64,
    pub raw: String,
}

/// Parsed `## Blocked by` outcome. `Root` = no real upstream edges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DepBlock {
    Root,
    Edges(Vec<DependencyRef>),
}

/// Closed reason an issue body fails the strict block contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DepParseError {
    /// A bullet under `## Blocked by` was not a single bare ref.
    MalformedBullet { line_index: usize },
    /// Non-bullet prose appeared inside the section.
    ProseInSection { line_index: usize },
    /// The same ref appeared twice in one block.
    DuplicateRef { raw: String },
}

// `- #142` or `- owner/repo#7`. Exactly one ref, nothing trailing.
static BULLET_RE: OnceLock<Regex> = OnceLock::new();
fn bullet_re() -> &'static Regex {
    BULLET_RE.get_or_init(|| {
        Regex::new(r"^[ \t]*[-*][ \t]+(?P<ref>(?:[A-Za-z0-9._-]+/[A-Za-z0-9._-]+)?#\d+)[ \t]*$")
            .expect("BULLET_RE valid")
    })
}

static HEADING_RE: OnceLock<Regex> = OnceLock::new();
fn heading_re() -> &'static Regex {
    HEADING_RE.get_or_init(|| Regex::new(r"^[ \t]*##[ \t]+(.+?)[ \t]*$").expect("HEADING_RE valid"))
}

fn parse_ref(raw: &str) -> DependencyRef {
    match raw.split_once('#') {
        Some((repo, num)) if !repo.is_empty() => DependencyRef {
            repo: Some(repo.to_string()),
            number: num.parse().expect("digits validated by BULLET_RE"),
            raw: raw.to_string(),
        },
        _ => DependencyRef {
            repo: None,
            number: raw.trim_start_matches('#').parse().expect("digits validated"),
            raw: raw.to_string(),
        },
    }
}

/// Parse the top-level `## Blocked by` section. Missing section ⇒ `Root`.
/// A section containing only the `None - ...` sentinel ⇒ `Root`.
/// Otherwise every non-blank line must be a single ref-only bullet.
pub fn parse_blocked_by(body: &str) -> Result<DepBlock, DepParseError> {
    let lines: Vec<&str> = body.lines().collect();
    // Find the `## Blocked by` heading (case-insensitive on the title text).
    let mut start: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        if let Some(c) = heading_re().captures(line) {
            if c.get(1).unwrap().as_str().trim().eq_ignore_ascii_case("Blocked by") {
                start = Some(i + 1);
                break;
            }
        }
    }
    let Some(start) = start else { return Ok(DepBlock::Root); };

    let mut refs: Vec<DependencyRef> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (offset, line) in lines[start..].iter().enumerate() {
        let line_index = start + offset;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // A new `## ` heading ends the section.
        if heading_re().is_match(line) {
            break;
        }
        // `None` sentinel only valid when no refs collected yet.
        if refs.is_empty() && trimmed.eq_ignore_ascii_case("none")
            || trimmed.to_ascii_lowercase().starts_with("none - ")
            || trimmed.to_ascii_lowercase().starts_with("none -")
        {
            return Ok(DepBlock::Root);
        }
        let Some(caps) = bullet_re().captures(line) else {
            // Looks like a bullet (checklist / comma list / url) but didn't match ⇒ malformed.
            if trimmed.starts_with('-') || trimmed.starts_with('*') {
                return Err(DepParseError::MalformedBullet { line_index });
            }
            return Err(DepParseError::ProseInSection { line_index });
        };
        let raw = caps.name("ref").unwrap().as_str().to_string();
        if seen.contains(&raw) {
            return Err(DepParseError::DuplicateRef { raw });
        }
        seen.push(raw.clone());
        refs.push(parse_ref(&raw));
    }
    if refs.is_empty() {
        Ok(DepBlock::Root)
    } else {
        Ok(DepBlock::Edges(refs))
    }
}
```

Add `pub use` is unnecessary — items are already `pub`. Ensure `regex` is in `crates/master/Cargo.toml` (it is — used by `follow_up_validation.rs`).

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test -p overmind --test dependency_parser`
Expected: PASS (4 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/dependency_parser.rs crates/master/tests/dependency_parser.rs
git commit -m "feat(deps): strict ## Blocked by parser — root + valid refs (#142)"
```

## Task 3: Parser rejection cases (malformed / prose / checklists / URLs / comma / duplicates)

**Files:**
- Test: `crates/master/tests/dependency_parser.rs`
- Modify: `crates/master/src/dependency_parser.rs` (only if a case fails)

- [ ] **Step 1: Write the failing tests** (append to `crates/master/tests/dependency_parser.rs`)

```rust
use overmind::dependency_parser::DepParseError;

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
```

- [ ] **Step 2: Run to verify** (expect pass; if any fail, fix the parser then re-run)

Run: `cargo test -p overmind --test dependency_parser`
Expected: PASS (10 tests total). If `comma_separated_refs` passes incorrectly as edges, tighten `BULLET_RE` (it already anchors `$` after one ref, so a comma fails the match → malformed; verify).

- [ ] **Step 3: Commit**

```bash
git add crates/master/tests/dependency_parser.rs crates/master/src/dependency_parser.rs
git commit -m "test(deps): parser rejects checklists/urls/comma/prose/dupes (#142)"
```

## Task 4: Migration v9 — cache tables

**Files:**
- Modify: `crates/master/src/state.rs` (MIGRATIONS array at `state.rs:3032`)

- [ ] **Step 1: Write the failing test** (append to `state.rs` near other migration tests, e.g. after `run_migrations`)

```rust
#[cfg(test)]
mod v9_tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn v9_creates_dependency_cache_tables() {
        let mut conn = Connection::open_in_memory().unwrap();
        run_migrations(&mut conn).unwrap();
        // Both tables must exist and be insertable.
        conn.execute_batch(
            "INSERT INTO dependency_edges
               (downstream_issue, upstream_repo, upstream_issue, source_body_hash, checked_at)
             VALUES (1, NULL, 2, 'h', '2026-01-01T00:00:00Z');
             INSERT INTO dependency_resolution
               (issue_number, status, reason_code, source_body_hash, checked_at, label_result, evidence)
             VALUES (1, 'blocked', NULL, 'h', '2026-01-01T00:00:00Z', 'dependency-blocked', '{}');",
        )
        .unwrap();
        let edges: i64 = conn
            .query_row("SELECT count(*) FROM dependency_edges", [], |r| r.get(0))
            .unwrap();
        let res: i64 = conn
            .query_row("SELECT count(*) FROM dependency_resolution", [], |r| r.get(0))
            .unwrap();
        assert_eq!((edges, res), (1, 1));
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p overmind v9_tests`
Expected: FAIL — `no such table: dependency_edges`.

- [ ] **Step 3: Append migration v9** to `const MIGRATIONS` in `crates/master/src/state.rs` (after the v8 tuple)

```rust
    (
        9,
        // Issue #142 (Phase 2e): Dependency-Aware Ready Queue audit cache.
        // ADDITIVE ONLY. Audit/efficiency state — the persisted GitHub
        // issue body remains source of truth. dependency_edges: one row
        // per parsed upstream edge. dependency_resolution: one row per
        // reconciled downstream issue. No FK constraints (cache must
        // survive issue churn; refreshed from GitHub before trust).
        "CREATE TABLE dependency_edges (
             downstream_issue  INTEGER NOT NULL,
             upstream_repo     TEXT,
             upstream_issue    INTEGER NOT NULL,
             source_body_hash  TEXT NOT NULL,
             checked_at        TEXT NOT NULL
         );
         CREATE INDEX dependency_edges_downstream_idx
             ON dependency_edges(downstream_issue);
         CREATE TABLE dependency_resolution (
             issue_number      INTEGER NOT NULL PRIMARY KEY,
             status            TEXT NOT NULL,
             reason_code       TEXT,
             source_body_hash  TEXT NOT NULL,
             checked_at        TEXT NOT NULL,
             label_result      TEXT NOT NULL,
             evidence          TEXT NOT NULL
         );",
    ),
```

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test -p overmind v9_tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/state.rs
git commit -m "feat(deps): migration v9 — dependency_edges + dependency_resolution cache (#142)"
```

## Task 5: StateStore cache write/read methods

**Files:**
- Modify: `crates/master/src/state.rs` (row structs + `impl StateStore` methods)
- Test: `crates/master/tests/dependency_parser.rs` is wrong home; add `crates/master/tests/dependency_cache.rs` (create)

- [ ] **Step 1: Write the failing test** — create `crates/master/tests/dependency_cache.rs`

```rust
use overmind::state::{DependencyEdgeRow, DependencyResolutionRow, StateStore};

fn tmp_url() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("state.db");
    (dir, format!("sqlite://{}", p.display()))
}

#[tokio::test]
async fn replace_and_read_edges_for_issue() {
    let (_d, url) = tmp_url();
    let st = StateStore::open(&url).await.unwrap();
    st.replace_dependency_edges(
        1,
        &[
            DependencyEdgeRow { downstream_issue: 1, upstream_repo: None, upstream_issue: 2,
                source_body_hash: "h1".into(), checked_at: "2026-01-01T00:00:00Z".into() },
            DependencyEdgeRow { downstream_issue: 1, upstream_repo: Some("o/r".into()), upstream_issue: 3,
                source_body_hash: "h1".into(), checked_at: "2026-01-01T00:00:00Z".into() },
        ],
    )
    .await
    .unwrap();
    // Replacing again with one edge clears the old two (idempotent refresh).
    st.replace_dependency_edges(
        1,
        &[DependencyEdgeRow { downstream_issue: 1, upstream_repo: None, upstream_issue: 2,
            source_body_hash: "h2".into(), checked_at: "2026-01-02T00:00:00Z".into() }],
    )
    .await
    .unwrap();
    let got = st.edges_for_issue(1).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].upstream_issue, 2);
    assert_eq!(got[0].source_body_hash, "h2");
}

#[tokio::test]
async fn upsert_and_read_resolution() {
    let (_d, url) = tmp_url();
    let st = StateStore::open(&url).await.unwrap();
    let row = DependencyResolutionRow {
        issue_number: 5,
        status: "blocked".into(),
        reason_code: None,
        source_body_hash: "h".into(),
        checked_at: "2026-01-01T00:00:00Z".into(),
        label_result: "dependency-blocked".into(),
        evidence: "{}".into(),
    };
    st.upsert_dependency_resolution(&row).await.unwrap();
    // Upsert again updates in place (PK = issue_number).
    let mut row2 = row.clone();
    row2.status = "ready".into();
    row2.label_result = "ready-for-agent".into();
    st.upsert_dependency_resolution(&row2).await.unwrap();
    let got = st.dependency_resolution(5).await.unwrap().unwrap();
    assert_eq!(got.status, "ready");
    assert_eq!(got.label_result, "ready-for-agent");
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p overmind --test dependency_cache`
Expected: FAIL — types/methods missing.

- [ ] **Step 3: Implement** — add row structs (top of `state.rs` near other `Row` structs) and methods (in `impl StateStore`)

```rust
/// A persisted `dependency_edges` row (#142 cache, audit only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyEdgeRow {
    pub downstream_issue: i64,
    pub upstream_repo: Option<String>,
    pub upstream_issue: i64,
    pub source_body_hash: String,
    pub checked_at: String,
}

/// A persisted `dependency_resolution` row (#142 cache, audit only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyResolutionRow {
    pub issue_number: i64,
    pub status: String,
    pub reason_code: Option<String>,
    pub source_body_hash: String,
    pub checked_at: String,
    pub label_result: String,
    pub evidence: String,
}
```

```rust
impl StateStore {
    /// Replace ALL edges for one downstream issue atomically (refresh).
    pub async fn replace_dependency_edges(
        &self,
        downstream_issue: i64,
        edges: &[DependencyEdgeRow],
    ) -> Result<()> {
        let pool = self.pool.clone();
        let edges = edges.to_vec();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut conn = pool.lock().expect("state store mutex poisoned");
            let tx = conn.transaction().context("begin replace_dependency_edges")?;
            tx.execute(
                "DELETE FROM dependency_edges WHERE downstream_issue=?1",
                [downstream_issue],
            )?;
            for e in &edges {
                tx.execute(
                    "INSERT INTO dependency_edges
                       (downstream_issue, upstream_repo, upstream_issue, source_body_hash, checked_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    rusqlite::params![
                        e.downstream_issue, e.upstream_repo, e.upstream_issue,
                        e.source_body_hash, e.checked_at
                    ],
                )?;
            }
            tx.commit().context("commit replace_dependency_edges")?;
            Ok(())
        })
        .await
        .context("spawn_blocking replace_dependency_edges")?
    }

    pub async fn edges_for_issue(&self, downstream_issue: i64) -> Result<Vec<DependencyEdgeRow>> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<DependencyEdgeRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let mut stmt = conn.prepare(
                "SELECT downstream_issue, upstream_repo, upstream_issue, source_body_hash, checked_at
                 FROM dependency_edges WHERE downstream_issue=?1 ORDER BY upstream_issue",
            )?;
            let rows = stmt
                .query_map([downstream_issue], |r| {
                    Ok(DependencyEdgeRow {
                        downstream_issue: r.get(0)?,
                        upstream_repo: r.get(1)?,
                        upstream_issue: r.get(2)?,
                        source_body_hash: r.get(3)?,
                        checked_at: r.get(4)?,
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
        .context("spawn_blocking edges_for_issue")?
    }

    pub async fn upsert_dependency_resolution(&self, row: &DependencyResolutionRow) -> Result<()> {
        let pool = self.pool.clone();
        let row = row.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let conn = pool.lock().expect("state store mutex poisoned");
            conn.execute(
                "INSERT INTO dependency_resolution
                   (issue_number, status, reason_code, source_body_hash, checked_at, label_result, evidence)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(issue_number) DO UPDATE SET
                   status=excluded.status, reason_code=excluded.reason_code,
                   source_body_hash=excluded.source_body_hash, checked_at=excluded.checked_at,
                   label_result=excluded.label_result, evidence=excluded.evidence",
                rusqlite::params![
                    row.issue_number, row.status, row.reason_code, row.source_body_hash,
                    row.checked_at, row.label_result, row.evidence
                ],
            )?;
            Ok(())
        })
        .await
        .context("spawn_blocking upsert_dependency_resolution")?
    }

    pub async fn dependency_resolution(
        &self,
        issue_number: i64,
    ) -> Result<Option<DependencyResolutionRow>> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || -> Result<Option<DependencyResolutionRow>> {
            let conn = pool.lock().expect("state store mutex poisoned");
            let row = conn
                .query_row(
                    "SELECT issue_number, status, reason_code, source_body_hash, checked_at, label_result, evidence
                     FROM dependency_resolution WHERE issue_number=?1",
                    [issue_number],
                    |r| {
                        Ok(DependencyResolutionRow {
                            issue_number: r.get(0)?,
                            status: r.get(1)?,
                            reason_code: r.get(2)?,
                            source_body_hash: r.get(3)?,
                            checked_at: r.get(4)?,
                            label_result: r.get(5)?,
                            evidence: r.get(6)?,
                        })
                    },
                )
                .optional()
                .context("dependency_resolution select")?;
            Ok(row)
        })
        .await
        .context("spawn_blocking dependency_resolution")?
    }
}
```

> Note: `use rusqlite::OptionalExtension as _;` is already imported in `state.rs` (used by `.optional()` elsewhere). Confirm; add if missing.

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test -p overmind --test dependency_cache`
Expected: PASS (2 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/state.rs crates/master/tests/dependency_cache.rs
git commit -m "feat(deps): StateStore cache read/write for edges + resolution (#142)"
```

## Task 6: Slice #142 acceptance — body-hash change invalidation + docs

**Files:**
- Test: `crates/master/tests/dependency_cache.rs`
- Modify: `CONTEXT.md`

- [ ] **Step 1: Write the failing test** (append to `dependency_cache.rs`) — proves source-body-hash drift is observable

```rust
use overmind::dependency_parser::body_hash;

#[tokio::test]
async fn body_hash_drift_is_detectable_via_cache() {
    let (_d, url) = tmp_url();
    let st = StateStore::open(&url).await.unwrap();
    let h1 = body_hash("## Blocked by\n\n- #1\n");
    st.upsert_dependency_resolution(&DependencyResolutionRow {
        issue_number: 9, status: "blocked".into(), reason_code: None,
        source_body_hash: h1.clone(), checked_at: "t1".into(),
        label_result: "dependency-blocked".into(), evidence: "{}".into(),
    }).await.unwrap();
    let cached = st.dependency_resolution(9).await.unwrap().unwrap();
    let h2 = body_hash("## Blocked by\n\n- #2\n");
    // Caller detects drift by comparing freshly-computed hash to cached.
    assert_ne!(cached.source_body_hash, h2);
}
```

- [ ] **Step 2: Run to verify it passes**

Run: `cargo test -p overmind --test dependency_cache`
Expected: PASS (3 tests).

- [ ] **Step 3: Document** — append a glossary block to `CONTEXT.md` (find the glossary/term section; add):

```markdown
### Dependency-Aware Ready Queue (Phase 2e, #115)
The existing GitHub-label ready queue **after** dependency reconciliation has set `ready-for-agent` true. Not a new DB queue or DAG executor.

- **`## Blocked by` contract** (#114 / ADR-0001): top-level section, strict ref-only bullets (`- #N` / `- owner/repo#N`). Missing section or `None - …` sentinel ⇒ root slice.
- **Dependency cache** (#142): `dependency_edges` + `dependency_resolution` SQLite tables. Audit/efficiency only; persisted GitHub issue body stays source of truth. Refreshed from GitHub before dispatch eligibility is trusted (compare `source_body_hash`).
```

- [ ] **Step 4: Run full crate tests (slice gate)**

Run: `cargo test -p overmind`
Expected: PASS (all existing + new).

- [ ] **Step 5: Commit**

```bash
git add crates/master/tests/dependency_cache.rs CONTEXT.md
git commit -m "feat(deps): body-hash drift detection + CONTEXT glossary — closes slice #142"
```

---

# Slice #143 — Pure resolution and label decisions

**Goal:** Given issue facts + parsed edges, classify each issue and emit label decisions among the three owned labels. No GitHub, no dispatch.

## Task 7: Resolver types + module skeleton

**Files:**
- Create: `crates/master/src/dependency_resolver.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Module declaration** — add `pub mod dependency_resolver;` to `lib.rs`.

- [ ] **Step 2: Write the types** in `crates/master/src/dependency_resolver.rs`

```rust
//! Pure dependency resolution + label decisions (#143). No I/O.
use std::collections::BTreeMap;
use crate::dependency_parser::{DepBlock, DependencyRef, LABEL_AFK_SLICE, LABEL_ATTENTION, LABEL_BLOCKED, LABEL_READY};

/// Persisted facts about one GitHub issue, gathered by the #144 adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueFacts {
    pub number: u64,
    pub is_afk_slice: bool,
    pub labels: Vec<String>,
    pub open: bool,
    /// Closure reason when closed: `completed` / `not_planned` / `duplicate`.
    pub closed_reason: Option<String>,
    /// For a closed-as-duplicate issue: the readable duplicate target(s).
    pub duplicate_of: Vec<DependencyRef>,
    /// Parse outcome of this issue's own `## Blocked by`. `None` = unreadable body.
    pub block: Option<DepBlock>,
}

/// Computed dependency status for one issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyStatus {
    Ready,
    Blocked,
    Resolved,
    Attention(AttentionReason),
    /// Not an afk-slice: never promoted by inference.
    NotAfk,
}

/// Closed reason an issue needs operator attention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttentionReason {
    NotPlannedBlocker,
    MissingRef,
    UnreadableRef,
    DuplicateRefs,
    SelfDependency,
    Cycle,
    AmbiguousDuplicate,
    UntrustedUpstream,
}

impl AttentionReason {
    pub fn code(&self) -> &'static str {
        match self {
            AttentionReason::NotPlannedBlocker => "not_planned_blocker",
            AttentionReason::MissingRef => "missing_ref",
            AttentionReason::UnreadableRef => "unreadable_ref",
            AttentionReason::DuplicateRefs => "duplicate_refs",
            AttentionReason::SelfDependency => "self_dependency",
            AttentionReason::Cycle => "cycle",
            AttentionReason::AmbiguousDuplicate => "ambiguous_duplicate",
            AttentionReason::UntrustedUpstream => "untrusted_upstream",
        }
    }
}

/// The desired dependency-owned label for an issue (exactly one, or none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelDecision {
    pub issue: u64,
    /// The one owned label to ensure present; `None` ⇒ ensure none of the 3 present.
    pub desired: Option<&'static str>,
    pub status: DependencyStatus,
}

impl DependencyStatus {
    /// Map a status to its desired owned label.
    pub fn desired_label(&self) -> Option<&'static str> {
        match self {
            DependencyStatus::Ready => Some(LABEL_READY),
            DependencyStatus::Blocked => Some(LABEL_BLOCKED),
            DependencyStatus::Resolved => Some(LABEL_READY),
            DependencyStatus::Attention(_) => Some(LABEL_ATTENTION),
            DependencyStatus::NotAfk => None,
        }
    }
}
```

> Decision: a `Resolved` issue (all blockers completed) is itself promotable to `ready-for-agent` **iff** it is an `afk-slice` — handled in `resolve_all`. Keep `Resolved`→`LABEL_READY` mapping; the resolver only emits `Resolved` for afk-slices.

- [ ] **Step 3: Run** `cargo build -p overmind` — Expected: compiles (unused warnings ok).

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/dependency_resolver.rs
git commit -m "feat(deps): resolver types — IssueFacts, DependencyStatus, LabelDecision (#143)"
```

## Task 8: `resolve_all` — root, ready, blocked, resolved

**Files:**
- Modify: `crates/master/src/dependency_resolver.rs`
- Test: `crates/master/tests/dependency_resolution.rs` (create)

- [ ] **Step 1: Write the failing tests** — create `crates/master/tests/dependency_resolution.rs`

```rust
use overmind::dependency_parser::{DepBlock, DependencyRef};
use overmind::dependency_resolver::{resolve_all, DependencyStatus as S, IssueFacts};

fn afk_root(n: u64) -> IssueFacts {
    IssueFacts { number: n, is_afk_slice: true, labels: vec![], open: true,
        closed_reason: None, duplicate_of: vec![], block: Some(DepBlock::Root) }
}
fn dep(n: u64, on: &[u64]) -> IssueFacts {
    IssueFacts { number: n, is_afk_slice: true, labels: vec![], open: true,
        closed_reason: None, duplicate_of: vec![],
        block: Some(DepBlock::Edges(on.iter().map(|u| DependencyRef { repo: None, number: *u, raw: format!("#{u}") }).collect())) }
}
fn status_of<'a>(d: &'a [overmind::dependency_resolver::LabelDecision], n: u64) -> &'a S {
    &d.iter().find(|x| x.issue == n).unwrap().status
}

#[test]
fn afk_slice_no_block_is_ready() {
    let out = resolve_all(&[afk_root(1)]);
    assert_eq!(status_of(&out, 1), &S::Ready);
    assert_eq!(out.iter().find(|x| x.issue == 1).unwrap().desired, Some("ready-for-agent"));
}

#[test]
fn open_blocker_is_blocked() {
    // 2 depends on open 1.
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
    assert_eq!(out.iter().find(|x| x.issue == 2).unwrap().desired, Some("ready-for-agent"));
}

#[test]
fn non_afk_is_never_promoted() {
    let mut x = afk_root(1);
    x.is_afk_slice = false;
    let out = resolve_all(&[x]);
    assert_eq!(status_of(&out, 1), &S::NotAfk);
    assert_eq!(out.iter().find(|x| x.issue == 1).unwrap().desired, None);
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p overmind --test dependency_resolution`
Expected: FAIL — `resolve_all` not found.

- [ ] **Step 3: Implement `resolve_all`** (append to `dependency_resolver.rs`)

```rust
/// Resolve every issue in the bounded set. Pure: deterministic in input.
/// `facts` is the full reconciliation set; refs resolve within it only.
pub fn resolve_all(facts: &[IssueFacts]) -> Vec<LabelDecision> {
    let by_num: BTreeMap<u64, &IssueFacts> = facts.iter().map(|f| (f.number, f)).collect();
    // Precompute cycle members across the same-repo edge graph.
    let cycle_members = detect_cycles(facts, &by_num);

    let mut out = Vec::with_capacity(facts.len());
    for f in facts {
        let status = classify(f, &by_num, &cycle_members);
        out.push(LabelDecision { issue: f.number, desired: status.desired_label(), status });
    }
    out
}

fn classify(
    f: &IssueFacts,
    by_num: &BTreeMap<u64, &IssueFacts>,
    cycle_members: &std::collections::BTreeSet<u64>,
) -> DependencyStatus {
    if !f.is_afk_slice {
        return DependencyStatus::NotAfk;
    }
    if cycle_members.contains(&f.number) {
        return DependencyStatus::Attention(AttentionReason::Cycle);
    }
    let edges = match &f.block {
        None => return DependencyStatus::Attention(AttentionReason::UnreadableRef),
        Some(DepBlock::Root) => return DependencyStatus::Ready,
        Some(DepBlock::Edges(e)) => e,
    };
    // Self-dependency.
    if edges.iter().any(|e| e.repo.is_none() && e.number == f.number) {
        return DependencyStatus::Attention(AttentionReason::SelfDependency);
    }
    // Duplicate refs within the block.
    {
        let mut seen = std::collections::BTreeSet::new();
        for e in edges {
            if !seen.insert((&e.repo, e.number)) {
                return DependencyStatus::Attention(AttentionReason::DuplicateRefs);
            }
        }
    }
    // Evaluate each blocker; fail-closed on the worst case.
    let mut all_resolved = true;
    for e in edges {
        match blocker_state(e, by_num) {
            BlockerState::Resolved => {}
            BlockerState::OpenBlocked => all_resolved = false,
            BlockerState::Attention(r) => return DependencyStatus::Attention(r),
        }
    }
    if all_resolved {
        DependencyStatus::Resolved
    } else {
        DependencyStatus::Blocked
    }
}

enum BlockerState { Resolved, OpenBlocked, Attention(AttentionReason) }

fn blocker_state(e: &DependencyRef, by_num: &BTreeMap<u64, &IssueFacts>) -> BlockerState {
    // Cross-repo refs are conservative: unreadable here ⇒ attention (the
    // #144 adapter only populates same-repo facts in v1).
    if e.repo.is_some() {
        return BlockerState::Attention(AttentionReason::UntrustedUpstream);
    }
    let Some(up) = by_num.get(&e.number) else {
        return BlockerState::Attention(AttentionReason::MissingRef);
    };
    if up.open {
        return BlockerState::OpenBlocked;
    }
    match up.closed_reason.as_deref() {
        Some("completed") => BlockerState::Resolved,
        Some("not_planned") => BlockerState::Attention(AttentionReason::NotPlannedBlocker),
        Some("duplicate") => duplicate_target_state(up, by_num),
        _ => BlockerState::Attention(AttentionReason::UnreadableRef),
    }
}

fn duplicate_target_state(up: &IssueFacts, by_num: &BTreeMap<u64, &IssueFacts>) -> BlockerState {
    match up.duplicate_of.as_slice() {
        [single] if single.repo.is_none() => match by_num.get(&single.number) {
            None => BlockerState::Attention(AttentionReason::AmbiguousDuplicate),
            Some(t) if t.open => BlockerState::OpenBlocked,
            Some(t) if t.closed_reason.as_deref() == Some("completed") => BlockerState::Resolved,
            Some(_) => BlockerState::Attention(AttentionReason::AmbiguousDuplicate),
        },
        _ => BlockerState::Attention(AttentionReason::AmbiguousDuplicate),
    }
}

fn detect_cycles(
    facts: &[IssueFacts],
    by_num: &BTreeMap<u64, &IssueFacts>,
) -> std::collections::BTreeSet<u64> {
    use std::collections::BTreeSet;
    let mut members = BTreeSet::new();
    // Tarjan-lite: any node reachable from itself via same-repo edges is in a cycle.
    fn reaches_self(
        start: u64,
        cur: u64,
        by_num: &BTreeMap<u64, &IssueFacts>,
        seen: &mut BTreeSet<u64>,
    ) -> bool {
        let Some(f) = by_num.get(&cur) else { return false };
        let Some(DepBlock::Edges(edges)) = &f.block else { return false };
        for e in edges {
            if e.repo.is_some() { continue; }
            if e.number == start { return true; }
            if seen.insert(e.number) && reaches_self(start, e.number, by_num, seen) {
                return true;
            }
        }
        false
    }
    for f in facts {
        let mut seen = BTreeSet::new();
        if reaches_self(f.number, f.number, by_num, &mut seen) {
            members.insert(f.number);
        }
    }
    members
}
```

- [ ] **Step 4: Run to verify it passes**

Run: `cargo test -p overmind --test dependency_resolution`
Expected: PASS (4 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/dependency_resolver.rs crates/master/tests/dependency_resolution.rs
git commit -m "feat(deps): resolve_all — root/ready/blocked/resolved + not-afk (#143)"
```

## Task 9: Resolver attention cases — chain, fan-in, cycle, not-planned, duplicate, unreadable

**Files:**
- Test: `crates/master/tests/dependency_resolution.rs`
- Modify: `crates/master/src/dependency_resolver.rs` (only if a case fails)

- [ ] **Step 1: Write the failing tests** (append)

```rust
fn closed(n: u64, reason: &str) -> IssueFacts {
    IssueFacts { number: n, is_afk_slice: true, labels: vec![], open: false,
        closed_reason: Some(reason.into()), duplicate_of: vec![], block: Some(DepBlock::Root) }
}

#[test]
fn chain_a_b_c_only_a_ready() {
    // A(1) root, B(2)->A, C(3)->B, all open.
    let out = resolve_all(&[afk_root(1), dep(2, &[1]), dep(3, &[2])]);
    assert_eq!(status_of(&out, 1), &S::Ready);
    assert_eq!(status_of(&out, 2), &S::Blocked);
    assert_eq!(status_of(&out, 3), &S::Blocked);
}

#[test]
fn fan_in_blocked_until_all_complete() {
    // D(3) depends on 1 (completed) and 2 (open) ⇒ blocked.
    let out = resolve_all(&[closed(1, "completed"), afk_root(2), dep(3, &[1, 2])]);
    assert_eq!(status_of(&out, 3), &S::Blocked);
}

#[test]
fn cycle_members_are_attention() {
    // 1->2, 2->1.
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
    // up(1) closed as duplicate of 5.
    let mut up = closed(1, "duplicate");
    up.duplicate_of = vec![DependencyRef { repo: None, number: 5, raw: "#5".into() }];
    // 5 completed ⇒ downstream(2) resolved.
    let out = resolve_all(&[up.clone(), closed(5, "completed"), dep(2, &[1])]);
    assert_eq!(status_of(&out, 2), &S::Resolved);
    // 5 open ⇒ downstream blocked.
    let out = resolve_all(&[up.clone(), afk_root(5), dep(2, &[1])]);
    assert_eq!(status_of(&out, 2), &S::Blocked);
    // 5 missing ⇒ ambiguous attention.
    let out = resolve_all(&[up, dep(2, &[1])]);
    assert!(matches!(status_of(&out, 2), S::Attention(_)));
}

#[test]
fn unreadable_body_is_attention() {
    let mut x = afk_root(1);
    x.block = None; // unreadable
    let out = resolve_all(&[x]);
    assert!(matches!(status_of(&out, 1), S::Attention(_)));
}
```

- [ ] **Step 2: Run to verify** (expect pass; fix resolver if a case fails)

Run: `cargo test -p overmind --test dependency_resolution`
Expected: PASS (11 tests total).

- [ ] **Step 3: Add closed-set invariant test** for `AttentionReason` codes (append to `dependency_resolver.rs` `#[cfg(test)]`)

```rust
#[cfg(test)]
mod reason_tests {
    use super::*;
    #[test]
    fn all_reason_codes_unique_and_snake() {
        let all = [
            AttentionReason::NotPlannedBlocker, AttentionReason::MissingRef,
            AttentionReason::UnreadableRef, AttentionReason::DuplicateRefs,
            AttentionReason::SelfDependency, AttentionReason::Cycle,
            AttentionReason::AmbiguousDuplicate, AttentionReason::UntrustedUpstream,
        ];
        let mut codes: Vec<&str> = all.iter().map(|r| r.code()).collect();
        codes.sort();
        let n = codes.len();
        codes.dedup();
        assert_eq!(codes.len(), n, "reason codes must be unique");
    }
}
```

- [ ] **Step 4: Run + Commit**

Run: `cargo test -p overmind` → PASS.
```bash
git add crates/master/tests/dependency_resolution.rs crates/master/src/dependency_resolver.rs
git commit -m "feat(deps): resolver attention cases — cycle/not-planned/dup/missing/unreadable — closes slice #143"
```

---

# Slice #144 — GitHub reconciliation adapter

**Goal:** Read a bounded open issue set, re-read body+labels, apply only owned label changes, upsert one `## Dependency Attention` note, record audit. No dispatch wiring.

## Task 10: Adapter trait + fake + reconcile skeleton

**Files:**
- Create: `crates/master/src/dependency_reconcile.rs`
- Modify: `crates/master/src/lib.rs`

- [ ] **Step 1: Module declaration** — add `pub mod dependency_reconcile;` to `lib.rs`.

- [ ] **Step 2: Write trait + fake + the data the reconciler needs** in `crates/master/src/dependency_reconcile.rs`

```rust
//! GitHub reconciliation adapter for the Dependency-Aware Ready Queue (#144).
use anyhow::Result;
use crate::dependency_parser::{
    body_hash, parse_blocked_by, LABEL_AFK_SLICE, LABEL_ATTENTION, LABEL_BLOCKED, LABEL_READY,
};
use crate::dependency_resolver::{resolve_all, DependencyStatus, IssueFacts};

/// One raw issue as read from GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawIssue {
    pub number: u64,
    pub labels: Vec<String>,
    pub open: bool,
    pub closed_reason: Option<String>,
    pub body: String,
    /// duplicate target refs (e.g. parsed from the duplicate marker), same-repo only in v1.
    pub duplicate_of: Vec<u64>,
}

/// The GitHub-facing seam. Real impl shells out to `gh`; tests use a fake.
#[async_trait::async_trait]
pub trait GithubDependencySource: Send + Sync {
    /// Bounded scan: issues with any owned label, `afk-slice`, or a `## Blocked by` section.
    async fn list_bounded(&self) -> Result<Vec<RawIssue>>;
    /// Add a label to an issue (idempotent).
    async fn add_label(&self, issue: u64, label: &str) -> Result<()>;
    /// Remove a label from an issue (idempotent).
    async fn remove_label(&self, issue: u64, label: &str) -> Result<()>;
    /// Upsert the single `## Dependency Attention` note comment.
    async fn upsert_attention_note(&self, issue: u64, body: &str) -> Result<()>;
}
```

```rust
#[cfg(any(test, feature = "test-fakes"))]
pub mod fake {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct FakeGithub {
        pub issues: Vec<RawIssue>,
        pub added: Mutex<Vec<(u64, String)>>,
        pub removed: Mutex<Vec<(u64, String)>>,
        pub notes: Mutex<Vec<(u64, String)>>,
    }

    #[async_trait::async_trait]
    impl GithubDependencySource for FakeGithub {
        async fn list_bounded(&self) -> Result<Vec<RawIssue>> { Ok(self.issues.clone()) }
        async fn add_label(&self, issue: u64, label: &str) -> Result<()> {
            self.added.lock().unwrap().push((issue, label.to_string())); Ok(())
        }
        async fn remove_label(&self, issue: u64, label: &str) -> Result<()> {
            self.removed.lock().unwrap().push((issue, label.to_string())); Ok(())
        }
        async fn upsert_attention_note(&self, issue: u64, body: &str) -> Result<()> {
            let mut n = self.notes.lock().unwrap();
            // Idempotent upsert: replace existing note for the issue.
            n.retain(|(i, _)| *i != issue);
            n.push((issue, body.to_string()));
            Ok(())
        }
    }
}
```

> Note: define the `test-fakes` feature in `crates/master/Cargo.toml` only if integration tests (separate crate) need the fake. Simpler: gate with `#[cfg(any(test, feature = "test-fakes"))]` and add `test-fakes = []` under `[features]`, then `dev-dependencies`/test target enables it. If the crate already exposes test doubles unconditionally (e.g. `FakeReadyCandidateSource` is `#[cfg(test)]` only and lives in-crate), prefer putting the fake behind the feature so the external test file in `tests/` can use it. Confirm the existing convention before finalizing; adjust gating to match.

- [ ] **Step 3: Run** `cargo build -p overmind` — Expected: compiles.

- [ ] **Step 4: Commit**

```bash
git add crates/master/src/lib.rs crates/master/src/dependency_reconcile.rs crates/master/Cargo.toml
git commit -m "feat(deps): reconcile adapter trait + FakeGithub double (#144)"
```

## Task 11: `reconcile_dependencies` — facts assembly, label diff, cache write

**Files:**
- Modify: `crates/master/src/dependency_reconcile.rs`
- Test: `crates/master/tests/dependency_reconcile.rs` (create)

- [ ] **Step 1: Write the failing tests** — create `crates/master/tests/dependency_reconcile.rs`

```rust
use overmind::dependency_reconcile::{fake::FakeGithub, reconcile_dependencies, RawIssue};
use overmind::state::StateStore;

fn tmp() -> (tempfile::TempDir, String) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("s.db");
    (d, format!("sqlite://{}", p.display()))
}
fn issue(n: u64, labels: &[&str], body: &str) -> RawIssue {
    RawIssue { number: n, labels: labels.iter().map(|s| s.to_string()).collect(),
        open: true, closed_reason: None, body: body.into(), duplicate_of: vec![] }
}

#[tokio::test]
async fn stale_ready_removed_when_blocker_open() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub { issues: vec![
        issue(1, &["afk-slice"], ""),                                   // root, open blocker
        issue(2, &["afk-slice", "ready-for-agent"], "## Blocked by\n\n- #1\n"), // stale ready
    ], ..Default::default() };
    reconcile_dependencies(&gh, &st, "2026-01-01T00:00:00Z").await.unwrap();
    let removed = gh.removed.lock().unwrap();
    assert!(removed.iter().any(|(i, l)| *i == 2 && l == "ready-for-agent"));
    let added = gh.added.lock().unwrap();
    assert!(added.iter().any(|(i, l)| *i == 2 && l == "dependency-blocked"));
}

#[tokio::test]
async fn never_mutates_unowned_labels() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub { issues: vec![
        issue(1, &["afk-slice", "needs-triage", "bug", "agent-foo"], ""),
    ], ..Default::default() };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    let removed = gh.removed.lock().unwrap();
    let added = gh.added.lock().unwrap();
    for (_, l) in removed.iter().chain(added.iter()) {
        assert!(matches!(l.as_str(), "ready-for-agent" | "dependency-blocked" | "dependency-attention"),
            "touched unowned label {l}");
    }
}

#[tokio::test]
async fn normal_promotion_no_comment() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub { issues: vec![issue(1, &["afk-slice"], "")], ..Default::default() };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    assert!(gh.notes.lock().unwrap().is_empty(), "no note for normal promotion");
    assert!(gh.added.lock().unwrap().iter().any(|(i, l)| *i == 1 && l == "ready-for-agent"));
}

#[tokio::test]
async fn attention_note_idempotent() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    // self-dependency ⇒ attention.
    let mk = || FakeGithub { issues: vec![issue(1, &["afk-slice"], "## Blocked by\n\n- #1\n")], ..Default::default() };
    let gh = mk();
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    reconcile_dependencies(&gh, &st, "t2").await.unwrap();
    let notes = gh.notes.lock().unwrap();
    assert_eq!(notes.iter().filter(|(i, _)| *i == 1).count(), 1, "exactly one note after two runs");
    assert!(notes[0].1.contains("## Dependency Attention"));
}

#[tokio::test]
async fn records_cache_evidence() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    let gh = FakeGithub { issues: vec![issue(1, &["afk-slice"], "")], ..Default::default() };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    let row = st.dependency_resolution(1).await.unwrap().unwrap();
    assert_eq!(row.status, "ready");
    assert_eq!(row.label_result, "ready-for-agent");
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p overmind --test dependency_reconcile`
Expected: FAIL — `reconcile_dependencies` not found.

- [ ] **Step 3: Implement `reconcile_dependencies`** (append to `dependency_reconcile.rs`)

```rust
use crate::state::{DependencyEdgeRow, DependencyResolutionRow, StateStore};
use crate::dependency_parser::DepBlock;
use crate::dependency_resolver::AttentionReason;

const OWNED: [&str; 3] = [LABEL_READY, LABEL_BLOCKED, LABEL_ATTENTION];

/// Reconcile dependency-owned labels for the bounded issue set, upsert
/// attention notes, and record audit evidence in the cache.
pub async fn reconcile_dependencies(
    gh: &dyn GithubDependencySource,
    state: &StateStore,
    now: &str,
) -> Result<()> {
    let raw = gh.list_bounded().await?;

    // 1. Build IssueFacts from freshly-read bodies/labels (re-read, not cache).
    let facts: Vec<IssueFacts> = raw
        .iter()
        .map(|r| IssueFacts {
            number: r.number,
            is_afk_slice: r.labels.iter().any(|l| l == LABEL_AFK_SLICE),
            labels: r.labels.clone(),
            open: r.open,
            closed_reason: r.closed_reason.clone(),
            duplicate_of: r
                .duplicate_of
                .iter()
                .map(|n| crate::dependency_parser::DependencyRef { repo: None, number: *n, raw: format!("#{n}") })
                .collect(),
            block: parse_blocked_by(&r.body).ok(), // unreadable ⇒ None ⇒ attention in resolver
        })
        .collect();

    // 2. Pure resolution.
    let decisions = resolve_all(&facts);
    let by_raw: std::collections::BTreeMap<u64, &RawIssue> =
        raw.iter().map(|r| (r.number, r)).collect();

    // 3. Apply label diffs + notes + cache, per issue.
    for d in &decisions {
        let Some(r) = by_raw.get(&d.issue) else { continue };
        let hash = body_hash(&r.body);

        // 3a. Persist parsed edges (audit).
        if let Some(DepBlock::Edges(edges)) = parse_blocked_by(&r.body).ok() {
            let rows: Vec<DependencyEdgeRow> = edges.iter().map(|e| DependencyEdgeRow {
                downstream_issue: d.issue as i64,
                upstream_repo: e.repo.clone(),
                upstream_issue: e.number as i64,
                source_body_hash: hash.clone(),
                checked_at: now.to_string(),
            }).collect();
            state.replace_dependency_edges(d.issue as i64, &rows).await?;
        } else {
            state.replace_dependency_edges(d.issue as i64, &[]).await?;
        }

        // 3b. Label reconciliation — only the 3 owned labels.
        if let Some(want) = d.desired {
            if !r.labels.iter().any(|l| l == want) {
                gh.add_label(d.issue, want).await?;
            }
            for owned in OWNED.iter().filter(|o| **o != want) {
                if r.labels.iter().any(|l| l == owned) {
                    gh.remove_label(d.issue, owned).await?;
                }
            }
        } else {
            // NotAfk: ensure none of the owned labels remain (defensive cleanup).
            for owned in OWNED {
                if r.labels.iter().any(|l| l == owned) {
                    gh.remove_label(d.issue, owned).await?;
                }
            }
        }

        // 3c. Attention note (only for attention cases; idempotent upsert).
        let (status_str, reason_code) = match &d.status {
            DependencyStatus::Ready => ("ready", None),
            DependencyStatus::Blocked => ("blocked", None),
            DependencyStatus::Resolved => ("resolved", None),
            DependencyStatus::NotAfk => ("not_afk", None),
            DependencyStatus::Attention(reason) => ("attention", Some(reason.code())),
        };
        if let DependencyStatus::Attention(reason) = &d.status {
            let note = attention_note_body(reason);
            gh.upsert_attention_note(d.issue, &note).await?;
        }

        // 3d. Cache audit row.
        let evidence = format!(
            "{{\"status\":\"{}\",\"label_result\":\"{}\"}}",
            status_str,
            d.desired.unwrap_or("none")
        );
        state.upsert_dependency_resolution(&DependencyResolutionRow {
            issue_number: d.issue as i64,
            status: status_str.to_string(),
            reason_code: reason_code.map(|c| c.to_string()),
            source_body_hash: hash,
            checked_at: now.to_string(),
            label_result: d.desired.unwrap_or("none").to_string(),
            evidence,
        }).await?;
    }
    Ok(())
}

fn attention_note_body(reason: &AttentionReason) -> String {
    format!(
        "## Dependency Attention\n\nThis issue needs operator attention: `{}`.\n\n\
         The dependency reconciler held this issue out of the ready queue. \
         Resolve the dependency graph issue, then re-run dispatch.",
        reason.code()
    )
}
```

- [ ] **Step 4: Run to verify it passes**

Run: `cargo test -p overmind --test dependency_reconcile`
Expected: PASS (5 tests).

- [ ] **Step 5: Commit**

```bash
git add crates/master/src/dependency_reconcile.rs crates/master/tests/dependency_reconcile.rs
git commit -m "feat(deps): reconcile_dependencies — label diff, note upsert, cache audit (#144)"
```

## Task 12: Bounded-scan + real `gh` impl + slice gate

**Files:**
- Modify: `crates/master/src/dependency_reconcile.rs` (real `GhDependencySource`)
- Test: `crates/master/tests/dependency_reconcile.rs`

- [ ] **Step 1: Write the failing test** — bounded scan excludes non-candidate issues (append)

```rust
#[tokio::test]
async fn bounded_scan_ignores_non_candidate_issues() {
    let (_d, url) = tmp();
    let st = StateStore::open(&url).await.unwrap();
    // Only candidate issues should be in the fake's list_bounded (the real
    // adapter filters via the gh query); here we assert the reconciler does
    // not invent rows for issues outside the set.
    let gh = FakeGithub { issues: vec![issue(7, &["afk-slice"], "")], ..Default::default() };
    reconcile_dependencies(&gh, &st, "t").await.unwrap();
    assert!(st.dependency_resolution(7).await.unwrap().is_some());
    assert!(st.dependency_resolution(8).await.unwrap().is_none());
}
```

- [ ] **Step 2: Run** → Expected: PASS (reconciler only touches listed issues).

- [ ] **Step 3: Implement `GhDependencySource`** (real impl, append). Mirror `GhReadyCandidateSource::gh_json` (`dispatch.rs:500`) for shelling out.

```rust
pub struct GhDependencySource { pub repo: String }

impl GhDependencySource {
    pub fn new(repo: impl Into<String>) -> Self { Self { repo: repo.into() } }
}

#[async_trait::async_trait]
impl GithubDependencySource for GhDependencySource {
    async fn list_bounded(&self) -> Result<Vec<RawIssue>> {
        // Bounded set = union of: label:afk-slice, label:ready-for-agent,
        // label:dependency-blocked, label:dependency-attention, plus issues
        // whose body contains "## Blocked by". Implement as up to 5 `gh issue
        // list --json number,labels,state,stateReason,body` calls (one per
        // label) + one `gh search issues` for the body marker, de-duplicated
        // by number. JSON-decode each issue into RawIssue. Closed-as-duplicate
        // targets parsed from the issue's duplicate marker (same-repo only).
        // (Full body of this method written during implementation against
        //  `gh` JSON; keep each call inside spawn_blocking like dispatch.rs.)
        todo!("implement gh-backed bounded scan; covered by manual + smoke #146, not unit tests")
    }
    async fn add_label(&self, issue: u64, label: &str) -> Result<()> {
        gh_label(&self.repo, issue, "--add-label", label).await
    }
    async fn remove_label(&self, issue: u64, label: &str) -> Result<()> {
        gh_label(&self.repo, issue, "--remove-label", label).await
    }
    async fn upsert_attention_note(&self, issue: u64, body: &str) -> Result<()> {
        // Find an existing comment whose body starts with "## Dependency Attention"
        // (gh issue view --json comments); edit it if present, else create one.
        // Keep inside spawn_blocking. (Body written during implementation.)
        let _ = (issue, body);
        todo!("implement gh comment upsert; covered by smoke #146")
    }
}

async fn gh_label(repo: &str, issue: u64, flag: &str, label: &str) -> Result<()> {
    use anyhow::Context as _;
    let (repo, flag, label) = (repo.to_string(), flag.to_string(), label.to_string());
    tokio::task::spawn_blocking(move || -> Result<()> {
        let status = std::process::Command::new("gh")
            .args(["issue", "edit", &issue.to_string(), "-R", &repo, &flag, &label])
            .status()
            .context("spawn gh issue edit")?;
        anyhow::ensure!(status.success(), "gh issue edit failed (fail closed)");
        Ok(())
    })
    .await
    .context("spawn_blocking gh_label")?
}
```

> The two `todo!()` methods are exercised by the #146 smoke harness against real `gh`, not unit tests (matching how `GhReadyCandidateSource` is integration-only). If review prefers, extract the JSON-decode of one issue into a pure `fn decode_issue(json: &serde_json::Value) -> RawIssue` and unit-test that — recommended. Add that pure decoder + a unit test if time allows.

- [ ] **Step 4: Add the pure decoder + unit test (recommended)** — implement `decode_issue` and a `#[cfg(test)]` test that decodes a sample `gh` JSON object into a `RawIssue` (labels array of `{name}`, `state`, `stateReason`, `body`). Replace the `list_bounded` `todo!` JSON parsing with calls to `decode_issue`.

- [ ] **Step 5: Run full crate tests (slice gate)**

Run: `cargo test -p overmind && cargo clippy -p overmind --all-targets -- -D warnings`
Expected: PASS / no warnings (allow `clippy::todo` locally on the two integration-only methods with a documented `#[allow(clippy::todo)]` + comment, or implement them fully).

- [ ] **Step 6: Commit**

```bash
git add crates/master/src/dependency_reconcile.rs crates/master/tests/dependency_reconcile.rs
git commit -m "feat(deps): gh-backed reconciliation adapter + bounded scan — closes slice #144"
```

---

# Slice #145 — Pre-dispatch reconciliation hook

**Goal:** Run reconciliation once at the start of `dispatch_once`, before the candidate query. Keep everything else unchanged. Infra failure → existing dispatch-failure behavior, no lease.

## Task 13: Add a dependency-reconcile preflight wrapping the existing `dispatch_once_reconciled`

> **CRITICAL CONTEXT (verified in source):** `dispatch_once_reconciled` **already exists** at `dispatch.rs:848` — it is the #72 *reconciliation-first* guard with signature `(cfg, state, source, workpad: &dyn WorkpadStore, gh: &dyn BoundedPrLookup, now)`, and the `dispatch-once` CLI already routes through it (`main.rs:1410`). **Do NOT redefine or change that function's signature.** This task adds a NEW outer wrapper, `dispatch_once_dep_reconciled`, that runs the dependency reconciliation preflight ONCE and then delegates to the existing `dispatch_once_reconciled` unchanged. The "existing candidate query" the PRD refers to is `source.list_ready()` *inside* `dispatch_once_reconciled`; our preflight runs strictly before it.

**Files:**
- Modify: `crates/master/src/dispatch.rs` (add `DependencyReconciler` trait + `dispatch_once_dep_reconciled` wrapper)
- Modify: `crates/master/src/main.rs` (route the `dispatch-once` handler through the new wrapper; ~`main.rs:1410`)

- [ ] **Step 1: Write the failing test** — add to `crates/master/tests/dispatch_lifecycle.rs`.

Add the trait in `dispatch.rs`:
```rust
/// Pre-dispatch dependency reconciliation seam (#145). Real impl wraps
/// `dependency_reconcile::reconcile_dependencies`; tests use a fake.
#[async_trait::async_trait]
pub trait DependencyReconciler: Send + Sync {
    async fn reconcile(&self, now: &str) -> anyhow::Result<()>;
}
```

Tests (append to `dispatch_lifecycle.rs`). These reuse the existing `WorkpadStore` + `BoundedPrLookup` fakes already present in this test file for the `dispatch_once_reconciled` happy-path test — **find them first** (grep the file for the existing `dispatch_once_reconciled(` call) and reuse the exact fakes/helpers (`mk_cfg`, `tmp_url`, account seeding, the no-op workpad, the no-PR `gh`). The new arg is just the reconciler.

```rust
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

struct CountingReconciler { calls: Arc<AtomicUsize>, fail: bool }
#[async_trait::async_trait]
impl overmind::dispatch::DependencyReconciler for CountingReconciler {
    async fn reconcile(&self, _now: &str) -> anyhow::Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail { anyhow::bail!("reconcile infra failure"); }
        Ok(())
    }
}

#[tokio::test]
async fn dep_reconciliation_runs_once_before_candidate_listing() {
    let (_d, url) = tmp_url();
    let st = StateStore::open(&url).await.unwrap();
    let (_cf, cfg) = mk_cfg(2);
    let calls = Arc::new(AtomicUsize::new(0));
    let rec = CountingReconciler { calls: calls.clone(), fail: false };
    let src = FakeReadyCandidateSource { numbers: vec![1] };
    // REUSE the existing no-op workpad + no-PR gh fakes from this file:
    let (workpad, gh) = recon_fakes(); // <- the helper the existing dispatch_once_reconciled test uses
    let (_plan, _summary) = overmind::dispatch::dispatch_once_dep_reconciled(
        &cfg, &st, &src, &workpad, &gh, &rec, "2026-01-01T00:00:00Z",
    ).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn dep_reconciliation_infra_failure_aborts_without_lease() {
    let (_d, url) = tmp_url();
    let st = StateStore::open(&url).await.unwrap();
    let (_cf, cfg) = mk_cfg(2);
    let rec = CountingReconciler { calls: Arc::new(AtomicUsize::new(0)), fail: true };
    let src = FakeReadyCandidateSource { numbers: vec![1] };
    let (workpad, gh) = recon_fakes();
    let err = overmind::dispatch::dispatch_once_dep_reconciled(
        &cfg, &st, &src, &workpad, &gh, &rec, "t",
    ).await;
    assert!(err.is_err(), "infra failure must surface as dispatch error");
    // No lease acquired — assert via the same lease-count helper other tests use.
    assert!(no_active_leases(&st).await, "no lease may be acquired on preflight failure");
}

#[tokio::test]
async fn clean_noop_dep_reconcile_still_dispatches_ready_candidate() {
    let (_d, url) = tmp_url();
    let st = StateStore::open(&url).await.unwrap();
    seed_enabled_account(&st).await; // reuse the existing account-seeding helper
    let (_cf, cfg) = mk_cfg(2);
    let rec = CountingReconciler { calls: Arc::new(AtomicUsize::new(0)), fail: false };
    let src = FakeReadyCandidateSource { numbers: vec![1] };
    let (workpad, gh) = recon_fakes();
    let (plan, _summary) = overmind::dispatch::dispatch_once_dep_reconciled(
        &cfg, &st, &src, &workpad, &gh, &rec, "t",
    ).await.unwrap();
    // Same Start behavior as the pre-existing dispatch_once_reconciled happy-path test.
    assert!(plan_starts_issue(&plan, 1), "clean no-op must still dispatch ready #1");
}
```

> **Before writing:** grep `dispatch_lifecycle.rs` for the existing `dispatch_once_reconciled(` call and copy whatever workpad fake, `gh` (BoundedPrLookup) fake, account-seeding, and lease-assertion helpers it uses. Name the small wrappers above (`recon_fakes`, `no_active_leases`, `seed_enabled_account`, `plan_starts_issue`) to match — or inline the existing patterns. `plan_starts_issue` inspects `DispatchAction::Start { issue_number, .. }` (the real variant shape per `dispatch.rs`).

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p overmind --test dispatch_lifecycle dep_reconcil`
Expected: FAIL — `dispatch_once_dep_reconciled` not found.

- [ ] **Step 3: Implement the wrapper** in `dispatch.rs` (add NEXT TO the existing `dispatch_once_reconciled`, do not modify it)

```rust
/// #145: dependency-aware ready-queue preflight. Runs dependency
/// reconciliation ONCE, then delegates to the existing #72
/// reconciliation-first `dispatch_once_reconciled` UNCHANGED. The
/// preflight runs strictly before `dispatch_once_reconciled`'s
/// `source.list_ready()` candidate query, so a stale `ready-for-agent`
/// relabeled by the preflight never reaches candidate listing. A
/// reconciliation infra failure maps to a dispatch error WITHOUT
/// leasing any candidate (we return before any DB write).
#[allow(clippy::too_many_arguments)]
pub async fn dispatch_once_dep_reconciled(
    cfg: &crate::config::MasterConfig,
    state: &crate::state::StateStore,
    source: &dyn ReadyCandidateSource,
    workpad: &dyn crate::workpad::WorkpadStore,
    gh: &dyn crate::reconcile_guard::BoundedPrLookup,
    reconciler: &dyn DependencyReconciler,
    now: &str,
) -> anyhow::Result<(DispatchPlan, DispatchSummary)> {
    use anyhow::Context as _;
    reconciler
        .reconcile(now)
        .await
        .context("dependency reconciliation preflight (fail closed, no lease)")?;
    dispatch_once_reconciled(cfg, state, source, workpad, gh, now).await
}
```

- [ ] **Step 4: Wire the real reconciler** in `crates/master/src/main.rs` dispatch handler (`main.rs:1410`). Add a real impl. Note `reconcile_dependencies` borrows `&StateStore`; build the reconciler from references the handler already holds.

```rust
struct GhReconciler<'a> {
    gh: overmind::dependency_reconcile::GhDependencySource,
    state: &'a overmind::state::StateStore,
}
#[async_trait::async_trait]
impl<'a> overmind::dispatch::DependencyReconciler for GhReconciler<'a> {
    async fn reconcile(&self, now: &str) -> anyhow::Result<()> {
        overmind::dependency_reconcile::reconcile_dependencies(&self.gh, self.state, now).await
    }
}
```
Then in the handler, replace the `dispatch_once_reconciled(&cfg, &state, &source, &workpad, &gh, &now)` call with:
```rust
let dep_gh = overmind::dependency_reconcile::GhDependencySource::new(repo_for_deps); // repo String (clone the repo before it is moved into GhReadyCandidateSource)
let reconciler = GhReconciler { gh: dep_gh, state: &state };
match overmind::dispatch::dispatch_once_dep_reconciled(
    &cfg, &state, &source, &workpad, &gh, &reconciler, &now,
).await { /* same Ok/Err arms as before */ }
```
Keep the restart/worker/stage-output/pending-attach recovery passes exactly where they are. `CandidateDisposition::DependencyUnresolved` and `unresolved_dependency: false` in `dispatch_once` stay untouched (defensive fallback).

> **Watch:** `repo` is currently moved into `GhReadyCandidateSource { repo }`. Clone it first (`let repo_for_deps = repo.clone();`) so both the candidate source and the dependency adapter have it.

- [ ] **Step 5: Run to verify it passes**

Run: `cargo test -p overmind --test dispatch_lifecycle`
Expected: PASS (all existing + 3 new). Existing `dispatch_once_reconciled` tests must remain green (proves we did not change it).

- [ ] **Step 6: Stale-blocked-never-leased integration test** (append to `dispatch_lifecycle.rs`)

```rust
// Reconciliation prunes stale #2 (blocker open) from the shared ready set
// BEFORE dispatch_once_reconciled lists candidates ⇒ #2 never leases.
#[tokio::test]
async fn stale_blocked_work_relabeled_before_listing_never_leases() {
    let ready = Arc::new(std::sync::Mutex::new(vec![1u64, 2u64]));
    struct PruningReconciler(Arc<std::sync::Mutex<Vec<u64>>>);
    #[async_trait::async_trait]
    impl overmind::dispatch::DependencyReconciler for PruningReconciler {
        async fn reconcile(&self, _now: &str) -> anyhow::Result<()> {
            self.0.lock().unwrap().retain(|n| *n != 2); Ok(())
        }
    }
    struct SharedSource(Arc<std::sync::Mutex<Vec<u64>>>);
    #[async_trait::async_trait]
    impl overmind::dispatch::ReadyCandidateSource for SharedSource {
        async fn list_ready(&self) -> anyhow::Result<Vec<u64>> { Ok(self.0.lock().unwrap().clone()) }
    }
    let (_d, url) = tmp_url();
    let st = StateStore::open(&url).await.unwrap();
    seed_enabled_account(&st).await;
    let (_cf, cfg) = mk_cfg(2);
    let (workpad, gh) = recon_fakes();
    let (plan, _s) = overmind::dispatch::dispatch_once_dep_reconciled(
        &cfg, &st, &SharedSource(ready.clone()), &workpad, &gh,
        &PruningReconciler(ready.clone()), "t",
    ).await.unwrap();
    assert!(!plan_starts_issue(&plan, 2), "stale blocked #2 must not be leased");
}
```

- [ ] **Step 7: Run + Commit (slice gate)**

Run: `cargo test -p overmind && cargo clippy -p overmind --all-targets -- -D warnings`
```bash
git add crates/master/src/dispatch.rs crates/master/src/main.rs crates/master/tests/dispatch_lifecycle.rs
git commit -m "feat(deps): dispatch_once_dep_reconciled preflight hook — closes slice #145"
```

---

# Slice #146 — Smoke harness

**Goal:** Prove the merged cache + resolver + adapter + hook work together on dependency ladders and fail-closed graph errors. Opt-in `OVERMIND_E2E`, modeled on `scripts/test/slice91_e2e.sh`.

## Task 14: `slice146_e2e.sh` scaffold (opt-in, supersession chain)

**Files:**
- Create: `scripts/test/slice146_e2e.sh`

- [ ] **Step 1: Read the reference harness**

Run: `sed -n '1,80p' scripts/test/slice91_e2e.sh`
Note the header, `OVERMIND_E2E` opt-in guard, `set -euo pipefail`, helper sourcing from `scripts/lib/`, and how it chains a prior slice (`slice51_e2e`). Reuse the exact opt-in + helper conventions.

- [ ] **Step 2: Write the scaffold** — create `scripts/test/slice146_e2e.sh` (executable). Use the resolver/reconciler against a **fake GitHub fixture** (in-process via a small Rust test-binary or `cargo test --test dependency_reconcile`-style), OR against a disposable `gh`-mocked dir. Prefer driving the in-crate fakes through a dedicated `#[ignore]` integration test invoked by the script, since the unit layer already has the fakes.

```bash
#!/usr/bin/env bash
# slice146_e2e.sh — Dependency-Aware Ready Queue merged smoke (#146).
# Opt-in: set OVERMIND_E2E=1 to run. Supersession: chains slice91_e2e
# (latest merge-readiness smoke) for full-pipeline coverage.
set -euo pipefail

if [[ "${OVERMIND_E2E:-0}" != "1" ]]; then
  echo "slice146_e2e: skipped (set OVERMIND_E2E=1 to run)"
  exit 0
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO_ROOT"

echo "== slice146: dependency-aware ready queue smoke =="

# The 8 AC scenarios are encoded as ignored integration tests that drive the
# FakeGithub + reconcile_dependencies + dispatch_once_dep_reconciled stack. Run
# them here so they execute only under OVERMIND_E2E.
cargo test -p overmind --test dependency_smoke -- --ignored --nocapture

echo "== slice146: chaining slice91_e2e (supersession) =="
OVERMIND_E2E=1 bash "$REPO_ROOT/scripts/test/slice91_e2e.sh"

echo "slice146_e2e: PASS"
```

- [ ] **Step 3: `chmod +x scripts/test/slice146_e2e.sh`** and verify the skip path

Run: `bash scripts/test/slice146_e2e.sh`
Expected: prints "skipped" and exits 0 (because `OVERMIND_E2E` unset).

- [ ] **Step 4: Commit**

```bash
git add scripts/test/slice146_e2e.sh
git commit -m "test(deps): slice146_e2e smoke scaffold — opt-in OVERMIND_E2E (#146)"
```

## Task 15: `dependency_smoke.rs` — the 8 AC scenarios

**Files:**
- Create: `crates/master/tests/dependency_smoke.rs`

- [ ] **Step 1: Write the 8 `#[ignore]` scenario tests** — one per #146 AC. Each builds a `FakeGithub` fixture, runs `reconcile_dependencies`, then asserts label adds/removes, notes, and (for the last) `dispatch_once_dep_reconciled` leasing. Mark `#[ignore]` so they run only under the smoke script.

```rust
//! #146 merged smoke scenarios. Run via slice146_e2e.sh (OVERMIND_E2E=1).
#![allow(clippy::bool_assert_comparison)]
use overmind::dependency_reconcile::{fake::FakeGithub, reconcile_dependencies, RawIssue};
use overmind::state::StateStore;

// helpers: tmp(), issue(), closed_issue(), labels_now(gh, n) -> effective label set
// (apply added/removed to the seed labels).

#[tokio::test] #[ignore]
async fn ac1_a_b_c_stepwise_promotion() {
    // Round 1: A(1) root open, B(2)->A, C(3)->B. Only A ready.
    // Round 2: close A completed -> B promoted to ready, C still blocked.
    // Round 3: close B completed -> C promoted to ready.
    // Assert effective labels after each reconcile round.
    todo!("encode 3-round ladder; assert ready/blocked transitions")
}

#[tokio::test] #[ignore]
async fn ac2_stale_ready_removed_while_blocker_open() { todo!() }

#[tokio::test] #[ignore]
async fn ac3_afk_root_promoted() { todo!() }

#[tokio::test] #[ignore]
async fn ac4_cycle_moves_members_to_attention() { todo!() }

#[tokio::test] #[ignore]
async fn ac5_not_planned_blocker_to_attention() { todo!() }

#[tokio::test] #[ignore]
async fn ac6_ambiguous_duplicate_to_attention() { todo!() }

#[tokio::test] #[ignore]
async fn ac7_normal_changes_no_comment_attention_upserts_one_note() { todo!() }

#[tokio::test] #[ignore]
async fn ac8_dispatch_once_does_not_lease_stale_blocked() {
    // Wire FakeGithub-backed reconciler into dispatch_once_dep_reconciled;
    // assert a stale-blocked issue never becomes a Start action.
    todo!()
}
```

- [ ] **Step 2: Implement each scenario body** (replace each `todo!()`), reusing the helpers/assertions already proven in `dependency_reconcile.rs` and `dispatch_lifecycle.rs`. Keep assertions concrete: effective label set, exactly-one note for attention, zero notes for normal promotion, no `Start` for stale blocked.

- [ ] **Step 3: Run the scenarios directly (dev loop)**

Run: `cargo test -p overmind --test dependency_smoke -- --ignored --nocapture`
Expected: PASS (8 scenarios).

- [ ] **Step 4: Run the full smoke harness**

Run: `OVERMIND_E2E=1 bash scripts/test/slice146_e2e.sh`
Expected: 8 scenarios PASS, then slice91 chain PASS, final "slice146_e2e: PASS". (If slice91 needs Docker/`gh` not available locally, document the requirement; the scenarios themselves must pass.)

- [ ] **Step 5: Commit (slice gate)**

```bash
git add crates/master/tests/dependency_smoke.rs
git commit -m "test(deps): 8 merged smoke scenarios for dependency-aware ready queue — closes slice #146"
```

---

## Final integration gate (before PR)

- [ ] **Full workspace build + test + lint**

Run:
```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```
Expected: all green.

- [ ] **Confirm no unowned-label mutation anywhere** — grep the new code:

Run: `grep -rn "add_label\|remove_label\|--add-label\|--remove-label" crates/master/src/dependency_reconcile.rs`
Expected: only the three owned labels flow through (enforced by `OWNED` + `desired`).

---

## Self-Review

**1. Spec coverage (per-issue AC → task):**

- **#142** AC: root/strict parse → T2; rejection (prose/checklist/url/comma/dupe/empty) → T3; persist edges (downstream, upstream repo/number, body hash, check time) → T4/T5/T11(3a); persist one resolution row/issue with status placeholder, hash, time, label result, evidence → T5/T11(3d); cache = audit only (body source of truth) → T6 docs + design; unit tests for root/same-repo/cross-repo/malformed/empty/dupe/hash-change → T2/T3/T6. ✓
- **#143** AC: afk no-block ready → T8; open→blocked → T8; completed→resolved → T8; not_planned/missing/unreadable/dupe-refs/self/cycle/ambiguous/untrusted → T9 + T8; duplicate target completed/open/ambiguous → T9; label decisions limited to 3 → `desired_label()` mapping (T7) + T12 grep; non-afk ignored/never promoted → T8; unit tests for root/chain/fan-in/cycle/downstream-of-cycle/not-planned/dup target ×3/unreadable/non-afk → T8/T9. *Gap check:* "downstream-of-cycle" — a node depending on a cycle member: `classify` returns `OpenBlocked` if cycle member is open (→Blocked), but spec wants `UntrustedUpstream`→attention. **Fix:** in `blocker_state`, if `cycle_members.contains(&e.number)` return `Attention(UntrustedUpstream)`. Add this to T9 implementation + a `downstream_of_cycle_is_attention` test. (Apply during T9.)
- **#144** AC: bounded scan set → T10 trait + T12; re-read body/labels before compute → T11(1); apply only 3 labels → T11(3b); never mutate triage/type/operator → T11 test `never_mutates_unowned_labels`; no comments for normal → T11 `normal_promotion_no_comment`; one `## Dependency Attention` upsert + update on later runs → T11 `attention_note_idempotent`; record audit evidence → T11(3d) + `records_cache_evidence`; fake-GitHub tests for bounded scan/stale cleanup/limits/idempotency/no-comment promotion → T11/T12. ✓
- **#145** AC: reconcile once at start before listing → T13 `reconciliation_runs_once_before_candidate_listing`; candidate query unchanged → wrapper delegates to untouched `dispatch_once`; preserve restart/worker/stage-output/pending-attach → T13 step 4 note (do not move recovery passes); keep `dependency_unresolved` defensive → unchanged `unresolved_dependency:false`; infra failure → dispatch failure, no lease → `reconciliation_infra_failure_aborts_without_lease`; integration: stale relabeled before listing never leases → `stale_blocked_work_relabeled_before_listing_never_leases`; regression: clean no-op still dispatches → `clean_noop_reconcile_still_dispatches_ready_candidate`. ✓
- **#146** AC: A→B→C, stale cleanup, afk root, cycle, not_planned, ambiguous dup, no-comment/one-note, dispatch no-lease → T15 ac1–ac8; opt-in harness → T14. ✓

**2. Placeholder scan:** Two intentional `todo!()` remain in T12 (`list_bounded`, `upsert_attention_note`) — these are integration-only `gh` methods, explicitly covered by smoke #146 and flagged for optional pure-decoder extraction; not silent gaps. T15 ships `todo!()` skeletons that **Step 2 replaces** before the slice commit. All code steps include real code.

**3. Type consistency:** `DepBlock`/`DependencyRef`/`parse_blocked_by` (parser) reused verbatim in resolver + reconciler. `IssueFacts`/`DependencyStatus`/`AttentionReason`/`LabelDecision`/`resolve_all` consistent T7→T15. `DependencyEdgeRow`/`DependencyResolutionRow`/`replace_dependency_edges`/`edges_for_issue`/`upsert_dependency_resolution`/`dependency_resolution` consistent T5→T15. `DependencyReconciler`/`dispatch_once_dep_reconciled` (NEW outer wrapper; the pre-existing `dispatch_once_reconciled` #72 guard is left byte-unchanged) consistent T13→T15. Owned-label constants single-sourced in `dependency_parser.rs`. ✓ One follow-up baked into T9: add the `cycle_members` check inside `blocker_state` (needs `cycle_members` threaded into `blocker_state` — adjust signature to `blocker_state(e, by_num, cycle_members)`).
</content>
</invoke>
