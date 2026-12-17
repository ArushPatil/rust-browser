//! The two automated tests: the memory test and the site test.
//!
//! Each is a small state machine. The app calls `step` whenever the event loop wakes;
//! `step` does what it can and says when it next needs to run.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use engine_api::{EngineKind, LoadState, TabId, Url};
use serde::Serialize;

use crate::app::Running;
use crate::cli::{MemoryOptions, SitesOptions};
use crate::results;

/// How often scenarios look at load state while waiting.
const POLL: Duration = Duration::from_millis(100);

pub enum Step {
    /// Run again no later than this.
    Wait(Instant),
    /// Finished; quit the app.
    Done,
}

pub trait Scenario {
    fn step(&mut self, running: &mut Running) -> Result<Step>;
}

fn soon() -> Step {
    Step::Wait(Instant::now() + POLL)
}

fn snapshot(label: &str) -> SnapshotRecord {
    let at = Instant::now();
    match platform::snapshot_process_tree() {
        Ok(snapshot) => {
            log::info!(
                "{label}: {} private in {} processes",
                platform::mib(snapshot.total_private_bytes),
                snapshot.processes.len()
            );
            SnapshotRecord {
                label: label.to_owned(),
                at,
                snapshot: Some(snapshot),
                error: None,
            }
        }
        Err(error) => {
            log::warn!("{label}: {error}");
            SnapshotRecord {
                label: label.to_owned(),
                at,
                snapshot: None,
                error: Some(error),
            }
        }
    }
}

struct SnapshotRecord {
    label: String,
    at: Instant,
    snapshot: Option<platform::MemorySnapshot>,
    error: Option<String>,
}

#[derive(Serialize)]
struct SnapshotJson<'a> {
    label: &'a str,
    seconds_from_start: f64,
    #[serde(flatten)]
    snapshot: Option<&'a platform::MemorySnapshot>,
    error: Option<&'a str>,
}

#[derive(Serialize, Clone)]
struct TabLoad {
    url: String,
    outcome: &'static str,
    load_ms: u128,
    title: Option<String>,
}

/// What a tab's load came to.
fn load_outcome(running: &mut Running, kind: EngineKind, tab: TabId) -> Option<&'static str> {
    let info = running.engine(kind)?.tab_info(tab)?;
    if info.crashed.is_some() {
        Some("crashed")
    } else if info.load == Some(LoadState::Complete) {
        Some("complete")
    } else {
        None
    }
}

// ---------------------------------------------------------------- memory test

enum MemoryPhase {
    Starting {
        until: Instant,
    },
    Opening {
        index: usize,
        tab: Option<(TabId, Instant)>,
    },
    SettleAll {
        until: Instant,
    },
    /// Waits for Servo's last memory report, which arrives on another thread.
    Finishing {
        until: Instant,
    },
    SettleAfterClose {
        until: Instant,
    },
}

/// Logs Servo's own account of its memory, largest parts first, and saves it to
/// `spike-results/servo-memory-<label>.txt`. The report arrives on another thread.
fn servo_report(running: &Running, label: &'static str) {
    let Some(servo) = running.servo.as_ref() else {
        return;
    };
    servo.memory_report(move |lines| {
        let text: String = lines
            .iter()
            .map(|line| format!("{:>12}  {}\n", platform::mib(line.bytes as u64), line.path))
            .collect();
        for line in text.lines().take(25) {
            log::info!("servo memory ({label}): {line}");
        }
        let path = std::path::Path::new("spike-results").join(format!("servo-memory-{label}.txt"));
        if let Err(error) =
            std::fs::create_dir_all("spike-results").and_then(|()| std::fs::write(&path, text))
        {
            log::warn!("writing {}: {error}", path.display());
        }
    });
}

/// Opens N tabs, closes all but the first, and measures memory along the way.
pub struct Memory {
    options: MemoryOptions,
    phase: MemoryPhase,
    started: Instant,
    tabs: Vec<TabId>,
    loads: Vec<TabLoad>,
    snapshots: Vec<SnapshotRecord>,
}

