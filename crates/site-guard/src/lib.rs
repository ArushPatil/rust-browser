//! Which sites a tab may open.
//!
//! Pure Rust with no platform code, so every rule here is tested on any machine. The
//! browser asks [`SiteList::contains`] and friends from the engine's navigation check
//! before a tab goes to an address.

use url::Url;

mod lookalike;
pub use lookalike::{
    Imitation, Lookalike, PROTECTED_SITES, find_lookalike, is_protected, registrable_domain,
};

/// Banks and payment sites Bank mode opens unless a policy says otherwise. A line covers
/// its subdomains too. `bank.in` is the Reserve Bank of India's domain that only banks
/// can register, so every Indian bank's own `.bank.in` address is allowed.
pub const BANK_SITES: &[&str] = &[
    "bank.in",
    "sbi",
    "sbi.co.in",
    "onlinesbi.sbi",
    "hdfcbank.com",
    "icicibank.com",
    "axisbank.com",
    "kotak.com",
    "yesbank.in",
    "indusind.com",
    "idfcfirstbank.com",
    "pnbindia.in",
    "bankofbaroda.in",
    "canarabank.com",
    "unionbankofindia.co.in",
    "federalbank.co.in",
    "rblbank.com",
    "npci.org.in",
    "rupay.co.in",
    "razorpay.com",
    "paytm.com",
    "phonepe.com",
    "billdesk.com",
    "payu.in",
    "ccavenue.com",
    "cashfree.com",
    "paypal.com",
    "stripe.com",
    "visa.com",
    "mastercard.com",
    "incometax.gov.in",
];

/// Sites Focus mode blocks while a focus session runs.
pub const DISTRACTING_SITES: &[&str] = &[
    "youtube.com",
    "instagram.com",
    "facebook.com",
    "x.com",
    "twitter.com",
    "reddit.com",
    "netflix.com",
    "primevideo.com",
    "hotstar.com",
    "tiktok.com",
    "twitch.tv",
];

/// The host of a web address, lower case and without a trailing dot. `None` for an
/// address with no host (`about:blank`, `data:` and the like). A `blob:` address counts
/// as the site that made it.
pub fn host_of(url: &str) -> Option<String> {
    let url = url.strip_prefix("blob:").unwrap_or(url);
    let url = Url::parse(url).ok()?;
    let host = url.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// Whether `host` is `domain` or one of its subdomains.
pub fn host_matches(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|rest| rest.ends_with('.'))
}

/// A list of sites, each covering its subdomains.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SiteList {
    domains: Vec<String>,
}

impl SiteList {
    /// A list from domain names. Blank entries and `#` comments are skipped; a leading
    /// `*.`, a scheme or a path is dropped, so `https://*.example.com/x` means
    /// `example.com`.
    pub fn new<I, S>(entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let domains = entries
            .into_iter()
            .filter_map(|entry| normalize(entry.as_ref()))
            .collect();
        Self { domains }
    }

    /// The built-in list plus any extra domains in the environment variable `var`
    /// (separated by commas or spaces).
    pub fn with_env(defaults: &[&str], var: &str) -> Self {
        let extra = std::env::var(var).unwrap_or_default();
        let mut list = Self::new(defaults);
        list.extend(extra.split([',', ' ', ';']));
        list
    }

    /// Adds more domains.
    pub fn extend<I, S>(&mut self, entries: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for domain in entries.into_iter().filter_map(|e| normalize(e.as_ref())) {
            if !self.domains.contains(&domain) {
                self.domains.push(domain);
            }
        }
    }

    /// Whether `host` is on the list.
    pub fn contains(&self, host: &str) -> bool {
        self.domains.iter().any(|domain| host_matches(host, domain))
    }

    /// Whether the address's host is on the list.
    pub fn allows_url(&self, url: &str) -> bool {
        host_of(url).is_some_and(|host| self.contains(&host))
    }

    pub fn len(&self) -> usize {
        self.domains.len()
    }

    pub fn is_empty(&self) -> bool {
        self.domains.is_empty()
    }
}

fn normalize(entry: &str) -> Option<String> {
    let entry = entry.split('#').next()?.trim();
    if entry.is_empty() {
        return None;
    }
    let entry = entry.split_once("://").map_or(entry, |(_, rest)| rest);
    let entry = entry.split(['/', '?']).next()?;
    let entry = entry.trim_start_matches("*.").trim_end_matches('.');
    (!entry.is_empty()).then(|| entry.to_ascii_lowercase())
}

/// Whether an address goes to the machine itself or the local network (a router, an
/// intranet name with no dots), where plain http is normal.
pub fn is_local(host: &str) -> bool {
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
            std::net::IpAddr::V6(ip) => ip.is_loopback(),
        };
    }
    !host.contains('.') || host.ends_with(".local") || host.ends_with(".localhost")
}

/// The same address over https.
pub fn upgrade_to_https(url: &str) -> Option<String> {
    let mut url = Url::parse(url).ok()?;
    if url.scheme() != "http" {
        return None;
    }
    url.set_scheme("https").ok()?;
    if url.port() == Some(80) {
        url.set_port(None).ok()?;
    }
    Some(url.to_string())
}

