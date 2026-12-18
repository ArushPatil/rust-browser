//! Self-test steps that watch the screen while things change, and steps written only
//! to try to break the browser: storms of tabs and modes, odd addresses, pop-up floods.

use std::time::{Duration, Instant};

use engine_api::Engine;

use super::{Progress, SelfTest};
use crate::app::Running;
use crate::frames::{self, Area, Findings, Recorder};
use crate::modes::Mode;
use crate::ui;

/// A new tab or mode may turn this much more of the page white, at most, for one frame
/// (a few pixels of text or a focus ring; a white box is far more).
const FLASH_LIMIT: f32 = 0.03;
/// Every switch's pictures keep every 4th pixel each way.
const STEP: u32 = 4;
/// The order of switches that covers all twelve pairs of the four modes.
const SWITCHES: [Mode; 12] = [
    Mode::Focus,
    Mode::Bank,
    Mode::Private,
    Mode::Everyday,
    Mode::Bank,
    Mode::Focus,
    Mode::Private,
    Mode::Bank,
    Mode::Everyday,
    Mode::Private,
    Mode::Focus,
    Mode::Everyday,
];

/// Scratch for the steps that record the screen.
#[derive(Default)]
pub(super) struct Visual {
    /// When the switch under way was first done, in ms after the click.
    done_ms: Option<u128>,
    recorder: Option<Recorder>,
    /// Whether this system can record the screen at all.
    can_record: Option<bool>,
    lines: Vec<String>,
    failures: Vec<String>,
    worst_on: f32,
    worst_off: f32,
    from: Option<Mode>,
    /// Whether the pointer has been moved onto the next mode (as it is before a click).
    hovered: bool,
}

fn label(mode: Mode) -> &'static str {
    mode.label()
}

impl SelfTest {
    /// Starts recording the window. Returns false where the screen can't be read.
    fn record(&mut self, r: &Running) -> bool {
        let Ok(at) = r.main.inner_position() else {
            return false;
        };
        let size = r.main.inner_size();
        self.visual.recorder = Recorder::start(at.x, at.y, size.width, size.height, STEP);
        let ok = self.visual.recorder.is_some();
        self.visual.can_record.get_or_insert(ok);
        ok
    }

    /// Stops recording and looks at what it saw; keeps a sheet of pictures as `sheet`.
    fn stop_recording(&mut self, r: &Running, sheet: Option<&str>) -> Option<Findings> {
        let recorder = self.visual.recorder.take()?;
        let pictures = recorder.finish();
        let page = r.page_bounds();
        let area = |b: engine_api::Bounds| Area {
            x: (b.x.max(0) as u32) / STEP,
            y: (b.y.max(0) as u32) / STEP,
            width: b.width / STEP,
            height: b.height / STEP,
        };
        let bar = engine_api::Bounds {
            x: 0,
            y: 0,
            width: page.width,
            height: page.y.max(0) as u32,
        };
        let dark = engine_system::dark_theme();
        let found = frames::analyse(&pictures, area(page), area(bar), dark);
        if let (Some(name), Some(dir)) = (sheet, self.report_path.parent()) {
            let path = dir.join(format!("{name}.bmp"));
            match frames::contact_sheet(&pictures, 8, &path) {
                Ok(times) => log::info!("{name}: pictures at {times:?} ms"),
                Err(error) => log::warn!("writing {}: {error}", path.display()),
            }
        }
        Some(found)
    }

    fn describe(found: &Findings) -> String {
        format!(
            "white {:.0}% of the page at worst ({:.0}% usual), bar {:.0}% ({:.0}%), settled at {} ms, stood still {} ms at most, biggest jump {:.0}% of the window at {} ms, {} pictures",
            found.worst_page * 100.0,
            found.usual_page * 100.0,
            found.worst_bar * 100.0,
            found.usual_bar * 100.0,
            found.settled_ms,
            found.longest_still_ms,
            found.biggest_jump * 100.0,
            found.biggest_jump_ms,
            found.frames
        )
    }