impl Memory {
    pub fn new(options: MemoryOptions) -> Self {
        let now = Instant::now();
        Self {
            options,
            // Give the engine a moment to start its threads before the baseline.
            phase: MemoryPhase::Starting {
                until: now + Duration::from_secs(3),
            },
            started: now,
            tabs: Vec::new(),
            loads: Vec::new(),
            snapshots: Vec::new(),
        }
    }

    fn take(&mut self, label: &str) {
        self.snapshots.push(snapshot(label));
    }

    fn private(&self, label: &str) -> Option<u64> {
        self.snapshots
            .iter()
            .find(|s| s.label == label)
            .and_then(|s| s.snapshot.as_ref())
            .map(|s| s.total_private_bytes)
    }

    fn write(&self) -> Result<()> {
        let one = self.private("one_tab");
        let all = self.private("all_tabs");
        let after = self.private("after_close_settled");
        let returned_fraction = match (one, all, after) {
            (Some(one), Some(all), Some(after)) if all > one => {
                Some((all.saturating_sub(after)) as f64 / (all - one) as f64)
            }
            _ => None,
        };

        #[derive(Serialize)]
        struct Report<'a> {
            engine: EngineKind,
            tabs: usize,
            settle_seconds: f64,
            loads: &'a [TabLoad],
            snapshots: Vec<SnapshotJson<'a>>,
            /// Private bytes freed by closing the tabs, as a share of what they added:
            /// (all_tabs - after_close_settled) / (all_tabs - one_tab).
            returned_fraction: Option<f64>,
            os: &'static str,
        }

        let report = Report {
            engine: self.options.engine,
            tabs: self.options.urls.len(),
            settle_seconds: self.options.settle.as_secs_f64(),
            loads: &self.loads,
            snapshots: self
                .snapshots
                .iter()
                .map(|s| SnapshotJson {
                    label: &s.label,
                    seconds_from_start: (s.at - self.started).as_secs_f64(),
                    snapshot: s.snapshot.as_ref(),
                    error: s.error.as_deref(),
                })
                .collect(),
            returned_fraction,
            os: std::env::consts::OS,
        };
        let path = results::write_json(
            &format!("memory-{}-{}.json", self.options.engine, results::stamp()),
            &report,
        )?;

        log::info!("memory test written to {}", path.display());
        if let (Some(one), Some(all), Some(after)) = (one, all, after) {
            log::info!(
                "one tab {}, {} tabs {}, after closing {} -> {}",
                platform::mib(one),
                self.options.urls.len(),
                platform::mib(all),
                self.options.urls.len() - 1,
                platform::mib(after),
            );
        }
        if let Some(fraction) = returned_fraction {
            log::info!(
                "returned to Windows: {:.0}% of what the extra tabs took",
                fraction * 100.0
            );
        }
        Ok(())
    }
}

