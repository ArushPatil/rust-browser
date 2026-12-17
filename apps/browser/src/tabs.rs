//! The browser's tab list. Each tab lives in one engine at a time; this list is what the
//! tab strip shows, in order, whichever engine draws each tab.

use engine_api::{EngineKind, TabId};

/// A tab as the browser sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tab {
    /// Stable for the tab's life, even when it moves to the other engine.
    pub id: u64,
    pub engine: EngineKind,
    /// The tab's id inside its engine.
    pub engine_tab: TabId,
    /// Set when someone picked this tab's engine by hand, so the site list doesn't move it.
    pub engine_chosen: bool,
}

#[derive(Debug, Default)]
pub struct Tabs {
    tabs: Vec<Tab>,
    active: Option<u64>,
    next_id: u64,
}

impl Tabs {
    /// Adds a tab and makes it active. A tab a page opened goes right after the active
    /// tab; any other goes at the end.
    pub fn add(&mut self, engine: EngineKind, engine_tab: TabId, next_to_active: bool) -> u64 {
        self.next_id += 1;
        let tab = Tab {
            id: self.next_id,
            engine,
            engine_tab,
            engine_chosen: false,
        };
        let index = match (next_to_active, self.active_index()) {
            (true, Some(active)) => active + 1,
            _ => self.tabs.len(),
        };
        self.tabs.insert(index, tab);
        self.active = Some(tab.id);
        tab.id
    }

    /// Removes a tab. If it was active, the tab to its right (or else its left) becomes
    /// active.
    pub fn remove(&mut self, id: u64) -> Option<Tab> {
        let index = self.tabs.iter().position(|tab| tab.id == id)?;
        let tab = self.tabs.remove(index);
        if self.active == Some(id) {
            self.active = self
                .tabs
                .get(index)
                .or_else(|| self.tabs.last())
                .map(|tab| tab.id);
        }
        Some(tab)
    }

    pub fn get(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    /// The browser tab behind an engine's tab.
    pub fn find(&self, engine: EngineKind, engine_tab: TabId) -> Option<u64> {
        self.tabs
            .iter()
            .find(|tab| tab.engine == engine && tab.engine_tab == engine_tab)
            .map(|tab| tab.id)
    }

    pub fn active(&self) -> Option<&Tab> {
        self.active.and_then(|id| self.get(id))
    }

    pub fn set_active(&mut self, id: u64) -> bool {
        let found = self.get(id).is_some();
        if found {
            self.active = Some(id);
        }
        found
    }

    /// The tab `step` places to the right of the active one (negative: left), wrapping.
    pub fn neighbour(&self, step: isize) -> Option<u64> {
        let index = self.active_index()? as isize;
        let len = self.tabs.len() as isize;
        let next = (index + step).rem_euclid(len) as usize;
        Some(self.tabs[next].id)
    }

    /// The tab at a position, counting from 0.
    pub fn at(&self, index: usize) -> Option<u64> {
        self.tabs.get(index).map(|tab| tab.id)
    }

    pub fn last(&self) -> Option<u64> {
        self.tabs.last().map(|tab| tab.id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    fn active_index(&self) -> Option<usize> {
        let active = self.active?;
        self.tabs.iter().position(|tab| tab.id == active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: EngineKind = EngineKind::Servo;

    fn ids(tabs: &Tabs) -> Vec<u64> {
        tabs.iter().map(|tab| tab.id).collect()
    }

    #[test]
    fn page_opened_tabs_go_next_to_the_active_one() {
        let mut tabs = Tabs::default();
        let a = tabs.add(S, TabId(1), false);
        let b = tabs.add(S, TabId(2), false);
        tabs.set_active(a);
        let c = tabs.add(S, TabId(3), true);
        assert_eq!(ids(&tabs), vec![a, c, b]);
        assert_eq!(tabs.active().map(|t| t.id), Some(c));
    }

    #[test]
    fn closing_the_active_tab_picks_the_right_then_the_left() {
        let mut tabs = Tabs::default();
        let a = tabs.add(S, TabId(1), false);
        let b = tabs.add(S, TabId(2), false);
        let c = tabs.add(S, TabId(3), false);
        tabs.set_active(b);
        tabs.remove(b);
        assert_eq!(tabs.active().map(|t| t.id), Some(c));
        tabs.remove(c);
        assert_eq!(tabs.active().map(|t| t.id), Some(a));
        tabs.remove(a);
        assert!(tabs.active().is_none() && tabs.is_empty());
    }

    #[test]
    fn neighbour_wraps_around() {
        let mut tabs = Tabs::default();
        let a = tabs.add(S, TabId(1), false);
        let b = tabs.add(S, TabId(2), false);
        assert_eq!(tabs.neighbour(1), Some(a));
        assert_eq!(tabs.neighbour(-1), Some(a));
        tabs.set_active(a);
        assert_eq!(tabs.neighbour(1), Some(b));
    }

    #[test]
    fn find_maps_engine_tabs_back() {
        let mut tabs = Tabs::default();
        let a = tabs.add(EngineKind::System, TabId(7), false);
        assert_eq!(tabs.find(EngineKind::System, TabId(7)), Some(a));
        assert_eq!(tabs.find(S, TabId(7)), None);
    }
}
