//! Master-side `submit-test-job` flow. Full implementation lives in
//! Task 8; this task only adds the cmd-env parser so it can be TDD'd
//! against in isolation.

/// Default command run inside the busybox container when the operator
/// does not override `OVERMIND_TEST_CMD`.
pub const DEFAULT_CMD: &[&str] = &["echo", "hello"];

/// Parse `OVERMIND_TEST_CMD` (a JSON array of strings) into an owned
/// `Vec<String>`. Returns `Ok(None)` when the env is unset or empty,
/// `Ok(Some(_))` when it parses cleanly, and `Err(_)` on malformed
/// input. Test-only surface — see spec §6 step 7 and §12.
pub fn parse_cmd_env(raw: Option<&str>) -> Result<Option<Vec<String>>, String> {
    match raw {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => {
            let v: Vec<String> = serde_json::from_str(s)
                .map_err(|e| format!("OVERMIND_TEST_CMD is not a JSON array of strings: {e}"))?;
            if v.is_empty() {
                return Err("OVERMIND_TEST_CMD must contain at least one argument".to_string());
            }
            Ok(Some(v))
        }
    }
}

/// Resolve the effective cmd: env override if present, otherwise the
/// hard-coded default. Used by `submit_test_job` (Task 8).
pub fn effective_cmd(env_value: Option<&str>) -> Result<Vec<String>, String> {
    match parse_cmd_env(env_value)? {
        Some(v) => Ok(v),
        None => Ok(DEFAULT_CMD.iter().map(|s| (*s).to_string()).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_env_returns_none() {
        assert_eq!(parse_cmd_env(None).unwrap(), None);
    }

    #[test]
    fn whitespace_only_env_returns_none() {
        assert_eq!(parse_cmd_env(Some("   ")).unwrap(), None);
    }

    #[test]
    fn valid_json_array_parses() {
        let got = parse_cmd_env(Some(r#"["sleep","10"]"#)).unwrap();
        assert_eq!(got, Some(vec!["sleep".to_string(), "10".to_string()]));
    }

    #[test]
    fn empty_array_is_rejected() {
        let err = parse_cmd_env(Some("[]")).unwrap_err();
        assert!(err.contains("at least one"), "got: {err}");
    }

    #[test]
    fn non_array_is_rejected() {
        let err = parse_cmd_env(Some("\"echo hello\"")).unwrap_err();
        assert!(err.contains("OVERMIND_TEST_CMD"), "got: {err}");
    }

    #[test]
    fn effective_cmd_defaults_when_unset() {
        assert_eq!(effective_cmd(None).unwrap(), vec!["echo", "hello"]);
    }

    #[test]
    fn effective_cmd_uses_override_when_set() {
        let got = effective_cmd(Some(r#"["sleep","5"]"#)).unwrap();
        assert_eq!(got, vec!["sleep", "5"]);
    }
}
