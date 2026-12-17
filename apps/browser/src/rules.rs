//! Which engine a site opens in.

use engine_api::{EngineKind, Url};

/// Hosts that open in the system webview. Each also covers its subdomains.
#[derive(Debug, Clone, Default)]
pub struct EngineRules {
    system_hosts: Vec<String>,
}

/// The list shipped with the browser: `sites/webview2-sites.txt`.
const DEFAULT_LIST: &str = include_str!("../../../sites/webview2-sites.txt");

impl EngineRules {
    /// The rules from the list shipped with the browser.
    pub fn shipped() -> Self {
        Self::parse(DEFAULT_LIST)
    }

    /// Reads a list: one host per line, `#` starts a comment.
    pub fn parse(list: &str) -> Self {
        let system_hosts = list
            .lines()
            .map(|line| line.split('#').next().unwrap_or_default().trim())
            .filter(|line| !line.is_empty())
            .map(|line| line.trim_start_matches('.').to_ascii_lowercase())
            .collect();
        Self { system_hosts }
    }

    /// The engine `url` should open in.
    pub fn engine_for(&self, url: &Url) -> EngineKind {
        if self.wants_system(url) {
            EngineKind::System
        } else {
            EngineKind::Servo
        }
    }

    /// True when `url` is on a site listed for the system webview.
    pub fn wants_system(&self, url: &Url) -> bool {
        let Some(host) = url.host_str() else {
            return false;
        };
        let host = host.to_ascii_lowercase();
        self.system_hosts.iter().any(|listed| {
            host == *listed
                || host
                    .strip_suffix(listed.as_str())
                    .is_some_and(|rest| rest.ends_with('.'))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn listed_hosts_and_their_subdomains_use_the_system_webview() {
        let rules = EngineRules::parse("# comment\nyoutube.com\n\nfigma.com # design\n");
        assert_eq!(
            rules.engine_for(&url("https://www.youtube.com/watch?v=1")),
            EngineKind::System
        );
        assert_eq!(
            rules.engine_for(&url("https://youtube.com/")),
            EngineKind::System
        );
        assert_eq!(
            rules.engine_for(&url("https://www.figma.com/")),
            EngineKind::System
        );
    }

    #[test]
    fn lookalike_hosts_stay_in_servo() {
        let rules = EngineRules::parse("youtube.com");
        assert_eq!(
            rules.engine_for(&url("https://notyoutube.com/")),
            EngineKind::Servo
        );
        assert_eq!(
            rules.engine_for(&url("https://youtube.com.example.org/")),
            EngineKind::Servo
        );
        assert_eq!(rules.engine_for(&url("about:blank")), EngineKind::Servo);
    }

    #[test]
    fn the_shipped_list_reads() {
        let rules = EngineRules::shipped();
        assert!(rules.wants_system(&url("https://open.spotify.com/")));
        assert!(!rules.wants_system(&url("https://en.wikipedia.org/")));
    }
}
