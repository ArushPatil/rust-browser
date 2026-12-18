//! Ad and tracker blocking, using Brave's adblock-rust engine and the EasyList and
//! EasyPrivacy filter lists.
//!
//! Two kinds of blocking:
//! - Network: [`Filter::should_block`] says whether a request (an ad script, a tracking
//!   pixel, an ad frame) should be stopped before it is fetched.
//! - Cosmetic: ads that slip through, and the empty boxes blocked ads leave behind, are
//!   hidden with `display: none`, so the page closes up around them. A page gets this in
//!   two steps: [`Filter::page_css`] when it starts loading, then [`Filter::class_id_css`]
//!   with the classes and ids [`COLLECT_SCRIPT`] finds on the page.
//!
//! The lists are downloaded in the background and kept in the cache folder as a ready-built
//! engine, so startup only reads one file. Until the first download finishes nothing is
//! blocked. Set `RUST_BROWSER_ADBLOCK=0` to turn blocking off, or `RUST_BROWSER_FILTER_LISTS`
//! to a comma-separated list of filter files to use those instead of downloading.

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, SystemTime};

use adblock::Engine;
use adblock::lists::{FilterSet, ParseOptions, RuleTypes};
use adblock::request::Request;

/// The lists to download: EasyList (ads) and EasyPrivacy (trackers), from their publisher.
const LISTS: [&str; 2] = [
    "https://easylist.to/easylist/easylist.txt",
    "https://easylist.to/easylist/easyprivacy.txt",
];

/// How old the saved engine can get before the lists are downloaded again.
const REFRESH_AFTER: Duration = Duration::from_secs(4 * 24 * 60 * 60);

/// Script that returns the page's class names, ids and embedded things as JSON:
/// `{"c":[classes],"i":[ids],"s":[[tag, attribute value, full URL], ...]}`. The embedded
/// things (images, frames) let blocked ones be hidden too, so they don't leave empty
/// boxes behind.
pub const COLLECT_SCRIPT: &str = r#"(() => {
  const c = new Set(), i = new Set(), s = [];
  for (const el of document.querySelectorAll("[class],[id]")) {
    if (el.id) i.add(el.id);
    for (const name of el.classList) c.add(name);
  }
  for (const el of document.querySelectorAll("img[src],iframe[src],embed[src],object[data]")) {
    if (s.length >= 300) break;
    const attr = el.tagName === "OBJECT" ? "data" : "src";
    const value = el.getAttribute(attr);
    const full = el.tagName === "OBJECT" ? el.data : el.src;
    if (value && full && full.startsWith("http")) s.push([el.tagName.toLowerCase(), value, full]);
  }
  return JSON.stringify({ c: [...c], i: [...i], s });
})()"#;

/// Wraps CSS selectors in a script that adds them to the page as one hiding stylesheet.
/// Returns `None` when there is nothing to hide.
pub fn style_script(selectors: &[String]) -> Option<String> {
    if selectors.is_empty() {
        return None;
    }
    // Chunk the rules: one bad selector only drops its own rule, not the whole sheet.
    let mut css = String::new();
    for chunk in selectors.chunks(50) {
        css.push_str(&chunk.join(",\n"));
        css.push_str(" { display: none !important; }\n");
    }
    let css = serde_json::to_string(&css).ok()?;
    Some(format!(
        r#"(() => {{
  const style = document.createElement("style");
  style.setAttribute("data-rust-browser", "adblock");
  style.textContent = {css};
  (document.head || document.documentElement).appendChild(style);
}})()"#
    ))
}

/// The page-side results of one cosmetic pass, ready to inject.
#[derive(Default)]
pub struct PageResources {
    /// Selectors this site's rules hide.
    pub hide: Vec<String>,
    /// Class and id selectors the generic rules may hide, to check against the page.
    pub exceptions: HashSet<String>,
    /// True when the lists turn off generic hiding for this site.
    pub generic_hide_off: bool,
}

