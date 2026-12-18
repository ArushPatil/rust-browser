//! Suggestions under the address bar as someone types: pages from history and bookmarks,
//! and searches from the search engine. The engine's suggestions come from a background
//! thread so typing never waits on the network; Bank and Private never ask the engine.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use engine_system::Waker;
use serde::Serialize;

use crate::address::SearchEngine;
use crate::history::{History, bare};

/// The most rows under the address bar.
const MAX_ROWS: usize = 8;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Suggestion {
    /// `go`, `history`, `bookmark` or `search`: picks the row's icon.
    pub kind: &'static str,
    /// The row's main line.
    pub title: String,
    /// The address under the title, empty for searches.
    pub detail: String,
    /// What choosing the row loads, as if typed in the address bar.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Suggestions {
    /// What was typed; the interface ignores answers for older text.
    pub query: String,
    /// The rest of the address to fill in after what was typed, if a visited site matches.
    pub inline: Option<String>,
    pub items: Vec<Suggestion>,
}

impl Suggestions {
    pub fn script(&self) -> String {
        let json = serde_json::to_string(self).unwrap_or_else(|_| "null".to_owned());
        format!("window.ui && window.ui.suggestions && window.ui.suggestions({json});")
    }
}

/// Whether `text` reads as an address rather than words to search for.
pub fn looks_like_address(text: &str) -> bool {
    let text = text.trim();
    !text.contains(char::is_whitespace)
        && (text.contains("://")
            || text.starts_with("localhost")
            || text
                .split(['/', '?', '#'])
                .next()
                .is_some_and(|host| host.contains('.') && !host.ends_with('.')))
}

/// Builds the rows for `query` from history, bookmarks and the engine's suggestions.
pub fn build(
    query: &str,
    history: Option<&History>,
    bookmarks: &[crate::bookmarks::Bookmark],
    remote: &[String],
) -> Suggestions {
    let trimmed = query.trim();
    let mut items: Vec<Suggestion> = Vec::new();
    if trimmed.is_empty() {
        return Suggestions {
            query: query.to_owned(),
            inline: None,
            items,
        };
    }
    let inline = history.and_then(|h| h.completion(query));
    let lower = trimmed.to_lowercase();
    let engine = crate::address::search_engine();
    let is_address = looks_like_address(trimmed);
    // The search for exactly what was typed goes last, so one row is kept for it. An
    // address leads with the site instead, and isn't offered as a search.
    let typed_row = (!is_address).then(|| Suggestion {
        kind: "typed",
        title: trimmed.to_owned(),
        detail: format!("{} Search", engine.name()),
        text: trimmed.to_owned(),
    });
    let mut seen: Vec<String> = typed_row.iter().map(|row| row.text.clone()).collect();
    let room = MAX_ROWS - usize::from(typed_row.is_some());
    let mut push = |items: &mut Vec<Suggestion>, row: Suggestion| {
        if items.len() < MAX_ROWS && !seen.contains(&row.text) {
            seen.push(row.text.clone());
            items.push(row);
        }
    };
    let mut remote = remote
        .iter()
        .map(|text| text.trim())
        .filter(|text| !text.is_empty() && !text.eq_ignore_ascii_case(trimmed));
    // First, the most likely answer: the site being typed, else the engine's top guess.
    if is_address {
        let address = match &inline {
            Some(rest) => format!("{trimmed}{rest}"),
            None => trimmed.to_owned(),
        };
        push(
            &mut items,
            Suggestion {
                kind: "go",
                title: address.clone(),
                detail: String::new(),
                text: address,
            },
        );
    } else if let Some(top) = remote.next() {
        push(
            &mut items,
            Suggestion {
                kind: "search",
                title: top.to_owned(),
                detail: String::new(),
                text: top.to_owned(),
            },
        );
    }
    for mark in bookmarks
        .iter()
        .filter(|mark| {
            mark.title.to_lowercase().contains(&lower)
                || bare(&mark.url).to_lowercase().contains(&lower)
        })
        .take(2)
    {
        if items.len() >= room {
            break;
        }
        push(
            &mut items,
            Suggestion {
                kind: "bookmark",
                title: mark.title.clone(),
                detail: bare(&mark.url).trim_end_matches('/').to_owned(),
                text: mark.url.clone(),
            },
        );
    }
    if let Some(history) = history {
        for entry in history.matches(trimmed, 4) {
            if items.len() >= room {
                break;
            }
            let detail = bare(&entry.url).trim_end_matches('/').to_owned();
            let title = if entry.title.is_empty() {
                detail.clone()
            } else {
                entry.title.clone()
            };
            push(
                &mut items,
                Suggestion {
                    kind: "history",
                    title,
                    detail,
                    text: entry.url.clone(),
                },
            );
        }
    }
    for text in remote.take(4) {
        if items.len() >= room {
            break;
        }
        push(
            &mut items,
            Suggestion {
                kind: "search",
                title: text.to_owned(),
                detail: String::new(),
                text: text.to_owned(),
            },
        );
    }
    items.extend(typed_row);
    Suggestions {
        query: query.to_owned(),
        inline,
        items,
    }
}

