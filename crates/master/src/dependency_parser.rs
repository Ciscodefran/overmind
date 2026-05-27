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