/// The most rules one WebKit content rule list takes.
const WEBKIT_RULE_LIMIT: usize = 150_000;

/// The lists' network rules as a WebKit content rule list (JSON), for macOS, where WebKit
/// can't ask the browser about each request and blocks from a compiled list instead.
/// Element hiding stays with the page scripts, as on Windows. `None` when nothing converts.
pub fn webkit_rules(lists: &[String]) -> Option<String> {
    let mut set = FilterSet::new(true);
    for text in lists {
        set.add_filter_list(
            text.clone(),
            ParseOptions {
                rule_types: RuleTypes::NetworkOnly,
                ..ParseOptions::default()
            },
        );
    }
    let (mut rules, _) = set.into_content_blocking().ok()?;
    if rules.is_empty() {
        return None;
    }
    if rules.len() > WEBKIT_RULE_LIMIT {
        log::warn!(
            "{} WebKit rules; keeping the first {WEBKIT_RULE_LIMIT}",
            rules.len()
        );
        // Exceptions come last; keep them, dropping blocking rules from the middle.
        let extra = rules.len() - WEBKIT_RULE_LIMIT;
        let start = rules.len().saturating_sub(WEBKIT_RULE_LIMIT) / 2;
        rules.drain(start..start + extra);
    }
    serde_json::to_string(&rules).ok()
}

/// A WebKit rule list and a stable number for its content, so it is compiled once.
#[derive(Clone)]
pub struct WebkitRules {
    pub id: u64,
    pub json: Rc<str>,
}

impl WebkitRules {
    fn new(json: String) -> Self {
        // FNV-1a: stable across runs, unlike the standard hasher.
        let id = json.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        Self {
            id,
            json: json.into(),
        }
    }
}

/// Whether this build makes WebKit rule lists (macOS only).
const MAKE_WEBKIT_RULES: bool = cfg!(target_os = "macos");

/// The blocking engine, or nothing until the lists are ready.
/// Settings turned ad blocking off: every filter blocks and hides nothing until it's on.
static PAUSED: AtomicBool = AtomicBool::new(false);

/// Turns ad blocking off (`true`) or on again, for every page from the next request on.
pub fn set_paused(paused: bool) {
    PAUSED.store(paused, Ordering::Relaxed);
}

/// Whether Settings turned ad blocking off.
pub fn is_paused() -> bool {
    PAUSED.load(Ordering::Relaxed)
}

pub struct Filter {
    engine: Option<Engine>,
    fresh: Option<Receiver<(Vec<u8>, Option<String>)>>,
    webkit: Option<WebkitRules>,
}

impl Filter {
    /// Loads the saved engine and starts a background download if the lists are missing or
    /// old. Returns a filter that blocks nothing when blocking is turned off.
    pub fn load() -> Self {
        if std::env::var("RUST_BROWSER_ADBLOCK").is_ok_and(|value| value == "0") {
            log::info!("Ad blocking is off (RUST_BROWSER_ADBLOCK=0)");
            return Self {
                engine: None,
                fresh: None,
                webkit: None,
            };
        }
        if let Ok(paths) = std::env::var("RUST_BROWSER_FILTER_LISTS") {
            let mut lists = Vec::new();
            for path in paths.split(',').filter(|path| !path.is_empty()) {
                match std::fs::read_to_string(path) {
                    Ok(text) => lists.push(text),
                    Err(error) => log::warn!("Can't read filter list {path}: {error}"),
                }
            }
            log::info!("Ad blocking with the lists in RUST_BROWSER_FILTER_LISTS");
            return Self::from_lists(&lists, MAKE_WEBKIT_RULES);
        }

        let saved = saved_path();
        let mut engine = None;
        let mut age = None;
        let webkit = saved
            .as_ref()
            .filter(|_| MAKE_WEBKIT_RULES)
            .and_then(|path| std::fs::read_to_string(webkit_path(path)).ok())
            .map(WebkitRules::new);
        if let Some(path) = &saved
            && let Ok(bytes) = std::fs::read(path)
        {
            let mut loaded = Engine::default();
            match loaded.deserialize(&bytes) {
                Ok(()) => {
                    engine = Some(loaded);
                    age = std::fs::metadata(path)
                        .and_then(|meta| meta.modified())
                        .ok()
                        .and_then(|time| SystemTime::now().duration_since(time).ok());
                }
                Err(error) => log::warn!("Saved ad block lists are unreadable: {error:?}"),
            }
        }
        let fresh = match (saved, age) {
            // A missing WebKit list on macOS (a build from before it had one) fetches too.
            (Some(path), age)
                if age.is_none_or(|age| age > REFRESH_AFTER)
                    || (MAKE_WEBKIT_RULES && webkit.is_none()) =>
            {
                let (send, receive) = channel();
                std::thread::Builder::new()
                    .name("adblock-lists".into())
                    .spawn(move || {
                        if let Some(fresh) = download(&path) {
                            let _ = send.send(fresh);
                        }
                    })
                    .ok()
                    .map(|_| receive)
            }
            _ => None,
        };
        if engine.is_some() {
            log::info!("Ad blocking ready");
        } else {
            log::info!("Ad blocking starts once the filter lists have downloaded");
        }
        Self {
            engine,
            fresh,
            webkit,
        }
    }

