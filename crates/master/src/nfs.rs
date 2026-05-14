//! Slice 5: NFS test-marker helpers.
//!
//! Resolves the master's local copy of /srv/overmind/test-marker.txt,
//! reads its contents, and (re)writes it under `overmind reset-nfs-marker`.

use std::io;
use std::path::{Path, PathBuf};

use crate::config::MasterConfig;

pub const MARKER_FILENAME: &str = "test-marker.txt";

pub fn marker_path(cfg: &MasterConfig) -> PathBuf {
    Path::new(&cfg.master.nfs_export).join(MARKER_FILENAME)
}

pub fn read_local_marker(cfg: &MasterConfig) -> io::Result<String> {
    std::fs::read_to_string(marker_path(cfg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MasterConfig, MasterSection};

    fn cfg_with_export(export: &str) -> MasterConfig {
        MasterConfig {
            master: MasterSection {
                bind_addr: "0.0.0.0:8080".to_string(),
                rabbitmq_url: "amqp://localhost:5672".to_string(),
                database_url: "sqlite:///var/overmind/state.db".to_string(),
                docker_registry: "localhost:5000".to_string(),
                nfs_export: export.to_string(),
                nfs_host: "localhost".to_string(),
            },
            workers: vec![],
        }
    }

    #[test]
    fn marker_path_joins_nfs_export_with_marker_filename() {
        let cfg = cfg_with_export("/srv/overmind");
        assert_eq!(marker_path(&cfg), Path::new("/srv/overmind/test-marker.txt"));
    }

    #[test]
    fn read_local_marker_missing_returns_io_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = cfg_with_export(dir.path().to_str().unwrap());
        let err = read_local_marker(&cfg).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn read_local_marker_returns_file_contents() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("test-marker.txt");
        std::fs::write(&path, "overmind-master-1700000000\n").expect("write");
        let cfg = cfg_with_export(dir.path().to_str().unwrap());
        let got = read_local_marker(&cfg).expect("read");
        assert_eq!(got, "overmind-master-1700000000\n");
    }
}
