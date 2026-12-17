//! Which engine a site opens in.

#[cfg(test)]
use engine_api::EngineKind;
use engine_api::Url;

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

    /// The engine `url` should open in, by this list alone. The browser also weighs bot
    /// checks it saw (see `app.rs`), so only the tests ask this directly.
    #[cfg(test)]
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

/// True when a tab shows a bot check that Servo can't get past: Cloudflare's adds
/// `__cf_chl_` parameters to the address while it runs and titles its page "Just a moment...".
pub fn is_challenge(url: &Url, title: Option<&str>) -> bool {
    let in_address = url
        .query_pairs()
        .any(|(key, _)| key.starts_with("__cf_chl"));
    let in_title = title.is_some_and(|title| {
        let title = title.trim().to_ascii_lowercase();
        title == "just a moment..."
            || title == "just a moment…"
            || title == "attention required! | cloudflare"
    });
    in_address || in_title
}

/// `url` without the bot check's own parameters, so the other engine starts from the page
/// that was asked for and gets a fresh check it can pass.
pub fn without_challenge_params(url: &Url) -> Url {
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| !key.starts_with("__cf_chl"))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let mut clean = url.clone();
    if kept.is_empty() {
        clean.set_query(None);
    } else {
        clean.query_pairs_mut().clear().extend_pairs(kept);
    }
    clean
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

    #[test]
    fn cloudflare_checks_are_spotted_and_cleaned() {
        let url = Url::parse("https://www.amayama.com/en/part?q=1&__cf_chl_rt_tk=abc").unwrap();
        assert!(is_challenge(&url, None));
        assert_eq!(
            without_challenge_params(&url).as_str(),
            "https://www.amayama.com/en/part?q=1"
        );
        let only = Url::parse("https://example.com/?__cf_chl_tk=x").unwrap();
        assert_eq!(
            without_challenge_params(&only).as_str(),
            "https://example.com/"
        );
        let plain = Url::parse("https://example.com/").unwrap();
        assert!(is_challenge(&plain, Some("Just a moment...")));
        assert!(!is_challenge(&plain, Some("Example Domain")));
    }
}
