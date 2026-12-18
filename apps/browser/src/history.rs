//! Pages visited, for suggestions in the address bar. Kept in `history.json` in the
//! browser's data folder. Only Everyday and Focus add to it; Bank and Private never do.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Pages beyond this many push out the least visited, so the file stays small.
const MAX: usize = 3000;
/// How often changes are written out; the rest are written when the browser closes.
const SAVE_EVERY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub url: String,
    pub title: String,
    pub visits: u32,
    /// When it was last visited, in seconds since 1970.
    pub last: u64,
}

#[derive(Debug, Default)]
pub struct History {
    path: Option<PathBuf>,
    items: Vec<Entry>,
    /// The tab and address last counted, so reloads and title changes aren't new visits.
    last_counted: Option<(u64, String)>,
    dirty: bool,
    saved: Option<Instant>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The address without its scheme or a leading `www.`, as people type it.
pub fn bare(url: &str) -> &str {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    rest.strip_prefix("www.").unwrap_or(rest)
}

impl History {
    /// Reads the history file. A missing or damaged file gives an empty history.
    pub fn load() -> Self {
        let path = platform::data_dir().map(|dir| dir.join("history.json"));
        let items = path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| match serde_json::from_str::<Vec<Entry>>(&text) {
                Ok(mut items) => {
                    items.retain(|item| crate::bookmarks::can_bookmark(&item.url));
                    items.truncate(MAX);
                    items
                }
                Err(error) => {
                    log::warn!("history file is damaged, starting a new one: {error}");
                    Vec::new()
                }
            })
            .unwrap_or_default();
        Self {
            path,
            items,
            last_counted: None,
            dirty: false,
            saved: None,
        }
    }

    #[cfg(test)]
    fn in_memory() -> Self {
        Self::default()
    }

    /// Counts a visit to `url` in tab `tab`, or updates its title if it's the visit last
    /// counted.
    pub fn visit(&mut self, tab: u64, url: &str, title: &str) {
        if !crate::bookmarks::can_bookmark(url) {
            return;
        }
        let same = self
            .last_counted
            .as_ref()
            .is_some_and(|(t, u)| *t == tab && u == url);
        let title = title.trim();
        if let Some(entry) = self.items.iter_mut().find(|item| item.url == url) {
            if !same {
                entry.visits = entry.visits.saturating_add(1);
                entry.last = now();
                self.dirty = true;
            }
            if !title.is_empty() && entry.title != title {
                entry.title = title.to_owned();
                self.dirty = true;
            }
        } else {
            self.items.push(Entry {
                url: url.to_owned(),
                title: title.to_owned(),
                visits: 1,
                last: now(),
            });
            self.dirty = true;
            if self.items.len() > MAX {
                let time = now();
                if let Some((index, _)) = self
                    .items
                    .iter()
                    .enumerate()
                    .min_by(|a, b| score(a.1, time).total_cmp(&score(b.1, time)))
                {
                    self.items.swap_remove(index);
                }
            }
        }
        self.last_counted = Some((tab, url.to_owned()));
    }

    /// The pages visited, most recent first, whose title or address holds `query`
    /// (all of them for an empty one).
    pub fn recent(&self, query: &str, limit: usize) -> Vec<&Entry> {
        let query = query.trim().to_lowercase();
        let mut found: Vec<&Entry> = self
            .items
            .iter()
            .filter(|item| {
                query.is_empty()
                    || item.title.to_lowercase().contains(&query)
                    || bare(&item.url).to_lowercase().contains(&query)
            })
            .collect();
        found.sort_by_key(|entry| std::cmp::Reverse(entry.last));
        found.truncate(limit);
        found
    }