    /// A filter with these rules, for tests. Makes the WebKit list too, on every system.
    pub fn from_rules(rules: &str) -> Self {
        Self::from_lists(&[rules.to_owned()], true)
    }

    fn from_lists(lists: &[String], webkit: bool) -> Self {
        let mut set = FilterSet::new(false);
        for text in lists {
            set.add_filter_list(text.clone(), ParseOptions::default());
        }
        Self {
            engine: Some(Engine::new_with_filter_set(set)),
            fresh: None,
            webkit: webkit
                .then(|| webkit_rules(lists))
                .flatten()
                .map(WebkitRules::new),
        }
    }

    /// The lists as a WebKit content rule list, on macOS once they're ready.
    pub fn webkit_rules(&self) -> Option<WebkitRules> {
        if is_paused() {
            return None;
        }
        self.webkit.clone()
    }

    /// Takes in freshly downloaded lists, if a download has finished. Call it now and then.
    pub fn update(&mut self) {
        let Some(receive) = &self.fresh else {
            return;
        };
        let Ok((bytes, webkit)) = receive.try_recv() else {
            return;
        };
        self.fresh = None;
        let mut engine = Engine::default();
        if engine.deserialize(&bytes).is_ok() {
            log::info!("Ad block lists updated");
            self.engine = Some(engine);
        }
        if let Some(json) = webkit {
            self.webkit = Some(WebkitRules::new(json));
        }
    }

    /// Whether blocking is working yet.
    pub fn is_ready(&self) -> bool {
        self.engine.is_some()
    }

    /// Whether to stop a request. `kind` is the request's type in the lists' terms:
    /// "script", "image", "stylesheet", "subdocument", "xmlhttprequest", "media", "font",
    /// "websocket", "ping" or "other". Pages themselves are never blocked.
    pub fn should_block(&self, url: &str, page_url: &str, kind: &str) -> bool {
        let Some(engine) = self.engine.as_ref().filter(|_| !is_paused()) else {
            return false;
        };
        if kind == "document" {
            return false;
        }
        let Ok(request) = Request::new(url, page_url, kind, "get") else {
            return false;
        };
        let result = engine.check_network_request(&request);
        result.should_block()
    }

    /// The site's own hiding rules for a page, to inject as soon as it starts loading.
    pub fn page_resources(&self, url: &str) -> PageResources {
        let Some(engine) = self.engine.as_ref().filter(|_| !is_paused()) else {
            return PageResources::default();
        };
        let found = engine.url_cosmetic_resources(url);
        let mut hide: Vec<String> = found.hide_selectors.into_iter().collect();
        hide.sort();
        PageResources {
            hide,
            exceptions: found.exceptions,
            generic_hide_off: found.generichide,
        }
    }

