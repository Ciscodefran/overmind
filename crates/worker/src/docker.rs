//! Thin bollard wrapper. Two entry points:
//!   - `run` (Slice 2/3/4): transient container, no bind mounts, exit
//!     code only. auto_remove=true.
//!   - `run_with_assertions` (Slice 5): bind-mounted /mnt/overmind:ro,
//!     stdout capture up to MAX_STDOUT_BYTES, explicit remove after
//!     wait (auto_remove racing the attach drain is the reason we drop
//!     auto_remove on this path).

use anyhow::{Context, Result};
use bollard::container::{
    AttachContainerOptions, Config, CreateContainerOptions, KillContainerOptions, LogOutput,
    RemoveContainerOptions, StartContainerOptions, WaitContainerOptions,
};
use bollard::image::CreateImageOptions;
use bollard::models::{HostConfig, Mount, MountTypeEnum};
use bollard::Docker;
use futures_util::StreamExt;

pub const MAX_STDOUT_BYTES: usize = 4096;
const TRUNC_SUFFIX: &str = "[truncated]";

/// Returns `true` when the image reference uses a mutable tag — either
/// an explicit `:latest` or no tag at all (Docker's implicit default is
/// `latest`). All other tags (semver, digest pins) are treated as
/// immutable for local-cache purposes.
///
/// The parse is intentionally simple: we slice off any leading
/// `<registry-host>:<port>/` prefix by looking at the substring after
/// the last `/`, then check for a trailing `:latest` or absence of `:`.
fn is_mutable_tag(image: &str) -> bool {
    let last_segment = image.rsplit('/').next().unwrap_or(image);
    match last_segment.rsplit_once(':') {
        Some((_, tag)) => tag == "latest",
        None => true,
    }
}

pub struct DockerSpawner {
    pub(crate) client: Docker,
}

pub struct ContainerOutcome {
    pub container_id: String,
    pub exit_code: i64,
}

pub struct ContainerWithStdout {
    pub container_id: String,
    pub exit_code: i64,
    pub stdout: String,
    #[allow(dead_code)]
    pub stdout_truncated: bool,
}

impl DockerSpawner {
    pub fn connect() -> Result<Self> {
        let client =
            Docker::connect_with_unix_defaults().context("connecting to /var/run/docker.sock")?;
        Ok(Self { client })
    }

    /// Ensure the image is present locally and up to date.
    ///
    /// Mutable tags (`:latest` or no tag, which defaults to `latest`)
    /// always trigger a registry pull — Docker's pull semantics make
    /// this a single manifest HEAD when the local digest is current,
    /// so the wire cost is negligible on a LAN registry. The skip-if-
    /// inspect-succeeds shortcut survives only for immutable tags
    /// (semver, digest references), where the local cache is
    /// authoritative.
    ///
    /// Slice 6 (Codex PR review high finding #1): without this
    /// behaviour, `overmind build-tracer` would push a fresh image
    /// that workers with a pre-existing `<registry>/overmind/tracer:latest`
    /// cached locally would silently ignore, running the old image
    /// indefinitely.
    async fn ensure_image(&self, image: &str) -> Result<()> {
        if !is_mutable_tag(image) && self.client.inspect_image(image).await.is_ok() {
            return Ok(());
        }
        tracing::info!("pulling image {image}");
        let opts = CreateImageOptions {
            from_image: image.to_string(),
            ..Default::default()
        };
        let mut stream = self.client.create_image(Some(opts), None, None);
        while let Some(chunk) = stream.next().await {
            let info = chunk.with_context(|| format!("pulling image {image}"))?;
            if let Some(status) = info.status {
                tracing::debug!("docker pull {image}: {status}");
            }
        }
        Ok(())
    }

