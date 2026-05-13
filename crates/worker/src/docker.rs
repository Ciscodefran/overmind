//! Thin bollard wrapper. Single responsibility: run a command in a
//! transient container and return the container id + exit code.

use anyhow::{Context, Result};
use bollard::container::{
    Config, CreateContainerOptions, StartContainerOptions, WaitContainerOptions,
};
use bollard::image::CreateImageOptions;
use bollard::models::HostConfig;
use bollard::Docker;
use futures_util::StreamExt;

pub struct DockerSpawner {
    client: Docker,
}

pub struct ContainerOutcome {
    pub container_id: String,
    pub exit_code: i64,
}

impl DockerSpawner {
    pub fn connect() -> Result<Self> {
        let client =
            Docker::connect_with_unix_defaults().context("connecting to /var/run/docker.sock")?;
        Ok(Self { client })
    }

    /// Ensure the image is present locally — pull only if missing.
    async fn ensure_image(&self, image: &str) -> Result<()> {
        if self.client.inspect_image(image).await.is_ok() {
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
        let mut wait_stream = self.client.wait_container::<String>(
            &container_id,
            None::<WaitContainerOptions<String>>,
        );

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
}
