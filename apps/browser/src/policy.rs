//! One policy file sets each mode's rules, so a bank or a company can fix them for every
//! PC. The browser reads the first of these that exists:
//!
//! 1. the file named by `RUST_BROWSER_POLICY`;
//! 2. `%ProgramData%\Oxide\policy.json` on Windows or
//!    `/Library/Application Support/Oxide/policy.json` on a Mac, for the whole machine
//!    (only an administrator can change it);
//! 3. `policy.json` in the browser's data folder, for one user.
//!
//! Anything the file leaves out falls back to the `RUST_BROWSER_*` settings, then to the
//! defaults. A file that can't be read is reported and ignored. See `policy.example.json`.

use std::path::PathBuf;

use serde::Deserialize;

use crate::modes::BankLock;

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub everyday: EverydayPolicy,
    pub focus: FocusPolicy,
    pub bank: BankPolicy,
    pub private: PrivatePolicy,
    pub warnings: WarningPolicy,
    /// `google` (the default), `bing` or `duckduckgo`.
    pub search_engine: Option<crate::address::SearchEngine>,
    pub privacy: PrivacyPolicy,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrivacyPolicy {
    /// Edge's tracker blocking outside Bank mode: `basic`, `balanced` or `strict` (the
    /// default). Bank mode uses `balanced` unless this is set.
    pub tracking_prevention: Option<engine_system::Tracking>,
    /// Try every plain http address over https first (on by default).
    pub https_first: Option<bool>,
    /// Remove click-tracking parameters (utm_, fbclid, gclid...) from addresses (on by
    /// default).
    pub strip_link_trackers: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EverydayPolicy {
    /// Unused background tabs close their page after this long; 0 never.
    pub sleep_minutes: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FocusPolicy {
    pub enabled: Option<bool>,
    /// More sites a Focus session blocks.
    pub block_sites: Vec<String>,
    pub minutes: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BankPolicy {
    pub enabled: Option<bool>,
    /// `ask`, `require` or `off`.
    pub windows_hello: Option<BankLock>,
    /// How long Bank stays unlocked while another mode shows.
    pub unlock_minutes: Option<f64>,
    /// More sites Bank mode opens (each covers its subdomains).
    pub sites: Vec<String>,
    /// Bank mode opens only `sites`, not the built-in list of Indian banks.
    pub only_these_sites: bool,
    pub hide_from_screen_capture: Option<bool>,
    /// How long something copied in Bank mode stays on the clipboard.
    pub clipboard_seconds: Option<f64>,
    /// Keep the signed activity log.
    pub activity_log: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrivatePolicy {
    pub enabled: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WarningPolicy {
    /// Whether a lookalike or downgrade warning offers "Open anyway" (never in Bank mode).
    pub allow_open_anyway: Option<bool>,
}

/// The policy in use and where it came from.
#[derive(Debug, Default)]
pub struct Loaded {
    pub policy: Policy,
    pub path: Option<PathBuf>,
    /// The file's SHA-256, recorded in the activity log.
    pub digest: Option<String>,
    /// Why the file was ignored, to tell the user.
    pub error: Option<String>,
}

pub fn parse(text: &str) -> Result<Policy, String> {
    serde_json::from_str(text).map_err(|error| error.to_string())
}

fn candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(path) = std::env::var_os("RUST_BROWSER_POLICY").filter(|p| !p.is_empty()) {
        paths.push(PathBuf::from(path));
    }
    if cfg!(windows)
        && let Some(dir) = std::env::var_os("ProgramData").filter(|p| !p.is_empty())
    {
        paths.push(PathBuf::from(dir).join("Oxide").join("policy.json"));
    }
    if cfg!(target_os = "macos") {
        paths.push(PathBuf::from(
            "/Library/Application Support/Oxide/policy.json",
        ));
    }
    if let Some(dir) = platform::data_dir() {
        paths.push(dir.join("policy.json"));
    }
    paths
}

pub fn load() -> Loaded {
    for path in candidates() {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let digest = sha256_hex(&bytes);
        let text = String::from_utf8_lossy(&bytes);
        return match parse(text.trim_start_matches('\u{feff}')) {
            Ok(policy) => {
                log::info!("policy from {}", path.display());
                Loaded {
                    policy,
                    path: Some(path),
                    digest: Some(digest),
                    error: None,
                }
            }
            Err(error) => {
                log::error!("ignoring the policy in {}: {error}", path.display());
                Loaded {
                    error: Some(format!(
                        "The policy file {} couldn't be read, so the usual rules apply: {error}",
                        path.display()
                    )),
                    path: Some(path),
                    digest: Some(digest),
                    policy: Policy::default(),
                }
            }
        };
    }
    Loaded::default()
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_policy_reads() {
        let policy = parse(include_str!("../../../policy.example.json")).unwrap();
        assert_eq!(policy.bank.windows_hello, Some(BankLock::Require));
        assert!(policy.bank.only_these_sites);
        assert_eq!(policy.private.enabled, Some(false));
    }

    #[test]
    fn unknown_or_misspelt_settings_are_refused() {
        assert!(parse(r#"{"bank": {"windows_helo": "off"}}"#).is_err());
        assert!(parse(r#"{"bank": {"windows_hello": "sometimes"}}"#).is_err());
        assert!(parse("{}").is_ok());
    }
}