    /// Run `cmd` in a fresh container created from `image`. The
    /// `on_started` callback is invoked synchronously once the
    /// container has started (between `start_container` and
    /// `wait_container`), giving the caller a chance to log the
    /// container id before the function blocks on the wait future.
    /// Returns when the container has exited.
    pub async fn run<F>(
        &self,
        image: &str,
        cmd: &[String],
        on_started: F,
    ) -> Result<ContainerOutcome>
    where
        F: FnOnce(&str),
    {
        self.ensure_image(image).await?;

        let cmd_vec: Vec<String> = cmd.to_vec();
        let config = Config::<String> {
            image: Some(image.to_string()),
            cmd: Some(cmd_vec),
            host_config: Some(HostConfig {
                auto_remove: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };

        let created = self
            .client
            .create_container::<String, String>(None::<CreateContainerOptions<String>>, config)
            .await
            .context("creating container")?;
        let container_id = created.id;

        // Subscribe to wait_container BEFORE start_container so we
        // can't miss a fast exit. bollard documents this pattern.
        let mut wait_stream = self
            .client
            .wait_container::<String>(&container_id, None::<WaitContainerOptions<String>>);

        self.client
            .start_container::<String>(&container_id, None::<StartContainerOptions<String>>)
            .await
            .context("starting container")?;

        // Fire the callback now: the container has started, the
        // caller can log immediately, and we have not yet awaited the
        // (potentially long) wait future.
        on_started(&container_id);

        let wait_msg = wait_stream
            .next()
            .await
            .context("wait_container stream closed before producing a result")?
            .context("waiting for container exit")?;

        Ok(ContainerOutcome {
            container_id,
            exit_code: wait_msg.status_code,
        })
    }

    /// Slice 5: cheap clone of the underlying bollard client so the
    /// watchdog task can independently call `kill`. `bollard::Docker`
    /// implements `Clone`.
    pub fn clone_handle(&self) -> DockerSpawner {
        Self {
            client: self.client.clone(),
        }
    }

    /// Slice 5 variant of `run`. Bind-mounts `/mnt/overmind:ro` inside the
    /// container, captures stdout up to `MAX_STDOUT_BYTES` and drops
    /// `auto_remove` so attach can drain without racing the engine's
    /// remove. The container is removed (force=true) after wait returns.
    ///
    /// `id_tx` is a `watch::Sender<Option<String>>` that the caller can
    /// also peek from. We update it to `Some(id)` as soon as the
    /// container exists, so a caller watching from an outer timeout can
    /// still recover the id to issue best-effort kill + remove cleanup
    /// after this future is dropped.
    pub async fn run_with_assertions<F>(
        &self,
        image: &str,
        cmd: &[String],
        id_tx: tokio::sync::watch::Sender<Option<String>>,
        on_started: F,
    ) -> Result<ContainerWithStdout>
    where
        F: FnOnce(&str),
    {
        self.ensure_image(image).await?;

        let mounts = vec![Mount {
            target: Some("/mnt/overmind".to_string()),
            source: Some("/mnt/overmind".to_string()),
            typ: Some(MountTypeEnum::BIND),
            read_only: Some(true),
            ..Default::default()
        }];

        let cmd_vec: Vec<String> = cmd.to_vec();
        let config = Config::<String> {
            image: Some(image.to_string()),
            cmd: Some(cmd_vec),
            host_config: Some(HostConfig {
                auto_remove: Some(false),
                mounts: Some(mounts),
                ..Default::default()
            }),
            ..Default::default()
        };

        let created = self
            .client
            .create_container::<String, String>(None::<CreateContainerOptions<String>>, config)
            .await
            .context("creating assertion container")?;
        let container_id = created.id;
        let _ = id_tx.send(Some(container_id.clone()));

        // From this point on, ANY error return MUST also force-remove
        // the container. attach/start/wait can fail on routine engine
        // hiccups (e.g. another process killed the container before
        // start), and `auto_remove=false` means an early Err here would
        // otherwise leak the created container plus its bind mount.
        // Wrap the post-create work in an async block so we have a
        // single Err arm responsible for cleanup.
        let id_for_inner = container_id.clone();
        let inner: Result<(i64, String, bool)> = async {
            let mut wait_stream = self
                .client
                .wait_container::<String>(&id_for_inner, None::<WaitContainerOptions<String>>);

            let attach = self
                .client
                .attach_container::<String>(
                    &id_for_inner,
                    Some(AttachContainerOptions::<String> {
                        stdout: Some(true),
                        stream: Some(true),
                        logs: Some(true),
                        ..Default::default()
                    }),
                )
                .await
                .context("attaching to assertion container")?;

            let drain_handle: tokio::task::JoinHandle<(String, bool)> = tokio::spawn(async move {
                let mut buf: Vec<u8> = Vec::new();
                let mut truncated = false;
                let mut output = attach.output;
                while let Some(chunk) = output.next().await {
                    let Ok(out) = chunk else {
                        break;
                    };
                    if let LogOutput::StdOut { message } = out {
                        if buf.len() < MAX_STDOUT_BYTES {
                            let room = MAX_STDOUT_BYTES.saturating_sub(buf.len());
                            let take = message.len().min(room);
                            buf.extend_from_slice(&message[..take]);
                            if take < message.len() {
                                truncated = true;
                            }
                        } else {
                            truncated = true;
                        }
                    }
                }
                (String::from_utf8_lossy(&buf).into_owned(), truncated)
            });

            self.client
                .start_container::<String>(&id_for_inner, None::<StartContainerOptions<String>>)
                .await
                .context("starting assertion container")?;

            on_started(&id_for_inner);

            let wait_msg = wait_stream
                .next()
                .await
                .context("wait_container stream closed before producing a result")?
                .context("waiting for assertion container exit")?;

            let (mut stdout, truncated) = drain_handle.await.unwrap_or_else(|e| {
                tracing::warn!("attach drain task join error: {e}");
                (String::new(), false)
            });
            if truncated && !stdout.ends_with(TRUNC_SUFFIX) {
                stdout.push_str(TRUNC_SUFFIX);
            }

            // Success-path remove. Failure here only logs (the caller
            // still gets the captured stdout + exit code).
            if let Err(e) = self
                .client
                .remove_container(
                    &id_for_inner,
                    Some(RemoveContainerOptions {
                        force: true,
                        ..Default::default()
                    }),
                )
                .await
            {
                tracing::warn!("failed to remove assertion container {id_for_inner}: {e:#}");
            }

            Ok((wait_msg.status_code, stdout, truncated))
        }
        .await;

        let (exit_code, stdout, stdout_truncated) = match inner {
            Ok(v) => v,
            Err(e) => {
                // Bounded best-effort cleanup. The container exists (we
                // created it above) but we failed somewhere in
                // attach/start/wait/drain. Without this, every routine
                // engine error during the assertion path would orphan
                // a container that still holds the /mnt/overmind bind.
                match tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    self.remove_force(&container_id),
                )
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(rm)) => tracing::warn!(
                        "post-error cleanup: remove failed for {container_id}: {rm:#}"
                    ),
                    Err(_) => {
                        tracing::warn!("post-error cleanup: remove timed out for {container_id}")
                    }
                }
                return Err(e);
            }
        };

