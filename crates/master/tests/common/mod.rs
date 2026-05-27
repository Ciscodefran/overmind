//! Shared test doubles for the dependency reconciliation integration tests.
use overmind::dependency_reconcile::{GithubDependencySource, RawIssue};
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
    async fn list_bounded(&self) -> anyhow::Result<Vec<RawIssue>> {
        Ok(self.issues.clone())
    }
    async fn add_label(&self, issue: u64, label: &str) -> anyhow::Result<()> {
        self.added.lock().unwrap().push((issue, label.to_string()));
        Ok(())
    }
    async fn remove_label(&self, issue: u64, label: &str) -> anyhow::Result<()> {
        self.removed
            .lock()
            .unwrap()
            .push((issue, label.to_string()));
        Ok(())
    }
    async fn upsert_attention_note(&self, issue: u64, body: &str) -> anyhow::Result<()> {
        // Idempotent upsert: one note per issue (replace existing).
        let mut n = self.notes.lock().unwrap();
        n.retain(|(i, _)| *i != issue);
        n.push((issue, body.to_string()));
        Ok(())
    }
}