    /// Selectors the generic rules hide among a page's classes and ids, from the JSON that
    /// [`COLLECT_SCRIPT`] returned.
    pub fn class_id_selectors(&self, url: &str, collected: &str) -> Vec<String> {
        let Some(engine) = self.engine.as_ref().filter(|_| !is_paused()) else {
            return Vec::new();
        };
        let page = self.page_resources(url);
        if page.generic_hide_off {
            return Vec::new();
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(collected) else {
            return Vec::new();
        };
        let names = |key: &str| -> Vec<String> {
            value[key]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut selectors =
            engine.hidden_class_id_selectors(names("c"), names("i"), &page.exceptions);
        // Images and frames whose source is blocked would show as empty boxes.
        for item in value["s"].as_array().into_iter().flatten() {
            let (Some(tag), Some(attr_value), Some(full)) =
                (item[0].as_str(), item[1].as_str(), item[2].as_str())
            else {
                continue;
            };
            let (kind, attr) = match tag {
                "img" => ("image", "src"),
                "iframe" => ("subdocument", "src"),
                "embed" => ("object", "src"),
                "object" => ("object", "data"),
                _ => continue,
            };
            if self.should_block(full, url, kind) {
                selectors.push(format!("{tag}[{attr}=\"{}\"]", css_string(attr_value)));
            }
        }
        selectors
    }
}

/// Escapes text for use inside a double-quoted CSS string.
fn css_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' | '\r' | '\u{c}' => out.push_str(&format!("\\{:x} ", ch as u32)),
            _ => out.push(ch),
        }
    }
    out
}

/// Where the ready-built engine is kept between runs.
fn saved_path() -> Option<PathBuf> {
    platform::cache_dir().map(|dir| dir.join("adblock-engine.dat"))
}

/// Downloads the lists, builds an engine, saves it to `path` and returns it serialized.
/// Where the WebKit rule list is kept, beside the saved engine.
fn webkit_path(saved: &std::path::Path) -> PathBuf {
    saved.with_extension("webkit.json")
}

fn download(path: &PathBuf) -> Option<(Vec<u8>, Option<String>)> {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    let agent = ureq::Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_global(Some(std::time::Duration::from_secs(60)))
        .build()
        .new_agent();
    let mut set = FilterSet::new(false);
    let mut texts = Vec::new();
    for url in LISTS {
        let text = agent.get(url).call().and_then(|mut response| {
            response
                .body_mut()
                .with_config()
                .limit(20 << 20)
                .read_to_string()
        });
        match text {
            Ok(text) => {
                if MAKE_WEBKIT_RULES {
                    texts.push(text.clone());
                }
                set.add_filter_list(text, ParseOptions::default());
            }
            Err(error) => {
                log::warn!("Couldn't download {url}: {error}");
                return None;
            }
        }
    }
    let bytes = Engine::new_with_filter_set(set).serialize();
    let temp = path.with_extension("tmp");
    if std::fs::write(&temp, &bytes)
        .and_then(|()| std::fs::rename(&temp, path))
        .is_err()
    {
        log::warn!("Couldn't save the ad block lists to {}", path.display());
    }
    let webkit = MAKE_WEBKIT_RULES.then(|| webkit_rules(&texts)).flatten();
    if let Some(json) = &webkit {
        let target = webkit_path(path);
        let temp = target.with_extension("tmp");
        if std::fs::write(&temp, json)
            .and_then(|()| std::fs::rename(&temp, &target))
            .is_err()
        {
            log::warn!("Couldn't save the WebKit rule list to {}", target.display());
        }
    }
    Some((bytes, webkit))
}

