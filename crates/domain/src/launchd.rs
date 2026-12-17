//! Pure macOS `LaunchAgent` property-list validation and XML rendering for supervised Coord execution.

use std::collections::BTreeMap;

use crate::github_sync::validate_github_repo;

/// Default `LaunchAgent` label for the supervised Rust Coord monitor.
pub const DEFAULT_LAUNCHD_LABEL: &str = "com.rsh.coord.watch";

/// Minimum supported monitor polling interval in seconds.
pub const MIN_WATCH_INTERVAL_SECS: u64 = 10;

/// Maximum supported monitor polling interval in seconds.
pub const MAX_WATCH_INTERVAL_SECS: u64 = 120;

/// Typed specification for generating a macOS `launchd` `LaunchAgent` plist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchAgentSpec {
    /// Reverse-DNS `LaunchAgent` label (for example `com.rsh.coord.watch`).
    pub label: String,
    /// Absolute path to the compiled `coord` binary.
    pub coord_bin: String,
    /// Absolute path to `coord.sqlite`.
    pub db_path: String,
    /// GitHub `owner/repo` slug monitored by the Rust loop.
    pub repo: String,
    /// Polling cadence in seconds (`10..=120`).
    pub interval_secs: u64,
    /// Optional absolute path to `coord.sqlite.monitor.json` for CI-health checks.
    pub monitor_json_path: Option<String>,
    /// Optional absolute path to `waiting.tsv` for ledger/SLA checks.
    pub waiting_tsv_path: Option<String>,
    /// Working directory for the `LaunchAgent` process.
    pub working_directory: String,
    /// Absolute stdout log path.
    pub stdout_log_path: String,
    /// Absolute stderr log path.
    pub stderr_log_path: String,
    /// Explicit environment variables passed to `launchd` (for example `PATH`, `HOME`).
    pub environment: BTreeMap<String, String>,
}

/// Validation failure returned by [`validate_launchd_spec`] and [`render_launchd_plist`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LaunchdError {
    /// Label is empty or contains invalid characters.
    InvalidLabel(String),
    /// A required filesystem path is not absolute or contains control characters.
    InvalidPath {
        /// Field name that failed validation.
        field: &'static str,
        /// Rejected path value.
        value: String,
    },
    /// Interval is outside `10..=120` seconds.
    InvalidInterval(u64),
    /// Repository slug is not a valid `owner/repo`.
    InvalidRepository(String),
    /// Environment variable key or value is invalid.
    InvalidEnvironment(String),
}

impl std::fmt::Display for LaunchdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidLabel(label) => write!(f, "invalid LaunchAgent label: {label}"),
            Self::InvalidPath { field, value } => {
                write!(
                    f,
                    "LaunchAgent {field} must be a safe absolute path: {value}"
                )
            }
            Self::InvalidInterval(secs) => write!(
                f,
                "watch interval must be {MIN_WATCH_INTERVAL_SECS}..={MAX_WATCH_INTERVAL_SECS} seconds, got {secs}"
            ),
            Self::InvalidRepository(repo) => write!(f, "invalid GitHub repository: {repo}"),
            Self::InvalidEnvironment(key) => write!(f, "invalid environment entry: {key}"),
        }
    }
}

/// Validate all fields of a [`LaunchAgentSpec`] before XML generation.
///
/// # Errors
///
/// Returns a [`LaunchdError`] if the label, interval, repository, paths, or environment values are invalid.
pub fn validate_launchd_spec(spec: &LaunchAgentSpec) -> Result<(), LaunchdError> {
    if spec.label.is_empty()
        || spec.label.len() > 128
        || !spec
            .label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(LaunchdError::InvalidLabel(spec.label.clone()));
    }
    if !(MIN_WATCH_INTERVAL_SECS..=MAX_WATCH_INTERVAL_SECS).contains(&spec.interval_secs) {
        return Err(LaunchdError::InvalidInterval(spec.interval_secs));
    }
    validate_github_repo(&spec.repo)
        .map_err(|_| LaunchdError::InvalidRepository(spec.repo.clone()))?;
    validate_abs_path("coord_bin", &spec.coord_bin)?;
    validate_abs_path("db_path", &spec.db_path)?;
    validate_abs_path("working_directory", &spec.working_directory)?;
    validate_abs_path("stdout_log_path", &spec.stdout_log_path)?;
    validate_abs_path("stderr_log_path", &spec.stderr_log_path)?;
    if let Some(path) = &spec.monitor_json_path {
        validate_abs_path("monitor_json_path", path)?;
    }
    if let Some(path) = &spec.waiting_tsv_path {
        validate_abs_path("waiting_tsv_path", path)?;
    }
    for (key, value) in &spec.environment {
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || has_control_chars(value)
        {
            return Err(LaunchdError::InvalidEnvironment(key.clone()));
        }
    }
    Ok(())
}

