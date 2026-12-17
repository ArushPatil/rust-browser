//! The browser's tab list. Each tab lives in one engine at a time; this list is what the
//! tab strip shows, in order, whichever engine draws each tab.

use std::time::Instant;

use engine_api::{EngineKind, TabId};

/// Why a tab is in the engine it's in. Shown as a tooltip, so nobody has to guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Route {
    /// Servo, the default engine.
    #[default]
    Default,
    /// The site is on `sites/webview2-sites.txt`.
    SiteList,
    /// Someone pressed the engine button. The site list leaves the tab alone after that.
    ByHand,
    /// The site showed a bot check (Cloudflare) that Servo can't pass.
    Challenge,
}

impl Route {
    /// A sentence for the tooltip. `system` is the system webview's name ("Edge").
    pub fn explain(self, engine: EngineKind, system: &str) -> String {
        match (self, engine) {
            (Self::ByHand, EngineKind::Servo) => {
                "You moved this tab to Servo with the engine button.".to_owned()
            }
            (Self::ByHand, EngineKind::System) => {
                format!("You moved this tab to {system} with the engine button.")
            }
            (Self::SiteList, _) => format!(
                "This site is on the list of sites that open in {system}, \
                 because Servo can't show it properly yet."
            ),
            (Self::Challenge, _) => format!(
                "This site showed a bot check that Servo can't pass, so it moved to {system}."
            ),
            (Self::Default, EngineKind::Servo) => "Pages open in Servo by default.".to_owned(),
            (Self::Default, EngineKind::System) => format!("This tab opened in {system}."),
        }
    }
}

/// Page zoom steps in percent, as in other browsers.
pub const ZOOM_STEPS: [u16; 13] = [50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300];

/// The next zoom step in or out from `zoom`.
pub fn zoom_step(zoom: u16, zoom_in: bool) -> u16 {
    if zoom_in {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|step| *step > zoom)
            .unwrap_or(ZOOM_STEPS[ZOOM_STEPS.len() - 1])
    } else {
        ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|step| *step < zoom)
            .unwrap_or(ZOOM_STEPS[0])
    }
}

/// A tab as the browser sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tab {
    /// Stable for the tab's life, even when it moves to the other engine.
    pub id: u64,
    pub engine: EngineKind,
    /// The tab's id inside its engine. Meaningless while the tab is asleep.
    pub engine_tab: TabId,
    pub route: Route,
    /// Page zoom in percent.
    pub zoom: u16,
    /// When the tab was last the active one, for putting idle tabs to sleep.
    pub last_active: Instant,
    /// The engine tab was closed to save memory; the browser keeps its address and title
    /// and reopens it when the tab is picked.
    pub asleep: bool,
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
        if let Some(old) = self.active
            && let Some(tab) = self.get_mut(old)
        {
            tab.last_active = Instant::now();
        }
        self.next_id += 1;
        let tab = Tab {
            id: self.next_id,
            engine,
            engine_tab,
            route: Route::Default,
            zoom: 100,
            last_active: Instant::now(),
            asleep: false,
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
            .find(|tab| !tab.asleep && tab.engine == engine && tab.engine_tab == engine_tab)
            .map(|tab| tab.id)
    }

    pub fn active(&self) -> Option<&Tab> {
        self.active.and_then(|id| self.get(id))
    }

    pub fn set_active(&mut self, id: u64) -> bool {
        let now = Instant::now();
        // The tab being left was in use until now.
        if let Some(old) = self.active
            && let Some(tab) = self.get_mut(old)
        {
            tab.last_active = now;
        }
        let Some(tab) = self.get_mut(id) else {
            return false;
        };
        tab.last_active = now;
        self.active = Some(id);
        true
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

    #[test]
    fn zoom_moves_through_the_steps_and_stops_at_the_ends() {
        assert_eq!(zoom_step(100, true), 110);
        assert_eq!(zoom_step(100, false), 90);
        assert_eq!(zoom_step(300, true), 300);
        assert_eq!(zoom_step(50, false), 50);
        // An odd value snaps to the nearest step in the right direction.
        assert_eq!(zoom_step(105, true), 110);
        assert_eq!(zoom_step(105, false), 100);
    }

    #[test]
    fn sleeping_tabs_are_not_found_by_engine_id() {
        let mut tabs = Tabs::default();
        let a = tabs.add(S, TabId(1), false);
        tabs.get_mut(a).unwrap().asleep = true;
        assert_eq!(tabs.find(S, TabId(1)), None);
    }
}
