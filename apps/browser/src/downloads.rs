//! Files downloaded in Everyday and Focus, for the Downloads page. Kept in
//! `downloads.json` in the browser's data folder. Bank and Private never add to it.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Downloads beyond this many push out the oldest.
const MAX: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Download {
    /// Where it came from.
    pub url: String,
    /// Where it was saved; none when it failed or was cancelled.
    pub path: Option<PathBuf>,
    pub ok: bool,
    /// When it finished, in seconds since 1970.
    pub when: u64,
}

impl Download {
    /// The file's name, or the last part of its address when it wasn't saved.
    pub fn name(&self) -> String {
        if let Some(name) = self.path.as_deref().and_then(Path::file_name) {
            return name.to_string_lossy().into_owned();
        }
        let url = self.url.split(['?', '#']).next().unwrap_or_default();
        url.trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|part| !part.is_empty())
            .unwrap_or("download")
            .to_owned()
    }

    /// Whether the saved file is still there.
    pub fn exists(&self) -> bool {
        self.path.as_deref().is_some_and(Path::exists)
    }
}

#[derive(Debug, Default)]
pub struct Downloads {
    path: Option<PathBuf>,
    items: Vec<Download>,
}

impl Downloads {
    /// Reads the list. A missing or damaged file gives an empty list.
    pub fn load() -> Self {
        let path = platform::data_dir().map(|dir| dir.join("downloads.json"));
        let items = path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str::<Vec<Download>>(&text).ok())
            .map(|mut items| {
                items.truncate(MAX);
                items
            })
            .unwrap_or_default();
        Self { path, items }
    }

    /// Newest first.
    pub fn items(&self) -> &[Download] {
        &self.items
    }

    pub fn record(&mut self, url: String, path: Option<PathBuf>, ok: bool) {
        let when = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.items.insert(
            0,
            Download {
                url,
                path,
                ok,
                when,
            },
        );
        self.items.truncate(MAX);
        self.save();
    }

    /// Takes a download off the list (the file stays where it is).
    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.items.len() {
            return false;
        }
        self.items.remove(index);
        self.save();
        true
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.save();
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let Ok(text) = serde_json::to_string(&self.items) else {
            return;
        };
        let temp = path.with_extension("json.tmp");
        if let Err(error) = std::fs::write(&temp, text).and_then(|()| std::fs::rename(&temp, path))
        {
            log::warn!("saving the downloads list: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_come_from_the_file_or_the_address() {
        let saved = Download {
            url: "https://a.example/x/report.pdf?y=1".into(),
            path: Some(PathBuf::from("dir").join("report (1).pdf")),
            ok: true,
            when: 0,
        };
        assert_eq!(saved.name(), "report (1).pdf");
        let failed = Download {
            path: None,
            ok: false,
            ..saved
        };
        assert_eq!(failed.name(), "report.pdf");
    }

    #[test]
    fn the_newest_comes_first_and_the_list_stays_short() {
        let mut list = Downloads::default();
        for n in 0..(MAX + 5) {
            list.record(format!("https://a.example/{n}"), None, false);
        }
        assert_eq!(list.items().len(), MAX);
        assert_eq!(
            list.items()[0].url,
            format!("https://a.example/{}", MAX + 4)
        );
        assert!(list.remove(0));
        assert!(!list.remove(MAX));
        list.clear();
        assert!(list.items().is_empty());
    }
}