/// The search engine's suggestions, fetched on a background thread. Only the newest
/// question is answered; older ones still waiting are dropped.
pub struct Remote {
    jobs: Sender<(SearchEngine, String)>,
    answers: Receiver<(String, Vec<String>)>,
}

impl Remote {
    pub fn start(wake: Waker) -> Self {
        let (jobs, job_queue) = channel::<(SearchEngine, String)>();
        let (answer_queue, answers) = channel();
        let started = std::thread::Builder::new()
            .name("suggestions".into())
            .spawn(move || {
                let agent = agent();
                while let Ok(mut job) = job_queue.recv() {
                    while let Ok(newer) = job_queue.try_recv() {
                        job = newer;
                    }
                    let (engine, query) = job;
                    let found = fetch(&agent, engine, &query).unwrap_or_default();
                    if answer_queue.send((query, found)).is_err() {
                        break;
                    }
                    wake();
                }
            });
        if let Err(error) = started {
            log::warn!("starting search suggestions: {error}");
        }
        Self { jobs, answers }
    }

    pub fn ask(&self, query: &str) {
        let _ = self
            .jobs
            .send((crate::address::search_engine(), query.to_owned()));
    }

    /// The newest answer, if one came.
    pub fn take(&self) -> Option<(String, Vec<String>)> {
        let mut last = None;
        while let Ok(answer) = self.answers.try_recv() {
            last = Some(answer);
        }
        last
    }
}

fn agent() -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    ureq::Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_global(Some(Duration::from_secs(3)))
        .build()
        .new_agent()
}

/// The engine's suggestion address for `query`. All three answer in the OpenSearch
/// shape: `["query", ["suggestion", ...]]`.
fn endpoint(engine: SearchEngine, query: &str) -> String {
    let base = match engine {
        SearchEngine::Google => "https://suggestqueries.google.com/complete/search?client=firefox",
        SearchEngine::Bing => "https://api.bing.com/osjson.aspx?form=OSDJAS",
        SearchEngine::DuckDuckGo => "https://duckduckgo.com/ac/?type=list",
    };
    let key = if engine == SearchEngine::Bing {
        "query"
    } else {
        "q"
    };
    let mut url = url::Url::parse(base).expect("suggestion URL is valid");
    url.query_pairs_mut().append_pair(key, query);
    url.into()
}

fn fetch(agent: &ureq::Agent, engine: SearchEngine, query: &str) -> Option<Vec<String>> {
    let text = agent
        .get(&endpoint(engine, query))
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(64 << 10)
        .read_to_string()
        .ok()?;
    parse(&text)
}

fn parse(text: &str) -> Option<Vec<String>> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let list = value.get(1)?.as_array()?;
    Some(
        list.iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .take(8)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_opensearch_answers() {
        assert_eq!(
            parse(r#"["rust",["rust lang","rust game"],[],{}]"#),
            Some(vec!["rust lang".to_owned(), "rust game".to_owned()])
        );
        assert_eq!(parse("not json"), None);
        assert!(endpoint(SearchEngine::Google, "a b&c").ends_with("q=a+b%26c"));
    }

    #[test]
    fn addresses_and_words_are_told_apart() {
        assert!(looks_like_address("youtube.com"));
        assert!(looks_like_address("https://x"));
        assert!(looks_like_address("localhost:8080"));
        assert!(!looks_like_address("rust lang"));
        assert!(!looks_like_address("rust"));
        assert!(!looks_like_address("end."));
    }

    #[test]
    fn rows_put_the_likely_answer_first_and_the_typed_search_last() {
        let marks = [crate::bookmarks::Bookmark {
            title: "Rust".into(),
            url: "https://rust-lang.org/".into(),
        }];
        let rows = build(
            "rust",
            None,
            &marks,
            &["rust lang".into(), "rust".into(), "rust game".into()],
        );
        let kinds: Vec<_> = rows.items.iter().map(|row| row.kind).collect();
        assert_eq!(kinds, ["search", "bookmark", "search", "typed"]);
        assert_eq!(rows.items[0].text, "rust lang");
        assert_eq!(rows.items[2].text, "rust game");
        assert_eq!(rows.items[3].text, "rust");
        assert!(rows.items[3].detail.ends_with(" Search"));
        // No engine answer yet: the typed search is still there, last.
        let kinds: Vec<_> = build("rust", None, &marks, &[])
            .items
            .iter()
            .map(|row| row.kind)
            .collect();
        assert_eq!(kinds, ["bookmark", "typed"]);
        // An address leads with the site; never more rows than fit.
        let many: Vec<String> = (0..20).map(|n| format!("rust {n}")).collect();
        let rows = build("rust", None, &marks, &many);
        assert!(rows.items.len() <= MAX_ROWS);
        assert_eq!(rows.items.last().map(|row| row.kind), Some("typed"));
        let rows = build("rust-lang.org", None, &marks, &[]);
        assert_eq!(rows.items[0].kind, "go");
        assert!(rows.items.iter().all(|row| row.kind != "typed"));
        assert!(build("  ", None, &marks, &[]).items.is_empty());
    }
}
