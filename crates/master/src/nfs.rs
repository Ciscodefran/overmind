//! Slice 5: NFS test-marker helpers.
//!
//! Resolves the master's local copy of /srv/overmind/test-marker.txt,
//! reads its contents, and (re)writes it under `overmind reset-nfs-marker`.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::MasterConfig;

pub const MARKER_FILENAME: &str = "test-marker.txt";

pub fn marker_path(cfg: &MasterConfig) -> PathBuf {
    Path::new(&cfg.master.nfs_export).join(MARKER_FILENAME)
}

pub fn read_local_marker(cfg: &MasterConfig) -> io::Result<String> {
    std::fs::read_to_string(marker_path(cfg))
}

/// Write `/srv/overmind/test-marker.txt` (or the cfg-resolved path) with
/// a fresh `overmind-master-<unix-ts>\n` body. When `set_perms` is true,
/// also chowns the file to `1000:1000` and chmods to `0644` — this path
/// requires the calling process to have CAP_CHOWN (typically root). Tests
/// pass `set_perms=false` so they work without root.
pub fn reset_marker(cfg: &MasterConfig, set_perms: bool) -> io::Result<()> {
    let path = marker_path(cfg);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let body = format!("overmind-master-{ts}\n");
    std::fs::write(&path, body)?;
    if set_perms {
        set_marker_perms(&path)?;
    }
    Ok(())
}

/// chown 1000:1000 + chmod 0644. Separate from `reset_marker` so tests
/// can exercise the write path without root.
pub fn set_marker_perms(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::os::unix::fs::chown(path, Some(1000), Some(1000))?;
    let perms = std::fs::Permissions::from_mode(0o644);
    std::fs::set_permissions(path, perms)?;
    Ok(())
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
    fn marker_path_joins_nfs_export_with_marker_filename() {
        let cfg = cfg_with_export("/srv/overmind");
        assert_eq!(
            marker_path(&cfg),
            Path::new("/srv/overmind/test-marker.txt")
        );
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

    #[test]
    fn reset_marker_writes_ts_content() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = cfg_with_export(dir.path().to_str().unwrap());
        super::reset_marker(&cfg, /* set_perms */ false).expect("reset");
        let path = marker_path(&cfg);
        let content = std::fs::read_to_string(&path).expect("read");
        assert!(
            content.starts_with("overmind-master-"),
            "expected ts content prefix, got: {content:?}"
        );
        assert!(content.ends_with('\n'), "content should end with newline");
        let ts_str = content
            .trim()
            .strip_prefix("overmind-master-")
            .expect("ts present");
        let ts: u64 = ts_str.parse().expect("ts parses as u64");
        // Within the last hour and not in the future — sanity check.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(ts <= now, "ts {ts} > now {now}");
        assert!(ts >= now - 3600, "ts {ts} too old for now={now}");
    }

    #[test]
    fn reset_marker_overwrites_existing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = cfg_with_export(dir.path().to_str().unwrap());
        let path = marker_path(&cfg);
        std::fs::write(&path, "overmind-master-1700000000\n").expect("seed");
        super::reset_marker(&cfg, false).expect("reset");
        let content = std::fs::read_to_string(&path).expect("read");
        assert_ne!(content, "overmind-master-1700000000\n");
        assert!(content.starts_with("overmind-master-"));
    }
}