impl Scenario for Memory {
    fn step(&mut self, running: &mut Running) -> Result<Step> {
        let kind = self.options.engine;
        let now = Instant::now();
        match &mut self.phase {
            MemoryPhase::Starting { until } => {
                if now < *until {
                    return Ok(Step::Wait(*until));
                }
                self.take("baseline_no_tabs");
                self.phase = MemoryPhase::Opening {
                    index: 0,
                    tab: None,
                };
                Ok(soon())
            }
            MemoryPhase::Opening { index, tab } => {
                let index = *index;
                match *tab {
                    None => {
                        let url = &self.options.urls[index];
                        log::info!(
                            "opening tab {} of {}: {url}",
                            index + 1,
                            self.options.urls.len()
                        );
                        let engine = running.engine(kind).context("engine not running")?;
                        let id = engine.open_tab(url).map_err(|e| anyhow!("{e}"))?;
                        self.tabs.push(id);
                        self.phase = MemoryPhase::Opening {
                            index,
                            tab: Some((id, now)),
                        };
                        Ok(soon())
                    }
                    Some((id, opened)) => {
                        let timed_out = now - opened > self.options.load_timeout;
                        let outcome = load_outcome(running, kind, id).or(if timed_out {
                            Some("timeout")
                        } else {
                            None
                        });
                        let Some(outcome) = outcome else {
                            return Ok(soon());
                        };

                        let title = running
                            .engine(kind)
                            .and_then(|e| e.tab_info(id))
                            .and_then(|i| i.title);
                        self.loads.push(TabLoad {
                            url: self.options.urls[index].to_string(),
                            outcome,
                            load_ms: (now - opened).as_millis(),
                            title,
                        });
                        if index == 0 {
                            self.take("one_tab");
                        }
                        if index + 1 < self.options.urls.len() {
                            self.phase = MemoryPhase::Opening {
                                index: index + 1,
                                tab: None,
                            };
                        } else {
                            self.phase = MemoryPhase::SettleAll {
                                until: now + self.options.settle,
                            };
                        }
                        Ok(soon())
                    }
                }
            }
            MemoryPhase::SettleAll { until } => {
                if now < *until {
                    return Ok(Step::Wait(*until));
                }
                self.take("all_tabs");
                servo_report(running, "all_tabs");
                let engine = running.engine(kind).context("engine not running")?;
                for tab in self.tabs.iter().skip(1) {
                    engine.close_tab(*tab).map_err(|e| anyhow!("{e}"))?;
                }
                self.take("after_close_immediate");
                if std::env::var_os("SPIKE_RELEASE_MEMORY").is_some()
                    && let Some(servo) = running.servo.as_ref()
                {
                    servo.release_memory();
                    self.take("after_release");
                }
                self.phase = MemoryPhase::SettleAfterClose {
                    until: now + self.options.settle,
                };
                Ok(Step::Wait(now + self.options.settle))
            }
            MemoryPhase::SettleAfterClose { until } => {
                if now < *until {
                    return Ok(Step::Wait(*until));
                }
                self.take("after_close_settled");
                servo_report(running, "after_close_settled");
                self.write()?;
                let until = now + Duration::from_secs(5);
                self.phase = MemoryPhase::Finishing { until };
                Ok(Step::Wait(until))
            }
            MemoryPhase::Finishing { until } => {
                if now < *until {
                    return Ok(Step::Wait(*until));
                }
                Ok(Step::Done)
            }
        }
    }
}

// ---------------------------------------------------------------- site test

/// Run after a page loads, to tell a real page from a blank or broken one.
const PROBE: &str = "JSON.stringify({\
    text: document.body ? document.body.innerText.length : -1,\
    elements: document.getElementsByTagName('*').length,\
    images: document.images.length,\
    height: document.documentElement ? document.documentElement.scrollHeight : 0\
})";

const SETTLE_AFTER_LOAD: Duration = Duration::from_secs(2);
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Serialize, Clone, Default)]
struct SiteRow {
    index: usize,
    url: String,
    outcome: String,
    load_ms: u128,
    title: Option<String>,
    final_url: Option<String>,
    probe: Option<serde_json::Value>,
    screenshot: Option<String>,
    error: Option<String>,
}

type Slot<T> = Rc<RefCell<Option<T>>>;

enum SitePhase {
    Next,
    Loading {
        tab: TabId,
        opened: Instant,
    },
    Settling {
        tab: TabId,
        until: Instant,
    },
    Probing {
        tab: TabId,
        until: Instant,
        result: Slot<Result<String, String>>,
    },
    Screenshot {
        tab: TabId,
        until: Instant,
        result: Slot<Result<engine_servo::RgbaImage, String>>,
    },
}

/// Loads each site in Servo, one tab at a time, and records what happened.
pub struct Sites {
    options: SitesOptions,
    urls: Vec<Url>,
    index: usize,
    phase: SitePhase,
    rows: Vec<SiteRow>,
    stamp: u64,
}

