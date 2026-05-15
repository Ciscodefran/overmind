//! Slice 6: master-side tracer image build + push.
//!
//! `image_tag` resolves the slice-6 tracer image URL from config.
//! `build_and_push` shells out to `docker build` + `docker push`
//! (added in the next task).

use crate::config::MasterConfig;

pub fn image_tag(cfg: &MasterConfig) -> String {
    format!("{}/overmind/tracer:latest", cfg.master.docker_registry)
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
            },
            workers: vec![],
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