        Ok(ContainerWithStdout {
            container_id,
            exit_code,
            stdout,
            stdout_truncated,
        })
    }

    /// Slice 5: kill a running container by id. Used by the watchdog
    /// path in `runtime.rs`. Returns Ok even if the container has
    /// already exited (bollard returns 404; we treat that as success).
    pub async fn kill(&self, container_id: &str) -> Result<()> {
        match self
            .client
            .kill_container(
                container_id,
                Some(KillContainerOptions { signal: "SIGKILL" }),
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 404, ..
            }) => Ok(()),
            Err(e) => Err(e).context("kill_container"),
        }
    }

    /// Slice 5: force-remove a container by id. Used by the timeout
    /// cleanup path in `runtime.rs` to reap a container whose
    /// `run_with_assertions` future was dropped before its own
    /// `remove_container` ran. 404 means "already gone" — treat as Ok.
    pub async fn remove_force(&self, container_id: &str) -> Result<()> {
        match self
            .client
            .remove_container(
                container_id,
                Some(RemoveContainerOptions {
                    force: true,
                    ..Default::default()
                }),
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 404, ..
            }) => Ok(()),
            Err(e) => Err(e).context("remove_container"),
        }
    }
}

#[async_trait::async_trait]
impl crate::nfs_execution::DockerKill for DockerSpawner {
    async fn kill(&self, container_id: &str) -> anyhow::Result<()> {
        DockerSpawner::kill(self, container_id).await
    }
    async fn remove_force(&self, container_id: &str) -> anyhow::Result<()> {
        DockerSpawner::remove_force(self, container_id).await
    }
}