impl Sites {
    pub fn new(options: SitesOptions) -> Result<Self> {
        let text = std::fs::read_to_string(&options.file)
            .with_context(|| format!("reading {}", options.file.display()))?;
        let urls = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| Url::parse(line).with_context(|| format!("bad URL in sites file: {line}")))
            .collect::<Result<Vec<_>>>()?;
        if urls.is_empty() {
            anyhow::bail!("{} has no URLs", options.file.display());
        }
        Ok(Self {
            options,
            urls,
            index: 0,
            phase: SitePhase::Next,
            rows: Vec::new(),
            stamp: results::stamp(),
        })
    }

    fn current(&mut self) -> &mut SiteRow {
        self.rows
            .last_mut()
            .expect("a row is started before it is updated")
    }

    /// Closes the tab, moves on to the next site.
    fn finish_site(&mut self, running: &mut Running, tab: TabId) {
        if let Some(servo) = &mut running.servo {
            use engine_api::Engine;
            if let Some(info) = servo.tab_info(tab) {
                let row = self.rows.last_mut().expect("row");
                row.title = info.title;
                row.final_url = info.url;
            }
            let _ = servo.close_tab(tab);
        }
        let row = self.rows.last().expect("row");
        log::info!(
            "[{}/{}] {} -> {}",
            row.index + 1,
            self.urls.len(),
            row.url,
            row.outcome
        );
        self.index += 1;
        self.phase = SitePhase::Next;
    }

    fn write(&self) -> Result<()> {
        #[derive(Serialize)]
        struct Report<'a> {
            engine: &'static str,
            os: &'static str,
            sites: &'a [SiteRow],
        }
        let json = results::write_json(
            &format!("sites-{}.json", self.stamp),
            &Report {
                engine: "servo",
                os: std::env::consts::OS,
                sites: &self.rows,
            },
        )?;

        let mut csv = String::from(
            "index,url,outcome,load_ms,title,text_chars,elements,images,screenshot,error,looks_right\n",
        );
        for row in &self.rows {
            let probe = |key: &str| {
                row.probe
                    .as_ref()
                    .and_then(|p| p.get(key))
                    .map(|v| v.to_string())
                    .unwrap_or_default()
            };
            let fields = [
                (row.index + 1).to_string(),
                row.url.clone(),
                row.outcome.clone(),
                row.load_ms.to_string(),
                row.title.clone().unwrap_or_default(),
                probe("text"),
                probe("elements"),
                probe("images"),
                row.screenshot.clone().unwrap_or_default(),
                row.error.clone().unwrap_or_default(),
                // Filled in by a person after looking at the screenshot.
                String::new(),
            ];
            let line: Vec<String> = fields.iter().map(|f| results::csv_field(f)).collect();
            csv.push_str(&line.join(","));
            csv.push('\n');
        }
        let csv_path = results::dir()?.join(format!("sites-{}.csv", self.stamp));
        std::fs::write(&csv_path, csv)?;

        let complete = self.rows.iter().filter(|r| r.outcome == "complete").count();
        log::info!(
            "{complete} of {} sites finished loading. Results: {} and {}",
            self.rows.len(),
            json.display(),
            csv_path.display()
        );
        Ok(())
    }
}

