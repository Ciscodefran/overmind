//! Slice 7 D33: concurrent upserts must not corrupt the DB.

use overmind::state::StateStore;
use tempfile::TempDir;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn four_writers_against_one_store_finish_without_busy() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("state.db");
    let url = format!("sqlite://{}", path.display());
    let store = StateStore::open(&url).await.expect("open");

    const WORKERS_PER_TASK: usize = 200;
    const N_TASKS: usize = 4;

    let mut handles = Vec::with_capacity(N_TASKS);
    for task_idx in 0..N_TASKS {
        let s = store.clone();
        handles.push(tokio::spawn(async move {
            for i in 0..WORKERS_PER_TASK {
                let id = format!("worker-{task_idx:02}-{i:03}");
                let ts = chrono::Utc::now()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                s.upsert_worker(&id, r#"{"v":1}"#, &ts)
                    .await
                    .unwrap_or_else(|e| panic!("upsert {id} failed: {e:#}"));
            }
        }));
    }
    for h in handles {
        h.await.expect("task panicked");
    }
    let rows = store.list_workers().await.unwrap();
    assert_eq!(
        rows.len(),
        N_TASKS * WORKERS_PER_TASK,
        "expected {N_TASKS}×{WORKERS_PER_TASK} unique rows"
    );
}
