//! Turning what someone types in the address bar into a URL.

use url::Url;

/// The search used when the address bar text isn't an address. DuckDuckGo's HTML version
/// needs no JavaScript, so it works in Servo; servoshell uses it for the same reason.
pub const SEARCH_URL: &str = "https://duckduckgo.com/html/?q=";

/// The URL for `text`: an address if it looks like one, otherwise a search.
pub fn parse(text: &str) -> Url {
    let text = text.trim();
    if let Some(url) = as_address(text) {
        return url;
    }
    let mut url = Url::parse(SEARCH_URL).expect("SEARCH_URL is a valid URL");
    url.query_pairs_mut().clear().append_pair("q", text);
    url
}

fn as_address(text: &str) -> Option<Url> {
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    // Already a full URL with a scheme we can load.
    if let Ok(url) = Url::parse(text)
        && matches!(url.scheme(), "http" | "https" | "file" | "data" | "about")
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
        assert!(url.as_str().starts_with("https://duckduckgo.com/html/?q="));
        assert_eq!(url.query_pairs().next().unwrap().1, "rust borrow checker");
        assert!(parse("rust").as_str().contains("q=rust"));
        assert!(parse("what is 1.5").as_str().contains("q="));
    }

    #[test]
    fn odd_schemes_are_searched_not_loaded() {
        assert!(parse("javascript:alert(1)").as_str().contains("q="));
    }
}