/// Render a validated macOS `launchd` `LaunchAgent` XML plist supervised outside `Terminal.app`.
///
/// # Errors
///
/// Returns a [`LaunchdError`] when [`validate_launchd_spec`] rejects any field.
pub fn render_launchd_plist(spec: &LaunchAgentSpec) -> Result<String, LaunchdError> {
    validate_launchd_spec(spec)?;
    let mut args = vec![
        spec.coord_bin.clone(),
        spec.db_path.clone(),
        "watch".to_owned(),
        "--repo".to_owned(),
        spec.repo.clone(),
        "--interval".to_owned(),
        spec.interval_secs.to_string(),
    ];
    if let Some(monitor_json) = &spec.monitor_json_path {
        args.push("--monitor-json".to_owned());
        args.push(monitor_json.clone());
    }
    if let Some(waiting_tsv) = &spec.waiting_tsv_path {
        args.push("--waiting-tsv".to_owned());
        args.push(waiting_tsv.clone());
    }

    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n");
    xml.push_str("<plist version=\"1.0\">\n<dict>\n");
    push_kv_string(&mut xml, "Label", &spec.label);
    xml.push_str("  <key>ProgramArguments</key>\n  <array>\n");
    for arg in &args {
        xml.push_str("    <string>");
        push_xml_escaped(&mut xml, arg);
        xml.push_str("</string>\n");
    }
    xml.push_str("  </array>\n");
    push_kv_string(&mut xml, "WorkingDirectory", &spec.working_directory);
    xml.push_str("  <key>RunAtLoad</key>\n  <true/>\n");
    xml.push_str("  <key>KeepAlive</key>\n  <dict>\n    <key>SuccessfulExit</key>\n    <false/>\n  </dict>\n");
    xml.push_str("  <key>ThrottleInterval</key>\n  <integer>10</integer>\n");
    xml.push_str("  <key>Umask</key>\n  <integer>63</integer>\n");
    push_kv_string(&mut xml, "ProcessType", "Background");
    push_kv_string(&mut xml, "StandardOutPath", &spec.stdout_log_path);
    push_kv_string(&mut xml, "StandardErrorPath", &spec.stderr_log_path);
    if !spec.environment.is_empty() {
        xml.push_str("  <key>EnvironmentVariables</key>\n  <dict>\n");
        for (key, value) in &spec.environment {
            xml.push_str("    <key>");
            push_xml_escaped(&mut xml, key);
            xml.push_str("</key>\n    <string>");
            push_xml_escaped(&mut xml, value);
            xml.push_str("</string>\n");
        }
        xml.push_str("  </dict>\n");
    }
    xml.push_str("</dict>\n</plist>\n");
    Ok(xml)
}

fn validate_abs_path(field: &'static str, value: &str) -> Result<(), LaunchdError> {
    if !value.starts_with('/') || value.len() > 1_024 || has_control_chars(value) {
        return Err(LaunchdError::InvalidPath {
            field,
            value: value.to_owned(),
        });
    }
    Ok(())
}

fn has_control_chars(value: &str) -> bool {
    value.bytes().any(|b| b < 0x20 || b == 0x7f)
}

fn push_kv_string(out: &mut String, key: &str, value: &str) {
    out.push_str("  <key>");
    push_xml_escaped(out, key);
    out.push_str("</key>\n  <string>");
    push_xml_escaped(out, value);
    out.push_str("</string>\n");
}

fn push_xml_escaped(out: &mut String, input: &str) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec() -> LaunchAgentSpec {
        let mut environment = BTreeMap::new();
        environment.insert("HOME".to_owned(), "/Users/boon".to_owned());
        environment.insert(
            "PATH".to_owned(),
            "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".to_owned(),
        );
        LaunchAgentSpec {
            label: DEFAULT_LAUNCHD_LABEL.to_owned(),
            coord_bin: "/Users/boon/App/coord/target/release/coord".to_owned(),
            db_path: "/Users/boon/Library/Application Support/Coord/coord.sqlite".to_owned(),
            repo: "royalsilkholidays/rsh-erp".to_owned(),
            interval_secs: 60,
            monitor_json_path: Some(
                "/Users/boon/Library/Application Support/Coord/coord.sqlite.monitor.json"
                    .to_owned(),
            ),
            waiting_tsv_path: Some("/Users/boon/coord/waiting.tsv".to_owned()),
            working_directory: "/Users/boon/Library/Application Support/Coord".to_owned(),
            stdout_log_path: "/Users/boon/Library/Logs/Coord/watch.out.log".to_owned(),
            stderr_log_path: "/Users/boon/Library/Logs/Coord/watch.err.log".to_owned(),
            environment,
        }
    }

    #[test]
    fn renders_valid_launchagent_plist_with_keepalive_and_escaping() {
        let mut spec = sample_spec();
        spec.environment
            .insert("NOTE".to_owned(), "a & b <c>".to_owned());
        let xml = render_launchd_plist(&spec).expect("valid plist");
        assert!(xml.contains("<string>com.rsh.coord.watch</string>"));
        assert!(xml.contains("<key>KeepAlive</key>"));
        assert!(xml.contains("<key>SuccessfulExit</key>\n    <false/>"));
        assert!(xml.contains("<key>Umask</key>\n  <integer>63</integer>"));
        assert!(xml.contains("<string>a &amp; b &lt;c&gt;</string>"));
        assert!(xml.contains("<string>--monitor-json</string>"));
    }

    #[test]
    fn rejects_invalid_interval_relative_paths_and_bad_label() {
        let mut bad_interval = sample_spec();
        bad_interval.interval_secs = 5;
        assert_eq!(
            render_launchd_plist(&bad_interval),
            Err(LaunchdError::InvalidInterval(5))
        );

        let mut relative_db = sample_spec();
        relative_db.db_path = "relative/coord.sqlite".to_owned();
        assert!(matches!(
            render_launchd_plist(&relative_db),
            Err(LaunchdError::InvalidPath {
                field: "db_path",
                ..
            })
        ));

        let mut bad_label = sample_spec();
        bad_label.label = "bad label!".to_owned();
        assert!(matches!(
            render_launchd_plist(&bad_label),
            Err(LaunchdError::InvalidLabel(_))
        ));
    }
}