/// Query parameters that only tell a site or an ad network where a click came from.
/// Firefox, Brave and Safari strip much the same list. Every `utm_` parameter counts too.
const TRACKING_PARAMETERS: &[&str] = &[
    "fbclid",
    "gclid",
    "gclsrc",
    "dclid",
    "gbraid",
    "wbraid",
    "msclkid",
    "yclid",
    "twclid",
    "ttclid",
    "igshid",
    "li_fat_id",
    "mc_cid",
    "mc_eid",
    "mkt_tok",
    "_hsenc",
    "_hsmi",
    "__hssc",
    "__hstc",
    "__hsfp",
    "hsctatracking",
    "oly_anon_id",
    "oly_enc_id",
    "vero_id",
    "vero_conv",
    "wickedid",
    "_openstat",
    "rb_clickid",
    "s_cid",
    "ef_id",
    "epik",
    "irclickid",
];

/// The address without its click-tracking parameters, or `None` when it has none (or
/// isn't a web address). Every other parameter is kept exactly as written.
pub fn strip_trackers(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let query = parsed.query()?;
    let tracking = |part: &&str| {
        let name = part.split('=').next().unwrap_or_default();
        let name = percent_decode(name).to_ascii_lowercase();
        name.starts_with("utm_") || TRACKING_PARAMETERS.contains(&name.as_str())
    };
    let parts: Vec<&str> = query.split('&').collect();
    let kept: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|part| !tracking(part))
        .collect();
    if kept.len() == parts.len() {
        return None;
    }
    let query = kept.join("&");
    let mut cleaned = parsed.clone();
    cleaned.set_query((!query.is_empty()).then_some(query.as_str()));
    Some(cleaned.to_string())
}

/// `%XX` escapes decoded, for comparing a parameter's name.
fn percent_decode(text: &str) -> String {
    url::form_urlencoded::parse(format!("{text}=").as_bytes())
        .next()
        .map(|(name, _)| name.into_owned())
        .unwrap_or_default()
}

/// Addresses with no web host that any mode may open: the blank page a new tab starts on.
pub fn is_blank(url: &str) -> bool {
    url == "about:blank" || url.starts_with("about:blank#")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_trackers_are_stripped_and_nothing_else() {
        assert_eq!(
            strip_trackers("https://shop.example/item?id=7&utm_source=x&fbclid=abc").as_deref(),
            Some("https://shop.example/item?id=7")
        );
        assert_eq!(
            strip_trackers("https://a.example/?UTM_Medium=mail#top").as_deref(),
            Some("https://a.example/#top")
        );
        assert_eq!(
            strip_trackers("https://a.example/s?q=a+b%20c&gclid=1&page=2").as_deref(),
            Some("https://a.example/s?q=a+b%20c&page=2")
        );
        assert_eq!(strip_trackers("https://a.example/?q=utm_source"), None);
        assert_eq!(strip_trackers("https://a.example/"), None);
        assert_eq!(strip_trackers("about:blank"), None);
    }

    #[test]
    fn subdomains_match_but_lookalike_suffixes_do_not() {
        assert!(host_matches("netbanking.hdfcbank.com", "hdfcbank.com"));
        assert!(host_matches("hdfcbank.com", "hdfcbank.com"));
        assert!(!host_matches("evilhdfcbank.com", "hdfcbank.com"));
        assert!(!host_matches("hdfcbank.com.evil.in", "hdfcbank.com"));
    }

    #[test]
    fn bank_list_allows_bank_in_and_named_banks_only() {
        let list = SiteList::new(BANK_SITES);
        assert!(list.allows_url("https://www.kotak.bank.in/login"));
        assert!(list.allows_url("https://netbanking.kotak.com/"));
        assert!(list.allows_url("https://retail.onlinesbi.sbi/"));
        assert!(!list.allows_url("https://kotak.bank.in.example.com/"));
        assert!(!list.allows_url("https://news.ycombinator.com/"));
        assert!(!list.allows_url("about:blank"));
    }

    #[test]
    fn entries_are_normalized() {
        let list = SiteList::new(["https://*.Example.COM/path", "  # comment", "", "foo.in."]);
        assert_eq!(list.len(), 2);
        assert!(list.contains("a.example.com"));
        assert!(list.contains("foo.in"));
    }

    #[test]
    fn local_addresses_and_upgrades() {
        assert!(is_local("localhost"));
        assert!(is_local("192.168.1.1"));
        assert!(is_local("router"));
        assert!(!is_local("example.com"));
        assert!(!is_local("8.8.8.8"));
        assert_eq!(
            upgrade_to_https("http://www.kotak.com:80/x?y=1").as_deref(),
            Some("https://www.kotak.com/x?y=1")
        );
        assert_eq!(upgrade_to_https("https://a.com/"), None);
    }

    #[test]
    fn hosts_are_lower_case_without_trailing_dot() {
        assert_eq!(
            host_of("https://WWW.Kotak.COM./x").as_deref(),
            Some("www.kotak.com")
        );
        assert_eq!(host_of("about:blank"), None);
        assert_eq!(
            host_of("blob:https://netbanking.kotak.com/1234-abcd").as_deref(),
            Some("netbanking.kotak.com")
        );
    }
}
