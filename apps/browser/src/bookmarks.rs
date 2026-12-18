//! Bookmarks: pages someone starred, shown on the new tab page. Kept in
//! `bookmarks.json` in the browser's data folder. Never saved from Bank or Private mode.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Bookmarks beyond this many push out the oldest, so the file stays small.
const MAX: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Default)]
pub struct Bookmarks {
    path: Option<PathBuf>,
    items: Vec<Bookmark>,
}

/// Only web pages can be bookmarked.
pub fn can_bookmark(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

impl Bookmarks {
    /// Reads the bookmarks file. A missing or damaged file gives no bookmarks.
    pub fn load() -> Self {
        let path = platform::data_dir().map(|dir| dir.join("bookmarks.json"));
        let items = path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| Self::parse(&text))
            .unwrap_or_default();
        Self { path, items }
    }

    fn parse(text: &str) -> Vec<Bookmark> {
        match serde_json::from_str::<Vec<Bookmark>>(text) {
            Ok(mut items) => {
                items.retain(|item| can_bookmark(&item.url));
                items.truncate(MAX);
                items
            }
            Err(error) => {
                log::warn!("bookmarks file is damaged, ignoring it: {error}");
                Vec::new()
            }
        }
    }

    pub fn items(&self) -> &[Bookmark] {
        &self.items
    }

    pub fn contains(&self, url: &str) -> bool {
        self.items.iter().any(|item| item.url == url)
    }

    /// Removes `url`'s bookmark. Returns whether there was one.
    pub fn remove(&mut self, url: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|item| item.url != url);
        let removed = self.items.len() != before;
        if removed {
            self.save();
        }
        removed
    }

    /// Adds `url`, or removes it if it was there. Returns whether it's bookmarked now.
    pub fn toggle(&mut self, url: &str, title: &str) -> bool {
        if !can_bookmark(url) {
            return false;
        }
        let now = if let Some(index) = self.items.iter().position(|item| item.url == url) {
            self.items.remove(index);
            false
        } else {
            let title: String = title.trim().chars().take(120).collect();
            self.items.insert(
                0,
                Bookmark {
                    title: if title.is_empty() {
                        url.to_owned()
                    } else {
                        title
                    },
                    url: url.to_owned(),
                },
            );
            self.items.truncate(MAX);
            true
        };
        self.save();
        now
    }

    /// Writes the file through a temporary one, so a crash mid-write can't damage it.
    fn save(&self) {
        let Some(path) = &self.path else { return };
        let Ok(json) = serde_json::to_string_pretty(&self.items) else {
            return;
        };
        let temp = path.with_extension("json.tmp");
        let result = std::fs::write(&temp, json).and_then(|()| std::fs::rename(&temp, path));
        if let Err(error) = result {
            log::warn!("saving bookmarks: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> Bookmarks {
        Bookmarks::default()
    }

    #[test]
    fn toggling_adds_then_removes() {
        let mut marks = empty();
        assert!(marks.toggle("https://a.com/", "A"));
        assert!(marks.contains("https://a.com/"));
        assert!(!marks.toggle("https://a.com/", "A"));
        assert!(marks.items().is_empty());
    }

    #[test]
    fn only_web_pages_are_kept() {
        let mut marks = empty();
        assert!(!marks.toggle("data:text/html,hi", "x"));
        assert!(!marks.toggle("javascript:alert(1)", "x"));
        assert!(marks.items().is_empty());
        let parsed = Bookmarks::parse(
            r#"[{"title":"a","url":"https://a.com/"},{"title":"b","url":"file:///c:/x"}]"#,
        );
        assert_eq!(parsed.len(), 1);
    }

    #[test]
    fn newest_first_and_capped() {
        let mut marks = empty();
        for n in 0..MAX + 5 {
            marks.toggle(&format!("https://site{n}.com/"), "");
        }
        assert_eq!(marks.items().len(), MAX);
        assert_eq!(
            marks.items()[0].url,
            format!("https://site{}.com/", MAX + 4)
        );
        assert_eq!(marks.items()[0].title, marks.items()[0].url);
    }

    #[test]
    fn a_damaged_file_gives_nothing() {
        assert!(Bookmarks::parse("{not json").is_empty());
    }
}
