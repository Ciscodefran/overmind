//! Slice 6: master-side tracer image build + push.
//!
//! `image_tag` resolves the slice-6 tracer image URL from config.
//! `build_and_push` shells out to `docker build` + `docker push`.

use anyhow::{bail, Context, Result};
use std::path::Path;
use std::process::Command;

use crate::config::MasterConfig;

/// Slice 6 tracer image URL. Composed as
/// `<cfg.master.docker_registry>/overmind/tracer:latest`.
///
/// Used by `build_and_push` for the docker build/push tag and by
/// `submit::default_image` as the `Job.image` for the tracer flow.
/// Both consumers agree on this string so the worker pulls exactly
/// what the master pushed.
pub fn image_tag(cfg: &MasterConfig) -> String {
    format!("{}/overmind/tracer:latest", cfg.master.docker_registry)
}

/// Build `<context>/Dockerfile` and push the result to the registry
/// derived from `cfg.master.docker_registry`. Shells out to `docker`
/// twice; stdout/stderr inherit the calling process's streams so the
/// operator sees the build log in real time.
///
/// Errors:
///   - `Dockerfile not found at <path>` — context doesn't contain a Dockerfile.
///   - `docker build exited with status …` — non-zero from the build.
///   - `docker push exited with status …` — non-zero from the push (registry
///     unreachable, auth failure, etc.).
pub fn build_and_push(cfg: &MasterConfig, context: &Path) -> Result<()> {
    let dockerfile = context.join("Dockerfile");
    if !dockerfile.is_file() {
        bail!("Dockerfile not found at {}", dockerfile.display());
    }
    let tag = image_tag(cfg);

    let status = Command::new("docker")
        .args(["build", "-t", &tag])
        .arg(context)
        .status()
        .context("invoking `docker build`")?;
    if !status.success() {
        bail!("`docker build` exited with status {status}");
    }

    let status = Command::new("docker")
        .args(["push", &tag])
        .status()
        .context("invoking `docker push`")?;
    if !status.success() {
        bail!("`docker push` exited with status {status}");
    }

    tracing::info!("pushed {tag}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MasterConfig, MasterSection};

    fn cfg(registry: &str) -> MasterConfig {
        MasterConfig {
            master: MasterSection {
                bind_addr: "0.0.0.0:8080".to_string(),
                rabbitmq_url: "amqp://localhost:5672".to_string(),
                database_url: "sqlite:///var/overmind/state.db".to_string(),
                docker_registry: registry.to_string(),
                nfs_export: "/srv/overmind".to_string(),
                nfs_host: Some("localhost".to_string()),
                heartbeat: None,
                reconciler: None,
            },
            workers: vec![],
            accounts: vec![],
            token_cooldown: Default::default(),
            retry_policy: Default::default(),
        }
    }

    #[test]
    fn image_tag_format_is_registry_slash_overmind_slash_tracer_latest() {
        let c = cfg("master.tailnet:5000");
        assert_eq!(image_tag(&c), "master.tailnet:5000/overmind/tracer:latest");
    }

    #[test]
    fn image_tag_localhost() {
        let c = cfg("localhost:5000");
        assert_eq!(image_tag(&c), "localhost:5000/overmind/tracer:latest");
    }
}
