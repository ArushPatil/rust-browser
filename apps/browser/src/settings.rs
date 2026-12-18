//! The choices on the Settings page, kept in `settings.json` in the browser's data
//! folder. A policy file (an organisation's) wins over them where it sets the same thing.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::address::SearchEngine;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// The search engine picked here; none means the default (or the policy's).
    pub search_engine: Option<SearchEngine>,
    /// Ask the search engine for suggestions while typing in the address bar.
    pub suggestions: bool,
    /// Open Everyday's tabs again when Oxide starts.
    pub restore_tabs: bool,
    /// Block ads and trackers.
    pub block_ads: bool,
    /// Lock Focus sessions in by default (the warning still shows first).
    pub focus_lockdown: bool,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            search_engine: None,
            suggestions: true,
            restore_tabs: true,
            block_ads: true,
            focus_lockdown: false,
            path: None,
        }
    }
}

impl Settings {
    /// Reads the file. A missing or damaged file gives the defaults.
    pub fn load() -> Self {
        let path = platform::data_dir().map(|dir| dir.join("settings.json"));
        let mut settings = path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| match serde_json::from_str::<Settings>(&text) {
                Ok(settings) => Some(settings),
                Err(error) => {
                    log::warn!("settings file is damaged, using the defaults: {error}");
                    None
                }
            })
            .unwrap_or_default();
        settings.path = path;
        settings
    }

    /// Changes one setting by its name on the page. Returns whether it was one.
    pub fn change(&mut self, name: &str, value: &serde_json::Value) -> bool {
        let flag = value.as_bool();
        match (name, flag) {
            ("suggestions", Some(on)) => self.suggestions = on,
            ("restoreTabs", Some(on)) => self.restore_tabs = on,
            ("blockAds", Some(on)) => self.block_ads = on,
            ("focusLockdown", Some(on)) => self.focus_lockdown = on,
            ("searchEngine", _) => {
                let Ok(engine) = serde_json::from_value::<SearchEngine>(value.clone()) else {
                    return false;
                };
                self.search_engine = Some(engine);
            }
            _ => return false,
        }
        self.save();
        true
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let Ok(text) = serde_json::to_string_pretty(self) else {
            return;
        };
        let temp = path.with_extension("json.tmp");
        if let Err(error) = std::fs::write(&temp, text).and_then(|()| std::fs::rename(&temp, path))
        {
            log::warn!("saving settings: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_change_by_name_and_ignore_nonsense() {
        let mut settings = Settings::default();
        assert!(settings.change("blockAds", &serde_json::json!(false)));
        assert!(!settings.block_ads);
        assert!(settings.change("searchEngine", &serde_json::json!("bing")));
        assert_eq!(settings.search_engine, Some(SearchEngine::Bing));
        assert!(!settings.change("searchEngine", &serde_json::json!("altavista")));
        assert!(!settings.change("blockAds", &serde_json::json!("yes")));
        assert!(!settings.change("nothing", &serde_json::json!(true)));
        assert_eq!(settings.search_engine, Some(SearchEngine::Bing));
    }

    #[test]
    fn an_old_file_keeps_the_defaults_it_lacks() {
        let settings: Settings = serde_json::from_str(r#"{"suggestions":false}"#).unwrap();
        assert!(!settings.suggestions);
        assert!(settings.block_ads && settings.restore_tabs);
    }
}
