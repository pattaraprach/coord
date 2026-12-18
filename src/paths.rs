//! Cross-platform data and database path resolution backed by `etcetera`.
//!
//! Precedence:
//! 1. `COORD_DB` (explicit database file path)
//! 2. `COORD_DATA_DIR` (directory containing `coord.sqlite`)
//! 3. OS-appropriate default via `etcetera`:
//!    - macOS: `~/Library/Application Support/Coord/coord.sqlite` (unless `XDG_DATA_HOME` is set)
//!    - Linux / other Unix: `$XDG_DATA_HOME/coord/coord.sqlite` or `~/.local/share/coord/coord.sqlite`
//!    - Windows: `etcetera::choose_app_strategy` data directory + `coord.sqlite`

use std::path::{Path, PathBuf};

use coord_intake::mockup_sync::{DEFAULT_REMOTE_DIR, MOCKUP_REMOTE_DIR_ENV, is_valid_remote_dir};
use etcetera::{AppStrategy as _, AppStrategyArgs, choose_app_strategy};

const APP_TOP_LEVEL_DOMAIN: &str = "local";
const APP_AUTHOR: &str = "coord";
const APP_NAME: &str = "Coord";
const DB_FILE_NAME: &str = "coord.sqlite";
const CODEOWNERS_ENV: &str = "COORD_CODEOWNERS";

fn app_args() -> AppStrategyArgs {
    AppStrategyArgs {
        top_level_domain: APP_TOP_LEVEL_DOMAIN.to_owned(),
        author: APP_AUTHOR.to_owned(),
        app_name: APP_NAME.to_owned(),
    }
}

fn non_empty(raw: Option<String>) -> Option<String> {
    raw.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Platform app-strategy database path (`~/.local/share/coord/coord.sqlite` on XDG systems).
pub(crate) fn app_strategy_db_path() -> Option<PathBuf> {
    choose_app_strategy(app_args())
        .ok()
        .map(|strategy| strategy.in_data_dir(DB_FILE_NAME))
}

#[cfg(target_os = "macos")]
fn platform_default_db_path() -> Option<PathBuf> {
    use etcetera::base_strategy::{Apple, BaseStrategy as _};
    Apple::new()
        .ok()
        .map(|base| base.data_dir().join(APP_NAME).join(DB_FILE_NAME))
        .or_else(app_strategy_db_path)
}

#[cfg(not(target_os = "macos"))]
fn platform_default_db_path() -> Option<PathBuf> {
    app_strategy_db_path()
}

fn resolve_db_path_with<F, D>(lookup_env: F, platform_default: D) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
    D: FnOnce() -> Option<PathBuf>,
{
    if let Some(explicit_db) = non_empty(lookup_env("COORD_DB")) {
        return Some(PathBuf::from(explicit_db));
    }
    if let Some(data_dir) = non_empty(lookup_env("COORD_DATA_DIR")) {
        return Some(PathBuf::from(data_dir).join(DB_FILE_NAME));
    }
    if let Some(xdg_data_home) = non_empty(lookup_env("XDG_DATA_HOME")) {
        let xdg_path = PathBuf::from(xdg_data_home);
        if xdg_path.is_absolute() {
            return Some(xdg_path.join("coord").join(DB_FILE_NAME));
        }
    }
    platform_default()
}

/// Resolve the default `coord.sqlite` location from environment overrides or OS defaults.
pub(crate) fn default_db_path() -> Option<PathBuf> {
    default_db_path_with(env_var)
}

/// [`default_db_path`] with an injected environment lookup.
pub(crate) fn default_db_path_with(lookup_env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    resolve_db_path_with(lookup_env, platform_default_db_path)
}

/// Resolve an existing `coord.sqlite` path for commands that accept `_` as a placeholder DB argument.
pub(crate) fn resolve_existing_db_path(explicit_db: &str) -> Option<String> {
    if explicit_db != "_" && Path::new(explicit_db).exists() {
        return Some(explicit_db.to_owned());
    }
    let primary = default_db_path();
    if let Some(path) = primary.as_ref().filter(|p| p.exists()) {
        return path.to_str().map(str::to_owned);
    }
    let fallback = app_strategy_db_path();
    if let Some(path) = fallback
        .as_ref()
        .filter(|p| primary.as_ref() != Some(*p) && p.exists())
    {
        return path.to_str().map(str::to_owned);
    }
    None
}

/// Resolve the default legacy `waiting.tsv` location inside the user's home directory.
pub(crate) fn default_waiting_tsv_path() -> Option<PathBuf> {
    etcetera::home_dir()
        .ok()
        .map(|home| home.join("coord").join("waiting.tsv"))
}

fn resolve_codeowners_path_with<F, H>(lookup_env: F, home_dir: H) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
    H: FnOnce() -> Option<PathBuf>,
{
    if let Some(explicit) = non_empty(lookup_env(CODEOWNERS_ENV)) {
        return Some(PathBuf::from(explicit));
    }
    home_dir().map(|home| {
        home.join("src")
            .join("rsh-erp")
            .join(".github")
            .join("CODEOWNERS")
    })
}

/// Resolve the default `.github/CODEOWNERS` path from `COORD_CODEOWNERS` or `$HOME/src/rsh-erp/.github/CODEOWNERS`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "env-backed path helper wired in follow-up server/CLI cleanup wave"
    )
)]
pub(crate) fn default_codeowners_path() -> Option<PathBuf> {
    default_codeowners_path_with(env_var)
}

