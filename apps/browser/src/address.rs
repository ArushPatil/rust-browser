//! Turning what someone types in the address bar into a URL.

use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};
use url::Url;

/// The search engine the address bar and new tab page use. A policy file can pick one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchEngine {
    #[default]
    Google,
    Bing,
    DuckDuckGo,
}

impl SearchEngine {
    /// The search page; the query goes in its `q` parameter.
    pub fn search_url(self) -> &'static str {
        match self {
            Self::Google => "https://www.google.com/search",
            Self::Bing => "https://www.bing.com/search",
            Self::DuckDuckGo => "https://duckduckgo.com/",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::Bing => "Bing",
            Self::DuckDuckGo => "DuckDuckGo",
        }
    }
}

static ENGINE: AtomicU8 = AtomicU8::new(0);

/// Use `engine` for searches from now on.
pub fn set_search_engine(engine: SearchEngine) {
    ENGINE.store(engine as u8, Ordering::Relaxed);
}

/// The search engine in use.
pub fn search_engine() -> SearchEngine {
    match ENGINE.load(Ordering::Relaxed) {
        1 => SearchEngine::Bing,
        2 => SearchEngine::DuckDuckGo,
        _ => SearchEngine::Google,
    }
}

/// The URL for `text`: an address if it looks like one, otherwise a search.
pub fn parse(text: &str) -> Url {
    let text = text.trim();
    if let Some(url) = as_address(text) {
        return url;
    }
    let mut url = Url::parse(search_engine().search_url()).expect("search URL is valid");
    url.query_pairs_mut().clear().append_pair("q", text);
    url
}

fn as_address(text: &str) -> Option<Url> {
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    // Already a full URL with a scheme we can load. Not `file:`: files on this computer
    // aren't opened from the address bar (a bank's browser shouldn't show them to pages).
    if let Ok(url) = Url::parse(text)
        && matches!(url.scheme(), "http" | "https" | "data" | "about")
    {
        return Some(url);
    }
    // "example.com", "localhost:8080/x", "192.168.1.1": add a scheme.
    let host_part = text.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host_part
        .rsplit_once(':')
        .map_or(host_part, |(host, port)| {
            if port.chars().all(|c| c.is_ascii_digit()) {
                host
            } else {
                host_part
            }
        });
    let looks_like_host = host == "localhost"
        || (host.contains('.')
            && !host.starts_with('.')
            && !host.ends_with('.')
            && host
                .chars()
                .all(|c| c.is_alphanumeric() || c == '.' || c == '-'));
    if !looks_like_host {
        return None;
    }
    let scheme = if host == "localhost" || host.starts_with("127.") {
        "http"
    } else {
        "https"
    };
    Url::parse(&format!("{scheme}://{text}")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_urls_are_kept() {
        assert_eq!(
            parse("http://example.com/a?b=1").as_str(),
            "http://example.com/a?b=1"
        );
        assert_eq!(parse("about:blank").as_str(), "about:blank");
    }

    #[test]
    fn bare_hosts_get_https() {
        assert_eq!(parse("example.com").as_str(), "https://example.com/");
        assert_eq!(
            parse(" en.wikipedia.org/wiki/Rust ").as_str(),
            "https://en.wikipedia.org/wiki/Rust"
        );
        assert_eq!(parse("localhost:8080").as_str(), "http://localhost:8080/");
    }

    #[test]
    fn everything_else_is_a_search() {
        let url = parse("rust borrow checker");
        assert!(url.as_str().starts_with("https://www.google.com/search?q="));
        assert_eq!(url.query_pairs().next().unwrap().1, "rust borrow checker");
        assert!(parse("rust").as_str().contains("q=rust"));
        assert!(parse("what is 1.5").as_str().contains("q="));
    }

    #[test]
    fn search_engines_parse_from_the_policy() {
        let engine: SearchEngine = serde_json::from_str(r#""bing""#).unwrap();
        assert_eq!(engine, SearchEngine::Bing);
        let engine: SearchEngine = serde_json::from_str(r#""duckduckgo""#).unwrap();
        assert_eq!(engine.search_url(), "https://duckduckgo.com/");
        assert!(serde_json::from_str::<SearchEngine>(r#""yahoo""#).is_err());
    }

    #[test]
    fn odd_schemes_are_searched_not_loaded() {
        assert!(parse("javascript:alert(1)").as_str().contains("q="));
    }
}