#[cfg(test)]
mod docker_tests {
    use super::*;

    /// Gate on the env var so workstations without Docker aren't broken.
    /// CI/local with Docker exports OVERMIND_DOCKER_TESTS=1 to opt in.
    fn docker_or_skip() -> Option<DockerSpawner> {
        if std::env::var("OVERMIND_DOCKER_TESTS").is_err() {
            return None;
        }
        DockerSpawner::connect().ok()
    }

    #[test]
    fn is_mutable_tag_recognises_explicit_latest() {
        assert!(is_mutable_tag("busybox:latest"));
        assert!(is_mutable_tag("alpine:latest"));
        assert!(is_mutable_tag("localhost:5000/overmind/tracer:latest"));
        assert!(is_mutable_tag("master.tailnet:5000/overmind/tracer:latest"));
    }

    #[test]
    fn is_mutable_tag_recognises_implicit_latest() {
        assert!(is_mutable_tag("busybox"));
        assert!(is_mutable_tag("alpine"));
        assert!(is_mutable_tag("localhost:5000/overmind/tracer"));
    }

    #[test]
    fn is_mutable_tag_rejects_specific_tags() {
        assert!(!is_mutable_tag("busybox:1.36"));
        assert!(!is_mutable_tag("alpine:3.19"));
        assert!(!is_mutable_tag("localhost:5000/overmind/tracer:v1"));
        assert!(!is_mutable_tag(
            "master.tailnet:5000/overmind/tracer:2026-05-15"
        ));
    }

    #[test]
    fn is_mutable_tag_rejects_digest_pins() {
        // Digest references contain `@sha256:…` after the repo. The
        // last `/` segment splits to `tracer@sha256` (no `:` before
        // the digest if no tag), which `rsplit_once(':')` either
        // misses (treats as no tag → mutable) or matches the digest
        // prefix. Either way, the right semantic is "immutable". For
        // simplicity, we accept the false-positive of "no `:` after
        // last `/` reads as mutable"; digest-pinned images are not
        // a slice-6 use case. Phase 2 can revisit if digest refs
        // become common.
        //
        // What we DO need to handle: `image@sha256:abc` (with a `:`
        // inside the digest). `rsplit_once(':')` gives tag="abc"
        // which is not "latest" → returns false. Correct.
        assert!(!is_mutable_tag("alpine@sha256:abcdef1234567890"));
        assert!(!is_mutable_tag(
            "localhost:5000/overmind/tracer@sha256:abcdef1234567890"
        ));
    }

    #[tokio::test]
    async fn run_with_assertions_captures_stdout_under_cap() {
        let Some(spawner) = docker_or_skip() else {
            return;
        };
        let _ = std::fs::create_dir_all("/mnt/overmind");
        let (id_tx, _id_rx) = tokio::sync::watch::channel(None);
        let result = spawner
            .run_with_assertions(
                "busybox:latest",
                &[
                    "sh".into(),
                    "-c".into(),
                    "printf 'overmind-master-1700000000\\n'".into(),
                ],
                id_tx,
                |_| {},
            )
            .await
            .expect("run_with_assertions");
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.trim(), "overmind-master-1700000000");
        assert!(!result.stdout_truncated);
    }

    #[tokio::test]
    async fn run_with_assertions_truncates_at_max_bytes() {
        let Some(spawner) = docker_or_skip() else {
            return;
        };
        let _ = std::fs::create_dir_all("/mnt/overmind");
        // Print 8 KiB of 'a' — exceeds MAX_STDOUT_BYTES = 4096.
        let (id_tx, _id_rx) = tokio::sync::watch::channel(None);
        let result = spawner
            .run_with_assertions(
                "busybox:latest",
                &[
                    "sh".into(),
                    "-c".into(),
                    "head -c 8192 /dev/zero | tr '\\0' 'a'".into(),
                ],
                id_tx,
                |_| {},
            )
            .await
            .expect("run_with_assertions");
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout_truncated);
        assert!(result.stdout.ends_with("[truncated]"));
        let body = result.stdout.strip_suffix("[truncated]").unwrap();
        assert_eq!(body.len(), MAX_STDOUT_BYTES);
    }
}