/// [`default_codeowners_path`] with an injected environment lookup.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "env-backed path helper wired in follow-up server/CLI cleanup wave"
    )
)]
pub(crate) fn default_codeowners_path_with(
    lookup_env: impl Fn(&str) -> Option<String>,
) -> Option<PathBuf> {
    resolve_codeowners_path_with(lookup_env, || etcetera::home_dir().ok())
}

/// Resolve the worker-side mockup root directory from `COORD_MOCKUP_REMOTE_DIR` or [`DEFAULT_REMOTE_DIR`].
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "env-backed path helper wired in follow-up server/CLI cleanup wave"
    )
)]
pub(crate) fn default_mockup_remote_dir() -> String {
    default_mockup_remote_dir_with(env_var)
}

/// [`default_mockup_remote_dir`] with an injected environment lookup.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "env-backed path helper wired in follow-up server/CLI cleanup wave"
    )
)]
pub(crate) fn default_mockup_remote_dir_with(
    lookup_env: impl Fn(&str) -> Option<String>,
) -> String {
    non_empty(lookup_env(MOCKUP_REMOTE_DIR_ENV))
        .map(|raw| raw.trim_end_matches('/').to_owned())
        .filter(|dir| is_valid_remote_dir(dir))
        .unwrap_or_else(|| DEFAULT_REMOTE_DIR.to_owned())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::{
        app_strategy_db_path, default_codeowners_path, default_codeowners_path_with,
        default_mockup_remote_dir, default_mockup_remote_dir_with, platform_default_db_path,
        resolve_codeowners_path_with, resolve_db_path_with, resolve_existing_db_path,
    };

    fn env_from<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        let map: BTreeMap<&str, &str> = pairs.iter().copied().collect();
        move |key| map.get(key).map(|v| (*v).to_owned())
    }

    #[test]
    fn env_precedence_prefers_coord_db_then_data_dir_then_xdg() {
        let fallback = || Some(PathBuf::from("/fallback/coord.sqlite"));

        let explicit = resolve_db_path_with(
            env_from(&[
                ("COORD_DB", "/var/lib/coord/custom.sqlite"),
                ("COORD_DATA_DIR", "/var/lib/other"),
                ("XDG_DATA_HOME", "/srv/xdg"),
            ]),
            fallback,
        );
        assert_eq!(
            explicit,
            Some(PathBuf::from("/var/lib/coord/custom.sqlite"))
        );

        let from_data_dir = resolve_db_path_with(
            env_from(&[
                ("COORD_DB", "   "),
                ("COORD_DATA_DIR", "/var/lib/coord"),
                ("XDG_DATA_HOME", "/srv/xdg"),
            ]),
            fallback,
        );
        assert_eq!(
            from_data_dir,
            Some(PathBuf::from("/var/lib/coord/coord.sqlite"))
        );

        let from_xdg = resolve_db_path_with(env_from(&[("XDG_DATA_HOME", "/srv/xdg")]), fallback);
        assert_eq!(from_xdg, Some(PathBuf::from("/srv/xdg/coord/coord.sqlite")));

        let relative_xdg_ignored =
            resolve_db_path_with(env_from(&[("XDG_DATA_HOME", "relative/xdg")]), fallback);
        assert_eq!(
            relative_xdg_ignored,
            Some(PathBuf::from("/fallback/coord.sqlite"))
        );
    }

    #[test]
    fn platform_and_app_strategy_defaults_end_with_coord_sqlite() {
        let xdg = app_strategy_db_path().expect("app strategy db path");
        assert!(xdg.ends_with("coord/coord.sqlite"), "got {}", xdg.display());

        let platform = platform_default_db_path().expect("platform default db path");
        #[cfg(target_os = "macos")]
        assert!(
            platform.ends_with("Library/Application Support/Coord/coord.sqlite"),
            "got {}",
            platform.display()
        );
        #[cfg(not(target_os = "macos"))]
        assert!(
            platform.ends_with("coord/coord.sqlite"),
            "got {}",
            platform.display()
        );
    }

    #[test]
    fn resolve_existing_db_path_uses_explicit_existing_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join("explicit.sqlite");
        std::fs::write(&db, b"").expect("create placeholder file");
        let resolved = resolve_existing_db_path(db.to_str().expect("utf8 path"));
        assert_eq!(resolved, Some(db.to_string_lossy().into_owned()));
    }

    #[test]
    fn codeowners_and_mockup_remote_dir_respect_env_overrides_and_defaults() {
        let fallback_home = || Some(PathBuf::from("/home/tester"));
        assert_eq!(
            resolve_codeowners_path_with(
                env_from(&[("COORD_CODEOWNERS", "/etc/coord/CODEOWNERS")]),
                fallback_home,
            ),
            Some(PathBuf::from("/etc/coord/CODEOWNERS"))
        );
        assert_eq!(
            resolve_codeowners_path_with(env_from(&[("COORD_CODEOWNERS", "  ")]), fallback_home),
            Some(PathBuf::from("/home/tester/src/rsh-erp/.github/CODEOWNERS"))
        );
        assert!(default_codeowners_path_with(env_from(&[])).is_some());
        let _ = default_codeowners_path();

        assert_eq!(
            default_mockup_remote_dir_with(env_from(&[(
                "COORD_MOCKUP_REMOTE_DIR",
                "/srv/custom/mockups/"
            )])),
            "/srv/custom/mockups"
        );
        assert_eq!(
            default_mockup_remote_dir_with(env_from(&[(
                "COORD_MOCKUP_REMOTE_DIR",
                "relative/unsafe"
            )])),
            "/home/pat/mockups"
        );
        assert_eq!(
            default_mockup_remote_dir_with(env_from(&[])),
            "/home/pat/mockups"
        );
        assert!(default_mockup_remote_dir().starts_with('/'));
    }
}