/// The lists' name for a request type, from WebView2's (or WebKit's) own name for it.
pub fn request_kind(name: &str) -> &'static str {
    match name.to_ascii_lowercase().as_str() {
        "document" => "document",
        "script" | "worker" | "sharedworker" | "serviceworker" => "script",
        "image" | "imageset" | "favicon" => "image",
        "style" | "stylesheet" => "stylesheet",
        "iframe" | "frame" | "subdocument" => "subdocument",
        "none" | "fetch" | "xmlhttprequest" | "json" | "eventsource" => "xmlhttprequest",
        "audio" | "video" | "track" | "media" => "media",
        "font" => "font",
        "websocket" => "websocket",
        "ping" | "beacon" | "report" | "cspviolationreport" => "ping",
        "object" | "embed" => "object",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: &str = "||ads.example.com^\n\
                         ||tracker.example.net^$third-party\n\
                         @@||ads.example.com/allowed.js\n\
                         news.example.org##.sponsored-box\n\
                         ##.ad-banner\n\
                         ###top-ad\n";

    #[test]
    fn blocks_listed_requests_only() {
        let filter = Filter::from_rules(RULES);
        let page = "https://news.example.org/story";
        assert!(filter.should_block("https://ads.example.com/ad.js", page, "script"));
        assert!(!filter.should_block("https://ads.example.com/allowed.js", page, "script"));
        assert!(filter.should_block("https://tracker.example.net/p.gif", page, "image"));
        assert!(!filter.should_block("https://news.example.org/app.js", page, "script"));
        // A page the user opens is never blocked, even on a listed host.
        assert!(!filter.should_block("https://ads.example.com/", page, "document"));
    }

    #[test]
    fn makes_a_webkit_rule_list() {
        let rules = Filter::from_rules(RULES).webkit_rules().expect("rules");
        let list: Vec<serde_json::Value> = serde_json::from_str(&rules.json).expect("json");
        let text = rules.json.to_string();
        // The network rules convert: a block, a third-party block and the exception.
        assert!(list.iter().any(|rule| rule["action"]["type"] == "block"));
        assert!(
            list.iter()
                .any(|rule| rule["action"]["type"] == "ignore-previous-rules")
        );
        assert!(text.contains(r"ads\\.example\\.com"), "{text}");
        assert!(text.contains("third-party"), "{text}");
        // Element hiding stays with the page scripts.
        assert!(!text.contains("css-display-none"), "{text}");
        assert_eq!(
            rules.id,
            Filter::from_rules(RULES).webkit_rules().expect("rules").id
        );
    }

    #[test]
    fn hides_site_and_generic_ad_boxes() {
        let filter = Filter::from_rules(RULES);
        let page = filter.page_resources("https://news.example.org/story");
        assert_eq!(page.hide, vec![".sponsored-box".to_string()]);
        let mut found = filter.class_id_selectors(
            "https://news.example.org/story",
            r#"{"c":["ad-banner","headline"],"i":["top-ad","main"]}"#,
        );
        found.sort();
        assert_eq!(found, vec!["#top-ad".to_string(), ".ad-banner".to_string()]);
        // A blocked image is hidden by its source, so it leaves no empty box.
        let found = filter.class_id_selectors(
            "https://news.example.org/story",
            r#"{"c":[],"i":[],"s":[["img","//ads.example.com/a\".gif","https://ads.example.com/a\".gif"],["img","/logo.png","https://news.example.org/logo.png"]]}"#,
        );
        assert_eq!(
            found,
            vec![r#"img[src="//ads.example.com/a\".gif"]"#.to_string()]
        );
        let script = style_script(&found).expect("a style script");
        assert!(script.contains("display: none !important"));
        assert!(style_script(&[]).is_none());
    }

    #[test]
    fn request_kinds_map_to_list_names() {
        assert_eq!(request_kind("Script"), "script");
        assert_eq!(request_kind("IFrame"), "subdocument");
        assert_eq!(request_kind("Fetch"), "xmlhttprequest");
        assert_eq!(request_kind("Image"), "image");
        assert_eq!(request_kind("None"), "xmlhttprequest");
        assert_eq!(request_kind("Manifest"), "other");
    }
}