    /// Forgets one page. Written out at once: someone removing a page wants it gone.
    pub fn remove(&mut self, url: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|item| item.url != url);
        if self.items.len() == before {
            return false;
        }
        if self
            .last_counted
            .as_ref()
            .is_some_and(|(_, last)| last == url)
        {
            self.last_counted = None;
        }
        self.save();
        true
    }

    /// Forgets the pages last visited `seconds` ago or less; all of them for `None`.
    /// Returns how many went.
    pub fn clear_recent(&mut self, seconds: Option<u64>) -> usize {
        let before = self.items.len();
        match seconds {
            Some(seconds) => {
                let since = now().saturating_sub(seconds);
                self.items.retain(|item| item.last < since);
            }
            None => self.items.clear(),
        }
        self.last_counted = None;
        self.save();
        before - self.items.len()
    }

    /// Writes changes out if some are waiting and the last write was a while ago.
    pub fn save_if_due(&mut self) {
        if self.dirty && self.saved.is_none_or(|at| at.elapsed() >= SAVE_EVERY) {
            self.save();
        }
    }

    fn save(&mut self) {
        self.dirty = false;
        self.saved = Some(Instant::now());
        let Some(path) = &self.path else {
            return;
        };
        let Ok(text) = serde_json::to_string(&self.items) else {
            return;
        };
        let temp = path.with_extension("json.tmp");
        if let Err(error) = std::fs::write(&temp, text).and_then(|()| std::fs::rename(&temp, path))
        {
            log::warn!("saving history: {error}");
        }
    }

    /// The pages that best match `query`, best first: addresses that start with it, then
    /// titles and addresses with a word that does.
    pub fn matches(&self, query: &str, limit: usize) -> Vec<&Entry> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let time = now();
        let mut found: Vec<(f64, &Entry)> = self
            .items
            .iter()
            .filter_map(|entry| {
                let address = bare(&entry.url).to_lowercase();
                let title = entry.title.to_lowercase();
                let kind = if address.starts_with(&query) {
                    3.0
                } else if address
                    .split(['.', '/', '-', '?', '=', '&'])
                    .any(|word| word.starts_with(&query))
                    || title
                        .split_whitespace()
                        .any(|word| word.starts_with(&query))
                {
                    2.0
                } else if query.len() >= 3 && (title.contains(&query) || address.contains(&query)) {
                    1.0
                } else {
                    return None;
                };
                Some((kind * 1000.0 + score(entry, time), entry))
            })
            .collect();
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        found.into_iter().take(limit).map(|(_, e)| e).collect()
    }

    /// What to fill in after `query` as someone types: the rest of the site's address
    /// (`you` gives `tube.com`), or of the whole address once they type past the site.
    pub fn completion(&self, query: &str) -> Option<String> {
        let typed = query.trim_start();
        if typed.is_empty() || typed.contains(char::is_whitespace) {
            return None;
        }
        let lower = typed.to_lowercase();
        let time = now();
        let lower = lower
            .strip_prefix("https://")
            .or_else(|| lower.strip_prefix("http://"))
            .unwrap_or(&lower)
            .to_owned();
        let mut best: Option<(f64, String)> = None;
        for entry in &self.items {
            let address = bare(&entry.url);
            let host = address.split('/').next().unwrap_or(address);
            let target = if lower.contains('/') {
                address.trim_end_matches('/')
            } else {
                host
            };
            if target.len() > lower.len() && target.to_lowercase().starts_with(&lower) {
                let s = score(entry, time);
                if best.as_ref().is_none_or(|(b, _)| s > *b) {
                    best = Some((s, target[lower.len()..].to_owned()));
                }
            }
        }
        best.map(|(_, rest)| rest)
    }
}

impl Drop for History {
    fn drop(&mut self) {
        if self.dirty {
            self.save();
        }
    }
}

/// How much a page counts: visits, worth less the longer ago the last one was.
fn score(entry: &Entry, now: u64) -> f64 {
    let days = now.saturating_sub(entry.last) as f64 / 86_400.0;
    f64::from(entry.visits).ln_1p() * 10.0 / (1.0 + days / 7.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_history_page_lists_newest_first_and_forgets_on_request() {
        let mut history = History::in_memory();
        history.visit(1, "https://a.example/", "Alpha");
        history.visit(1, "https://b.example/", "Beta");
        history.items[0].last = 10;
        history.items[1].last = 20;
        let urls: Vec<&str> = history
            .recent("", 10)
            .iter()
            .map(|e| e.url.as_str())
            .collect();
        assert_eq!(urls, ["https://b.example/", "https://a.example/"]);
        assert_eq!(history.recent("alp", 10).len(), 1);
        assert!(history.remove("https://b.example/"));
        assert!(!history.remove("https://b.example/"));
        history.visit(2, "https://c.example/", "Gamma");
        assert_eq!(history.clear_recent(Some(3600)), 1);
        assert_eq!(history.items.len(), 1);
        assert_eq!(history.clear_recent(None), 1);
        assert!(history.items.is_empty());
    }

    #[test]
    fn visits_count_once_per_page_and_tab() {
        let mut history = History::in_memory();
        history.visit(1, "https://www.youtube.com/", "");
        history.visit(1, "https://www.youtube.com/", "YouTube");
        history.visit(2, "https://www.youtube.com/", "YouTube");
        assert_eq!(history.items.len(), 1);
        assert_eq!(history.items[0].visits, 2);
        assert_eq!(history.items[0].title, "YouTube");
        history.visit(1, "data:text/html,x", "x");
        assert_eq!(history.items.len(), 1);
    }

    #[test]
    fn completes_the_site_then_the_address() {
        let mut history = History::in_memory();
        history.visit(1, "https://www.youtube.com/watch?v=1", "A video");
        history.visit(1, "https://github.com/ArushPatil/rust-browser", "Oxide");
        assert_eq!(history.completion("you").as_deref(), Some("tube.com"));
        assert_eq!(history.completion("YOU").as_deref(), Some("tube.com"));
        assert_eq!(
            history.completion("github.com/A").as_deref(),
            Some("rushPatil/rust-browser")
        );
        assert_eq!(history.completion("youtube.com"), None);
        assert_eq!(history.completion("you tube"), None);
        assert_eq!(history.completion(""), None);
    }

    #[test]
    fn matches_put_address_starts_first() {
        let mut history = History::in_memory();
        history.visit(1, "https://news.example.com/", "Rust news");
        history.visit(1, "https://rust-lang.org/", "Rust");
        let found = history.matches("rust", 5);
        assert_eq!(found[0].url, "https://rust-lang.org/");
        assert_eq!(found.len(), 2);
        assert!(history.matches("zzz", 5).is_empty());
    }
}