impl Scenario for Sites {
    fn step(&mut self, running: &mut Running) -> Result<Step> {
        use engine_api::Engine;
        let now = Instant::now();
        let servo = running.servo.as_mut().context("Servo is not running")?;

        match &self.phase {
            SitePhase::Next => {
                let Some(url) = self.urls.get(self.index).cloned() else {
                    self.write()?;
                    return Ok(Step::Done);
                };
                self.rows.push(SiteRow {
                    index: self.index,
                    url: url.to_string(),
                    ..SiteRow::default()
                });
                match servo.open_tab(&url) {
                    Ok(tab) => self.phase = SitePhase::Loading { tab, opened: now },
                    Err(error) => {
                        self.current().outcome = "error".into();
                        self.current().error = Some(error.to_string());
                        self.index += 1;
                    }
                }
                Ok(soon())
            }
            SitePhase::Loading { tab, opened } => {
                let (tab, opened) = (*tab, *opened);
                let info = servo.tab_info(tab).unwrap_or_default();
                let elapsed = now - opened;
                if let Some(reason) = info.crashed {
                    let row = self.current();
                    row.outcome = "crashed".into();
                    row.load_ms = elapsed.as_millis();
                    row.error = Some(reason);
                    self.finish_site(running, tab);
                } else if info.load == Some(LoadState::Complete) {
                    self.current().outcome = "complete".into();
                    self.current().load_ms = elapsed.as_millis();
                    self.phase = SitePhase::Settling {
                        tab,
                        until: now + SETTLE_AFTER_LOAD,
                    };
                } else if elapsed > self.options.timeout {
                    // Still probe a page that never fired `load`: many are usable anyway.
                    self.current().outcome = "timeout".into();
                    self.current().load_ms = elapsed.as_millis();
                    self.phase = SitePhase::Settling { tab, until: now };
                }
                Ok(soon())
            }
            SitePhase::Settling { tab, until } => {
                let (tab, until) = (*tab, *until);
                if now < until {
                    return Ok(Step::Wait(until));
                }
                let result: Slot<Result<String, String>> = Rc::default();
                let slot = result.clone();
                let started = servo.evaluate_script(
                    tab,
                    PROBE,
                    Box::new(move |r| *slot.borrow_mut() = Some(r.map_err(|e| e.to_string()))),
                );
                match started {
                    Ok(()) => {
                        self.phase = SitePhase::Probing {
                            tab,
                            until: now + PROBE_TIMEOUT,
                            result,
                        }
                    }
                    Err(error) => {
                        self.current().error = Some(format!("probe: {error}"));
                        self.finish_site(running, tab);
                    }
                }
                Ok(soon())
            }
            SitePhase::Probing { tab, until, result } => {
                let tab = *tab;
                let outcome = result.borrow_mut().take();
                let timed_out = now > *until;
                if outcome.is_none() && !timed_out {
                    return Ok(soon());
                }
                match outcome {
                    Some(Ok(text)) => self.current().probe = serde_json::from_str(&text).ok(),
                    Some(Err(error)) => self.current().error = Some(format!("probe: {error}")),
                    None => self.current().error = Some("probe: no answer".into()),
                }
                if !self.options.screenshots {
                    self.finish_site(running, tab);
                    return Ok(soon());
                }
                let result: Slot<Result<engine_servo::RgbaImage, String>> = Rc::default();
                let slot = result.clone();
                let servo = running.servo.as_mut().context("Servo is not running")?;
                match servo.screenshot(tab, Box::new(move |r| *slot.borrow_mut() = Some(r))) {
                    Ok(()) => {
                        self.phase = SitePhase::Screenshot {
                            tab,
                            until: now + SCREENSHOT_TIMEOUT,
                            result,
                        }
                    }
                    Err(error) => {
                        self.current().error = Some(format!("screenshot: {error}"));
                        self.finish_site(running, tab);
                    }
                }
                Ok(soon())
            }
            SitePhase::Screenshot { tab, until, result } => {
                let tab = *tab;
                let image = result.borrow_mut().take();
                if image.is_none() && now <= *until {
                    return Ok(soon());
                }
                match image {
                    Some(Ok(image)) => {
                        let dir = results::dir()?.join(format!("screens-{}", self.stamp));
                        std::fs::create_dir_all(&dir)?;
                        let path = dir.join(format!("{:02}.png", self.index + 1));
                        match image.save(&path) {
                            Ok(()) => self.current().screenshot = Some(path.display().to_string()),
                            Err(error) => {
                                self.current().error = Some(format!("saving screenshot: {error}"))
                            }
                        }
                    }
                    Some(Err(error)) => self.current().error = Some(format!("screenshot: {error}")),
                    None => self.current().error = Some("screenshot: timed out".into()),
                }
                self.finish_site(running, tab);
                Ok(soon())
            }
        }
    }
}
