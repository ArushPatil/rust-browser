//! Everyday's open tabs, kept on disk so they come back the next time Oxide starts.
//! Only web pages are kept (no new-tab pages), and only Everyday's: Focus, Bank and
//! Private keep nothing after they close.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The most tabs kept; a session bigger than this keeps its first ones.
const MOST: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedTab {
    pub url: String,
    #[serde(default)]
    pub title: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub tabs: Vec<SavedTab>,
    /// Which of `tabs` was showing.
    #[serde(default)]
    pub active: usize,
}

/// Where the session is kept, in Oxide's data folder.
pub fn default_path() -> Option<PathBuf> {
    platform::data_dir().map(|dir| dir.join("session.json"))
}

/// Whether a tab's address is worth bringing back.
pub fn keeps(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://")) && url.len() <= 8 * 1024
}

impl Session {
    /// The session as it will be written: web pages only, at most [`MOST`].
    pub fn tidied(mut self) -> Self {
        let active_url = self.tabs.get(self.active).map(|tab| tab.url.clone());
        self.tabs.retain(|tab| keeps(&tab.url));
        self.tabs.truncate(MOST);
        self.active = active_url
            .and_then(|url| self.tabs.iter().position(|tab| tab.url == url))
            .unwrap_or(0);
        self
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Reads a saved session. A missing, empty or damaged file reads as nothing to bring
    /// back.
    pub fn load(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        let session: Self = serde_json::from_str(&text).ok()?;
        let session = session.tidied();
        (!session.tabs.is_empty()).then_some(session)
    }

    /// Writes the session through a temporary file, so a crash mid-write leaves the old
    /// one. An empty session removes the file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if self.tabs.is_empty() {
            return match std::fs::remove_file(path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temp = path.with_extension("json.tmp");
        std::fs::write(&temp, self.to_json())?;
        std::fs::rename(&temp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(url: &str) -> SavedTab {
        SavedTab {
            url: url.into(),
            title: String::new(),
        }
    }

    #[test]
    fn a_session_survives_the_trip_to_disk() {
        let dir = std::env::temp_dir().join(format!("oxide-session-{}", std::process::id()));
        let path = dir.join("session.json");
        let session = Session {
            tabs: vec![
                tab("https://a.example/"),
                tab("data:text/html,new tab"),
                tab("https://b.example/x"),
            ],
            active: 2,
        }
        .tidied();
        assert_eq!(session.tabs.len(), 2);
        assert_eq!(session.active, 1);
        session.save(&path).unwrap();
        assert_eq!(Session::load(&path), Some(session));
        // Nothing open: nothing comes back, and the file goes.
        Session::default().save(&path).unwrap();
        assert!(!path.exists());
        assert_eq!(Session::load(&path), None);
        // A damaged file reads as nothing.
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(Session::load(&path), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_active_tab_falls_back_to_the_first() {
        let session = Session {
            tabs: vec![tab("file:///c:/x"), tab("https://a.example/")],
            active: 0,
        }
        .tidied();
        assert_eq!(session.active, 0);
        assert_eq!(session.tabs, [tab("https://a.example/")]);
    }
}