    /// Opens and closes tabs while recording the window, first as the browser does it and
    /// then with new tabs shown at once (the old way), and checks no white box shows.
    pub(super) fn new_tab_flash(&mut self, r: &mut Running) -> Progress {
        const ROUNDS: usize = 12;
        const OLD_WAY_FROM: usize = 8;
        // Start from a lone new tab page, which is dark in dark mode.
        if self.count == 0 && self.stage == 0 && self.text.is_empty() {
            r.open_new_tab(None);
            let keep = r.space.tabs.active().map(|tab| tab.id);
            Self::close_others(r, keep);
            self.visual = Visual::default();
            self.text = "started".into();
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if self.count >= ROUNDS {
            r.space.system.set_reveal_when_ready(true);
            let keep = r.space.tabs.active().map(|tab| tab.id);
            Self::close_others(r, keep);
            let theme = if engine_system::dark_theme() {
                "dark"
            } else {
                "light"
            };
            if self.visual.can_record != Some(true) {
                return Progress::Pass(format!(
                    "{} opens and closes worked; pictures aren't checked on this system",
                    ROUNDS
                ));
            }
            let summary = format!(
                "{theme} mode; worst white share added: {:.1}% now, {:.1}% when tabs showed at once (the old way)",
                self.visual.worst_on * 100.0,
                self.visual.worst_off * 100.0
            );
            log::info!("new tab pictures: {}", self.visual.lines.join(" | "));
            return if self.visual.failures.is_empty() {
                Progress::Pass(summary)
            } else {
                Progress::Fail(format!("{summary}; {}", self.visual.failures.join("; ")))
            };
        }
        let round = self.count;
        let old_way = round >= OLD_WAY_FROM;
        let opening = round.is_multiple_of(2);
        match self.stage {
            0 => {
                if self.mark.elapsed() < Duration::from_millis(600) {
                    return Progress::Wait;
                }
                r.space.system.set_reveal_when_ready(!old_way);
                self.record(r);
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 => {
                if self.mark.elapsed() < Duration::from_millis(150) {
                    return Progress::Wait;
                }
                if opening {
                    r.open_new_tab(None);
                } else if let Some(tab) = r.space.tabs.active().map(|tab| tab.id) {
                    r.close_tab(tab);
                }
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            _ => {
                let settled = r.space.system.revealed() && r.compacting.is_none();
                if self.mark.elapsed() < Duration::from_millis(1300) || !settled {
                    return Progress::Wait;
                }
                let what = if opening { "open" } else { "close" };
                let way = if old_way { "old way" } else { "now" };
                let sheet = format!("flash-{what}-{}", if old_way { "old" } else { "new" });
                let found = self.stop_recording(r, Some(&sheet));
                if let Some(found) = found {
                    let flash = found.page_flash().max(found.bar_flash());
                    let line = format!("{what} {} ({way}): {}", round + 1, Self::describe(&found));
                    if old_way {
                        self.visual.worst_off = self.visual.worst_off.max(flash);
                    } else {
                        self.visual.worst_on = self.visual.worst_on.max(flash);
                        if flash > FLASH_LIMIT {
                            self.visual.failures.push(line.clone());
                        }
                    }
                    self.visual.lines.push(line);
                }
                let open_tabs = r.space.tabs.iter().count();
                let shown = r.space.system.shown_tab();
                let active = r.space.tabs.active().map(|tab| tab.engine_tab);
                if shown != active {
                    self.visual.failures.push(format!(
                        "after {what} {}, the tab on screen isn't the picked one ({open_tabs} tabs)",
                        round + 1
                    ));
                }
                self.count += 1;
                self.stage = 0;
                self.mark = Instant::now();
                Progress::Wait
            }
        }
    }

    /// Switches through all twelve pairs of the four modes by clicking the mode switch,
    /// recording each, and checks for white flashes, empty windows and long freezes.
    pub(super) fn mode_switch_pictures(&mut self, r: &mut Running) -> Progress {
        const HOVER: &str = "document.querySelector('#modes button[data-mode=\"MODE\"]').dispatchEvent(new PointerEvent('pointerover', { bubbles: true }));";
        const PICK: &str = "window.ui.forceMotion(); document.querySelector('#modes button[data-mode=\"MODE\"]').dispatchEvent(new MouseEvent('click', { detail: 0, bubbles: true }));";
        if self.count == 0 && self.stage == 0 && self.text.is_empty() {
            // Everyday with three tabs (so its tab strip shows), Bank's window recordable.
            self.visual = Visual::default();
            r.rules.hide_from_capture.set(false);
            platform::hide_from_capture(crate::app::native_handle(&r.main), false);
            while r.space.tabs.iter().count() < 3 {
                r.open_new_tab(None);
            }
            self.text = "started".into();
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if self.count >= SWITCHES.len() {
            r.rules.hide_from_capture.set(true);
            // Close the modes the run opened.
            for mode in [Mode::Private, Mode::Bank, Mode::Focus] {
                r.switch_mode(mode);
                if r.space.mode == mode {
                    Self::close_others(r, None);
                }
            }
            r.finish_handoff(true);
            let keep = r.space.tabs.active().map(|tab| tab.id);
            Self::close_others(r, keep);
            log::info!("mode switch pictures: {}", self.visual.lines.join(" | "));
            let pictures = if self.visual.can_record == Some(true) {
                ""
            } else {
                "; pictures aren't checked on this system"
            };
            let summary = format!("12 switches{pictures}: {}", self.visual.lines.join("; "));
            return if self.visual.failures.is_empty() {
                Progress::Pass(summary)
            } else {
                Progress::Fail(format!(
                    "{}; all: {summary}",
                    self.visual.failures.join("; ")
                ))
            };
        }
        let target = SWITCHES[self.count];
        match self.stage {
            0 => {
                if !self.visual.hovered {
                    // A person's pointer crosses the mode before it clicks.
                    self.visual.hovered = true;
                    r.chrome
                        .run_script(&HOVER.replace("MODE", &label(target).to_lowercase()));
                }
                if self.mark.elapsed() < Duration::from_millis(700) {
                    return Progress::Wait;
                }
                self.visual.from = Some(r.space.mode);
                self.record(r);
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 => {
                if self.mark.elapsed() < Duration::from_millis(150) {
                    return Progress::Wait;
                }
                let name = match target {
                    Mode::Everyday => "everyday",
                    Mode::Focus => "focus",
                    Mode::Bank => "bank",
                    Mode::Private => "private",
                };
                r.chrome.run_script(&PICK.replace("MODE", name));
                self.visual.done_ms = None;
                self.visual.hovered = false;
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            _ => {
                let from = self.visual.from.unwrap_or(Mode::Everyday);
                let pair = format!("{} to {}", label(from), label(target));
                let done = r.space.mode == target
                    && r.handoff.is_none()
                    && r.space.system.revealed()
                    && r.compacting.is_none();
                if done && self.visual.done_ms.is_none() {
                    self.visual.done_ms = Some(self.mark.elapsed().as_millis());
                }
                if !done && self.mark.elapsed() < Duration::from_secs(8) {
                    return Progress::Wait;
                }
                if done && self.mark.elapsed() < Duration::from_millis(1500) {
                    return Progress::Wait;
                }
                let sheet = format!(
                    "switch-{:02}-{}-{}",
                    self.count + 1,
                    label(from).to_lowercase(),
                    label(target).to_lowercase()
                );
                let found = self.stop_recording(r, Some(&sheet));
                if !done {
                    self.visual
                        .failures
                        .push(format!("{pair}: didn't finish switching in 8 s"));
                }
                // Only one mode's views may be up once it's done.
                let others_up: Vec<&str> = r
                    .parked
                    .iter()
                    .filter(|space| space.system.is_visible())
                    .map(|space| space.mode.label())
                    .collect();
                if !others_up.is_empty() {
                    self.visual.failures.push(format!(
                        "{pair}: {} still on screen underneath",
                        others_up.join(", ")
                    ));
                }
                match found {
                    Some(found) => {
                        let flash = found.page_flash().max(found.bar_flash());
                        if flash > FLASH_LIMIT {
                            self.visual
                                .failures
                                .push(format!("{pair}: white flash: {}", Self::describe(&found)));
                        }
                        if found.longest_still_ms > 450 {
                            self.visual.failures.push(format!(
                                "{pair}: froze for {} ms mid-switch",
                                found.longest_still_ms
                            ));
                        }
                        self.visual.lines.push(format!(
                            "{pair} done {} ms, settled {} ms, still {} ms, flash {:.1}%",
                            self.visual.done_ms.unwrap_or_default(),
                            found.settled_ms,
                            found.longest_still_ms,
                            flash * 100.0
                        ));
                        log::info!("{pair}: {}", Self::describe(&found));
                    }
                    None => self.visual.lines.push(format!(
                        "{pair} done in {} ms",
                        self.visual.done_ms.unwrap_or_default()
                    )),
                }
                self.count += 1;
                self.stage = 0;
                self.mark = Instant::now();
                Progress::Wait
            }
        }
    }

    /// Opens ten tabs, closes some (including ones still drawing), picks others and opens
    /// more, all at once, then checks the tab on screen is the picked one and nothing is
    /// left half-shown.
    pub(super) fn tab_storm(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            let start = r.space.tabs.iter().count();
            for n in 0..10 {
                let url = self.url(&format!("/page?n={n}"));
                r.open_new_tab(Some(url));
            }
            let ids: Vec<u64> = r.space.tabs.iter().map(|tab| tab.id).collect();
            // Close the newest (still drawing), every third one, then pick the second.
            for (i, id) in ids.iter().enumerate().rev() {
                if i == ids.len() - 1 || i % 3 == 0 {
                    r.close_tab(*id);
                }
            }
            let second = r.space.tabs.iter().nth(1).map(|tab| tab.id);
            if let Some(second) = second {
                r.run(ui::Command::Activate { id: second });
            }
            for _ in 0..3 {
                r.open_new_tab(None);
            }
            if let Some(tab) = r.space.tabs.active().map(|tab| tab.id) {
                r.close_tab(tab);
            }
            r.run(ui::Command::NextTab);
            r.run(ui::Command::PrevTab);
            self.saved.0 = start;
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if !self.after(2) {
            return Progress::Wait;
        }
        let browser_tabs = r.space.tabs.iter().filter(|tab| !tab.asleep).count();
        let engine_tabs = r.space.system.tabs().len();
        let shown = r.space.system.shown_tab();
        let active = r.space.tabs.active().map(|tab| tab.engine_tab);
        let revealed = r.space.system.revealed();
        let keep = r.space.tabs.active().map(|tab| tab.id);
        Self::close_others(r, keep);
        let mut problems = Vec::new();
        if browser_tabs != engine_tabs {
            problems.push(format!(
                "the tab strip has {browser_tabs} open tabs but the engine has {engine_tabs}"
            ));
        }
        if shown != active {
            problems.push(format!(
                "the tab on screen ({shown:?}) isn't the picked one ({active:?})"
            ));
        }
        if !revealed {
            problems.push("a new tab is still waiting to show after 2 s".into());
        }
        if problems.is_empty() {
            Progress::Pass(format!(
                "{browser_tabs} tabs left, the picked one on screen"
            ))
        } else {
            Progress::Fail(problems.join("; "))
        }
    }

    /// Switches modes six times without pausing, mid-switch each time, then checks one
    /// mode is on screen, the right one, and the toolbar says so.
    pub(super) fn mode_storm(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            for mode in [
                Mode::Focus,
                Mode::Private,
                Mode::Everyday,
                Mode::Focus,
                Mode::Private,
                Mode::Focus,
            ] {
                r.switch_mode(mode);
                // Let one tick of work happen between some of them, as a person clicking
                // fast would.
                r.pump();
            }
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if !self.after(2) {
            return Progress::Wait;
        }
        let up: Vec<&str> = std::iter::once(&r.space)
            .chain(r.parked.iter())
            .filter(|space| space.system.is_visible())
            .map(|space| space.mode.label())
            .collect();
        let mode = r.space.mode;
        let toolbar = r.shown.as_ref().map(|state| state.mode);
        let mut problems = Vec::new();
        if mode != Mode::Focus {
            problems.push(format!("ended in {} instead of Focus", mode.label()));
        }
        if up != ["Focus"] {
            problems.push(format!("on screen: {up:?}"));
        }
        if toolbar != Some(Mode::Focus) {
            problems.push(format!("the toolbar shows {toolbar:?}"));
        }
        if r.handoff.is_some() {
            problems.push("a switch is still under way after 2 s".into());
        }
        for mode in [Mode::Private, Mode::Focus] {
            r.switch_mode(mode);
            if r.space.mode == mode {
                Self::close_others(r, None);
            }
        }
        r.finish_handoff(true);
        if problems.is_empty() {
            Progress::Pass("six switches mid-switch; Focus alone on screen".into())
        } else {
            Progress::Fail(problems.join("; "))
        }
    }

    /// Types addresses a person might paste by mistake, or an attacker might plant, and
    /// checks none loads something it shouldn't or upsets the browser.
    pub(super) fn odd_addresses(&mut self, r: &mut Running) -> Progress {
        const ODD: &[&str] = &[
            "",
            "   ",
            "javascript:document.title='ran'",
            "file:///C:/Windows/win.ini",
            "file:///etc/passwd",
            "http://[::1",
            "日本語 検索",
            "edge://settings",
            "chrome://version",
            "about:blank",
            "data:text/html,<title>data page</title>",
            "http://localhost:1/",
            "view-source:http://example.com/",
            "%00%00",
            "https://exa mple.com",
        ];
        if self.stage == 0 {
            self.count = 0;
            self.stage = 1;
            self.mark = Instant::now();
            self.ids.clear();
            self.visual.failures.clear();
        }
        let long = "a".repeat(6000);
        let total = ODD.len() + 1;
        if self.count < total {
            if self.count > 0 && self.mark.elapsed() < Duration::from_millis(1200) {
                return Progress::Wait;
            }
            if self.count > 0 {
                let text = ODD.get(self.count - 1).copied().unwrap_or("(6000 letters)");
                let url = Self::active_url(r);
                let title = Self::active_title(r);
                let bad = url.starts_with("file:")
                    || url.starts_with("javascript:")
                    || url.starts_with("edge:")
                    || url.starts_with("chrome:")
                    || url.starts_with("view-source:")
                    || title == "ran";
                if bad {
                    self.visual
                        .failures
                        .push(format!("`{text}` loaded {url} (title {title:?})"));
                }
            }
            let text = ODD
                .get(self.count)
                .copied()
                .unwrap_or(long.as_str())
                .to_owned();
            r.run(ui::Command::Navigate { text });
            self.count += 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if self.mark.elapsed() < Duration::from_millis(1500) {
            return Progress::Wait;
        }
        let tabs = r.space.tabs.iter().count();
        let failures = std::mem::take(&mut self.visual.failures);
        // Back to a plain page for the steps after.
        let url = self.url("/page?n=odd");
        Self::navigate(r, url.as_str());
        if failures.is_empty() {
            Progress::Pass(format!(
                "{total} odd addresses typed; nothing unsafe loaded; {tabs} tab(s)"
            ))
        } else {
            Progress::Fail(failures.join("; "))
        }
    }

    /// A page that opens 30 windows the moment it loads must not get 30 tabs.
    pub(super) fn popup_flood(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            self.saved.0 = r.space.tabs.iter().count();
            let url = self.url("/flood");
            Self::navigate(r, url.as_str());
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if !self.after(4) {
            return Progress::Wait;
        }
        let opened = r.space.tabs.iter().count().saturating_sub(self.saved.0);
        let keep = r.space.tabs.iter().next().map(|tab| tab.id);
        if let Some(keep) = keep {
            r.run(ui::Command::Activate { id: keep });
        }
        Self::close_others(r, keep);
        if opened <= 6 {
            Progress::Pass(format!("30 pop-ups asked for, {opened} opened"))
        } else {
            Progress::Fail(format!("30 pop-ups asked for and {opened} tabs opened"))
        }
    }

    /// A page stuck in an endless loop must not stop the rest of the browser: a new tab
    /// opens and loads beside it.
    pub(super) fn stuck_page(&mut self, r: &mut Running) -> Progress {
        match self.stage {
            0 => {
                let url = self.url("/spin");
                Self::navigate(r, url.as_str());
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 if self.after(2) => {
                let url = self.url("/page?n=beside");
                r.open_new_tab(Some(url));
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            2 => {
                let loaded = Self::active_title(r) == "page beside";
                if loaded {
                    let ms = self.mark.elapsed().as_millis();
                    let keep = r.space.tabs.active().map(|tab| tab.id);
                    Self::close_others(r, keep);
                    return Progress::Pass(format!(
                        "a tab beside the stuck page loaded in {ms} ms"
                    ));
                }
                if self.after(10) {
                    let keep = r.space.tabs.active().map(|tab| tab.id);
                    Self::close_others(r, keep);
                    return Progress::Fail(
                        "a new tab didn't load beside a stuck page in 10 s".into(),
                    );
                }
                Progress::Wait
            }
            _ => Progress::Wait,
        }
    }

    /// Resizes the window several times while tabs open and close and modes switch, then
    /// checks the page sits right under the toolbar, filling the rest of the window.
    pub(super) fn resize_storm(&mut self, r: &mut Running) -> Progress {
        if self.stage == 0 {
            self.saved.0 = r.main.inner_size().width as usize;
            self.saved.1 = r.main.inner_size().height as usize;
            let sizes = [(900, 620), (1400, 900), (700, 600), (1200, 800)];
            for (n, (w, h)) in sizes.into_iter().enumerate() {
                let _ = r
                    .main
                    .request_inner_size(winit::dpi::LogicalSize::new(w, h));
                if n.is_multiple_of(2) {
                    r.open_new_tab(None);
                } else if let Some(tab) = r.space.tabs.active().map(|tab| tab.id) {
                    r.close_tab(tab);
                }
            }
            r.switch_mode(Mode::Focus);
            r.switch_mode(Mode::Everyday);
            self.stage = 1;
            self.mark = Instant::now();
            return Progress::Wait;
        }
        if !self.after(3) {
            return Progress::Wait;
        }
        let expected = r.page_bounds();
        let actual = r.space.system.bounds();
        let size = r.main.inner_size();
        let mut problems = Vec::new();
        if actual != expected {
            problems.push(format!(
                "the page is at {actual:?}, but should be at {expected:?}"
            ));
        }
        if expected.y as u32 + expected.height != size.height {
            problems.push(format!(
                "the page stops at {} but the window is {} tall",
                expected.y as u32 + expected.height,
                size.height
            ));
        }
        r.switch_mode(Mode::Focus);
        if r.space.mode == Mode::Focus {
            Self::close_others(r, None);
        }
        r.finish_handoff(true);
        let _ = r.main.request_inner_size(winit::dpi::PhysicalSize::new(
            self.saved.0 as u32,
            self.saved.1 as u32,
        ));
        if problems.is_empty() {
            Progress::Pass(format!(
                "page at {actual:?} in a {}x{} window",
                size.width, size.height
            ))
        } else {
            Progress::Fail(problems.join("; "))
        }
    }

    /// Closes a tab, then brings it back with the Ctrl+Shift+T key (Cmd+Shift+T on the
    /// Mac) the way a key press reaches the browser.
    pub(super) fn reopen_closed(&mut self, r: &mut Running) -> Progress {
        match self.stage {
            0 => {
                self.saved.0 = r.space.tabs.iter().count();
                let url = self.url("/page?n=reopen");
                r.open_new_tab(Some(url));
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 => {
                let loaded = Self::active_url(r).contains("n=reopen")
                    && Self::active_info(r)
                        .is_some_and(|i| i.load == Some(engine_api::LoadState::Complete));
                if !loaded {
                    return if self.after(10) {
                        Progress::Fail("the page to close never loaded".into())
                    } else {
                        Progress::Wait
                    };
                }
                r.run(ui::Command::CloseTab { id: None });
                if r.space.tabs.iter().count() != self.saved.0 {
                    return Progress::Fail("closing the tab didn't close it".into());
                }
                let Some(key) = engine_api::Shortcut::for_key("T", true, false, true) else {
                    return Progress::Fail("Ctrl+Shift+T isn't a browser key".into());
                };
                r.run(ui::Command::for_shortcut(key));
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            2 => {
                let back = r.space.tabs.iter().count() == self.saved.0 + 1
                    && Self::active_url(r).contains("n=reopen");
                if back {
                    let took = self.mark.elapsed().as_millis();
                    r.run(ui::Command::CloseTab { id: None });
                    // Twice more: the first brings it back again, then nothing is left.
                    let again = r.reopen_closed_tab();
                    if again {
                        r.run(ui::Command::CloseTab { id: None });
                    }
                    return Progress::Pass(format!(
                        "a closed tab came back at its address with Ctrl+Shift+T ({took} ms to show it)"
                    ));
                }
                if self.after(10) {
                    return Progress::Fail(format!(
                        "Ctrl+Shift+T didn't bring the tab back ({} tabs, showing {})",
                        r.space.tabs.iter().count(),
                        Self::active_url(r)
                    ));
                }
                Progress::Wait
            }
            _ => Progress::Wait,
        }
    }

    /// Writes Everyday's tabs down, closes them, then brings them back the way a restart
    /// does: asleep, but the one that was showing, which loads.
    pub(super) fn session_restore(&mut self, r: &mut Running) -> Progress {
        let Some(dir) = self.report_path.parent().map(std::path::Path::to_path_buf) else {
            return Progress::Skip("no report folder".into());
        };
        let path = dir.join("session-test.json");
        match self.stage {
            0 => {
                if r.space.mode != Mode::Everyday {
                    r.run(ui::Command::SwitchMode {
                        mode: Mode::Everyday,
                    });
                    return Progress::Wait;
                }
                r.session_path = Some(path.clone());
                for n in ["keep1", "keep2"] {
                    let url = self.url(&format!("/page?n={n}"));
                    r.open_new_tab(Some(url));
                }
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 => {
                if !(Self::active_url(r).contains("n=keep2") && self.after(2)) {
                    return if self.after(12) {
                        Progress::Fail("the tabs to keep never loaded".into())
                    } else {
                        Progress::Wait
                    };
                }
                r.save_session(true);
                let Some(saved) = crate::session::Session::load(&path) else {
                    return Progress::Fail("nothing was written down".into());
                };
                let urls: Vec<&str> = saved.tabs.iter().map(|tab| tab.url.as_str()).collect();
                let shown = urls.get(saved.active).copied().unwrap_or_default();
                if !urls.iter().any(|url| url.contains("n=keep1")) || !shown.contains("n=keep2") {
                    return Progress::Fail(format!("written down: {urls:?}, showing {shown}"));
                }
                self.saved.1 = saved.tabs.len();
                // A restart: one fresh tab, the rest gone, then what was written comes back.
                r.open_new_tab(None);
                let fresh = r.space.tabs.active().map(|tab| tab.id);
                Self::close_others(r, fresh);
                let back = r.restore_session();
                if back != self.saved.1 {
                    return Progress::Fail(format!(
                        "{} tabs written down, {back} came back",
                        self.saved.1
                    ));
                }
                let asleep = r.space.tabs.iter().filter(|tab| tab.asleep).count();
                self.saved.2 = asleep;
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            2 => {
                let showing = Self::active_url(r);
                if showing.contains("n=keep2") {
                    let took = self.mark.elapsed().as_millis();
                    let count = r.space.tabs.iter().count();
                    let first = r.space.tabs.iter().next().map(|tab| tab.id);
                    if let Some(first) = first {
                        r.run(ui::Command::Activate { id: first });
                    }
                    Self::close_others(r, first);
                    r.session_path = None;
                    let _ = std::fs::remove_file(&path);
                    return Progress::Pass(format!(
                        "{} tabs written down and brought back ({count} open after), {} of them asleep until picked; the one showing loaded in {took} ms",
                        self.saved.1, self.saved.2
                    ));
                }
                if self.after(10) {
                    r.session_path = None;
                    return Progress::Fail(format!(
                        "the tab that was showing didn't come back (showing {showing})"
                    ));
                }
                Progress::Wait
            }
            _ => Progress::Wait,
        }
    }

    /// Middle-clicks a tab in the tab row, then double-clicks the row's empty end.
    pub(super) fn tab_row_clicks(&mut self, r: &mut Running) -> Progress {
        const MIDDLE: &str = "(() => { const t = [...document.querySelectorAll('#tabs .tab')].filter((el) => !el.classList.contains('leaving')); const el = t[t.length - 1]; if (el) el.dispatchEvent(new MouseEvent('auxclick', { button: 1, bubbles: true })); })();";
        const DOUBLE: &str = "(() => { const g = document.getElementById('grab'); g.dispatchEvent(new MouseEvent('mousedown', { button: 0, detail: 2, bubbles: true })); g.dispatchEvent(new MouseEvent('dblclick', { button: 0, detail: 2, bubbles: true })); })();";
        match self.stage {
            0 => {
                for n in ["row1", "row2"] {
                    let url = self.url(&format!("/page?n={n}"));
                    r.open_new_tab(Some(url));
                }
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 if self.after(2) => {
                self.saved.0 = r.space.tabs.iter().count();
                r.chrome.run_script(MIDDLE);
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            2 => {
                if r.space.tabs.iter().count() + 1 == self.saved.0 {
                    self.saved.1 = self.saved.0 - 1;
                    r.chrome.run_script(DOUBLE);
                    self.stage = 3;
                    self.mark = Instant::now();
                    return Progress::Wait;
                }
                if self.after(5) {
                    return Progress::Fail("a middle-click on a tab didn't close it".into());
                }
                Progress::Wait
            }
            3 => {
                let count = r.space.tabs.iter().count();
                if count == self.saved.1 + 1 && self.after(1) {
                    let first = r.space.tabs.iter().next().map(|tab| tab.id);
                    if let Some(first) = first {
                        r.run(ui::Command::Activate { id: first });
                    }
                    Self::close_others(r, first);
                    return Progress::Pass(
                        "a middle-click closed a tab; a double-click on the tab row's empty end opened one".into(),
                    );
                }
                if count > self.saved.1 + 1 {
                    return Progress::Fail(format!(
                        "one double-click opened {} tabs",
                        count - self.saved.1
                    ));
                }
                if self.after(5) {
                    return Progress::Fail(
                        "a double-click on the tab row's empty end opened no tab".into(),
                    );
                }
                Progress::Wait
            }
            _ => Progress::Wait,
        }
    }

    /// Focus lockdown: the window locks, the ways out are refused, mashing keys shows the
    /// way out, and typing it (then the password step) lets go and ends the session.
    /// The library pages: History lists a page just visited and forgets it on request,
    /// a bookmark comes off, the search engine changes and changes back, and the page
    /// draws its rows and goes away again.
    pub(super) fn library(&mut self, r: &mut Running) -> Progress {
        const COUNT: &str = "window.ipc.postMessage(JSON.stringify({ cmd: 'probe', text: \
            (document.getElementById('library').hidden ? 'hidden ' : 'shown ') + \
            document.querySelectorAll('#lib-list .row').length }));";
        let wanted = "n=library";
        match self.stage {
            0 => {
                if r.space.mode != Mode::Everyday {
                    r.run(ui::Command::SwitchMode {
                        mode: Mode::Everyday,
                    });
                    return Progress::Wait;
                }
                r.open_new_tab(Some(self.url("/page?n=library")));
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 => {
                let loaded = Self::active_url(r).contains(wanted)
                    && Self::active_info(r)
                        .is_some_and(|i| i.load == Some(engine_api::LoadState::Complete));
                if !loaded {
                    return if self.after(10) {
                        Progress::Fail("the page to find in History never loaded".into())
                    } else {
                        Progress::Wait
                    };
                }
                r.run(ui::Command::ToggleBookmark);
                r.run(ui::Command::OpenPanel {
                    panel: ui::Panel::History,
                });
                r.probe = None;
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            2 if self.after(1) => {
                if r.panel_rows == 0 {
                    return Progress::Fail(
                        "History listed nothing after a page was visited".into(),
                    );
                }
                if r.history.recent(wanted, 5).is_empty() {
                    return Progress::Fail("the page just visited isn't in History".into());
                }
                r.chrome.run_script(COUNT);
                self.stage = 3;
                self.mark = Instant::now();
                Progress::Wait
            }
            3 => {
                let Some(text) = r.probe.take() else {
                    return if self.after(5) {
                        Progress::Fail("the History page didn't answer".into())
                    } else {
                        Progress::Wait
                    };
                };
                let rows: usize = text
                    .rsplit(' ')
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
                if !text.starts_with("shown") || rows == 0 {
                    return Progress::Fail(format!(
                        "the History page didn't draw its rows ({text})"
                    ));
                }
                self.saved.0 = rows;
                let url = r.history.recent(wanted, 1)[0].url.clone();
                r.run(ui::Command::RemoveHistory { url: url.clone() });
                if !r.history.recent(wanted, 5).is_empty() {
                    return Progress::Fail("removing a page left it in History".into());
                }
                let marked = r.bookmarks.contains(&url);
                if !marked {
                    return Progress::Fail("Ctrl+D didn't bookmark the page".into());
                }
                r.run(ui::Command::RemoveBookmark { url: url.clone() });
                if r.bookmarks.contains(&url) {
                    return Progress::Fail("removing a bookmark left it there".into());
                }
                for (value, engine) in [
                    ("bing", crate::address::SearchEngine::Bing),
                    ("google", crate::address::SearchEngine::Google),
                ] {
                    r.run(ui::Command::ChangeSetting {
                        name: "searchEngine".into(),
                        value: serde_json::json!(value),
                    });
                    if crate::address::search_engine() != engine {
                        return Progress::Fail(format!(
                            "choosing {value} in Settings didn't change the search engine"
                        ));
                    }
                }
                r.run(ui::Command::OpenPanel {
                    panel: ui::Panel::Settings,
                });
                r.run(ui::Command::ClearHistory { hours: Some(1) });
                r.run(ui::Command::OpenPanel {
                    panel: ui::Panel::History,
                });
                if r.panel_rows != 0 {
                    return Progress::Fail(format!(
                        "clearing the last hour left {} pages in History",
                        r.panel_rows
                    ));
                }
                r.run(ui::Command::ClosePanel);
                r.chrome
                    .run_script("document.querySelector('#lib-side .done').click();");
                self.stage = 4;
                self.mark = Instant::now();
                Progress::Wait
            }
            4 if self.after(1) => {
                r.probe = None;
                r.chrome.run_script(COUNT);
                self.stage = 5;
                self.mark = Instant::now();
                Progress::Wait
            }
            5 => {
                let Some(text) = r.probe.take() else {
                    return if self.after(5) {
                        Progress::Fail("the window didn't answer after Done".into())
                    } else {
                        Progress::Wait
                    };
                };
                if !text.starts_with("hidden") {
                    return Progress::Fail("Done didn't close the History page".into());
                }
                r.run(ui::Command::CloseTab { id: None });
                Progress::Pass(format!(
                    "History drew {} rows, forgot a page, cleared the last hour; a bookmark came off; the search engine changed and changed back",
                    self.saved.0
                ))
            }
            _ => Progress::Wait,
        }
    }

    pub(super) fn lockdown(&mut self, r: &mut Running) -> Progress {
        fn locked_screen(r: &Running) -> bool {
            #[cfg(target_os = "macos")]
            {
                use winit::platform::macos::WindowExtMacOS;
                r.main.simple_fullscreen()
            }
            #[cfg(not(target_os = "macos"))]
            {
                r.main.fullscreen().is_some()
            }
        }
        fn chord(letter: char) -> crate::lockdown::Press {
            crate::lockdown::Press {
                key: letter.to_string(),
                ctrl: true,
                shift: true,
                alt: false,
                blocked: false,
            }
        }
        match self.stage {
            0 => {
                if r.space.mode != Mode::Focus {
                    r.run(ui::Command::SwitchMode { mode: Mode::Focus });
                    return Progress::Wait;
                }
                r.run(ui::Command::StartFocus {
                    minutes: Some(25),
                    pomodoro: false,
                    lockdown: true,
                });
                self.stage = 1;
                self.mark = Instant::now();
                Progress::Wait
            }
            1 if self.after(1) => {
                if r.lockdown.is_none() {
                    return Progress::Fail(
                        "starting Focus with lockdown didn't lock the window".into(),
                    );
                }
                if !locked_screen(r) {
                    return Progress::Fail("lockdown didn't fill the screen".into());
                }
                for command in [
                    ui::Command::WindowClose,
                    ui::Command::WindowMinimize,
                    ui::Command::SwitchMode {
                        mode: Mode::Everyday,
                    },
                    ui::Command::EndFocus,
                ] {
                    r.run(command);
                }
                self.stage = 2;
                self.mark = Instant::now();
                Progress::Wait
            }
            2 if self.after(1) => {
                if r.lockdown.is_none()
                    || r.space.mode != Mode::Focus
                    || !r.rules.focus.blocking()
                    || r.main.is_minimized() == Some(true)
                {
                    return Progress::Fail(
                        "closing, minimizing, switching mode or ending Focus got out of lockdown"
                            .into(),
                    );
                }
                for _ in 0..6 {
                    r.lock_test_keys.push(crate::lockdown::Press {
                        key: "Escape".into(),
                        ctrl: false,
                        shift: false,
                        alt: false,
                        blocked: false,
                    });
                }
                self.stage = 3;
                self.mark = Instant::now();
                Progress::Wait
            }
            3 => {
                let shown = r
                    .lockdown
                    .as_ref()
                    .is_some_and(|lock| lock.way_shown.is_some());
                if !shown {
                    if self.after(3) {
                        return Progress::Fail("mashing Escape didn't show the way out".into());
                    }
                    return Progress::Wait;
                }
                // The test machine has no password prompt anyone can answer: stand in for
                // it with "none set up", which lets go after a short wait.
                r.lock_fake_answer = Some(platform::Verification::NotSetUp);
                r.lock_wait = Duration::from_secs(2);
                #[cfg(windows)]
                {
                    // Real key presses, through the same keyboard hook a person's go through.
                    let chords = crate::lockdown::SEQUENCE
                        .bytes()
                        .map(|letter| vec![0x11, 0x10, u16::from(letter)])
                        .collect();
                    platform::press_keys_for_test(chords);
                    self.saved.0 = 1;
                }
                #[cfg(not(windows))]
                {
                    r.lock_test_keys
                        .extend(crate::lockdown::SEQUENCE.chars().map(chord));
                    self.saved.0 = 0;
                }
                self.stage = 4;
                self.mark = Instant::now();
                Progress::Wait
            }
            4 => {
                let typed = r
                    .lockdown
                    .as_ref()
                    .is_none_or(|lock| lock.progress() > 0 || lock.verifying)
                    || r.lock_release.is_some();
                if !typed && self.saved.0 == 1 && self.after(6) {
                    // The keyboard hook saw nothing: say so, and type it the other way.
                    self.saved.0 = 2;
                    r.lock_test_keys
                        .extend(crate::lockdown::SEQUENCE.chars().map(chord));
                }
                if r.lockdown.is_none() {
                    if r.rules.focus.blocking() {
                        return Progress::Fail("lockdown let go but Focus kept running".into());
                    }
                    if locked_screen(r) {
                        return Progress::Fail(
                            "lockdown let go but the window stayed full screen".into(),
                        );
                    }
                    let how = match self.saved.0 {
                        1 => "typed with real key presses",
                        2 => {
                            "real key presses weren't seen by the keyboard watch here, so typed directly"
                        }
                        _ => "typed directly",
                    };
                    return Progress::Pass(format!(
                        "locked; close, minimize, mode switch and End were refused; mashing showed the way out; the way out ({how}) let go after the password step in {} ms",
                        self.mark.elapsed().as_millis()
                    ));
                }
                if self.after(20) {
                    return Progress::Fail(format!(
                        "typing the way out didn't let go (progress {})",
                        r.lockdown.as_ref().map_or(0, |lock| lock.progress())
                    ));
                }
                Progress::Wait
            }
            _ => Progress::Wait,
        }
    }
}
