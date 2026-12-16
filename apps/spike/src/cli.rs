//! Command-line parsing. Kept by hand so the spike has no extra dependencies.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use engine_api::{EngineKind, Url};

/// Ten different sites, so WebView2 gets one renderer per site as it would in real use.
pub const DEFAULT_MEMORY_URLS: [&str; 10] = [
    "https://en.wikipedia.org/wiki/Rust_(programming_language)",
    "https://www.rust-lang.org/",
    "https://servo.org/",
    "https://developer.mozilla.org/en-US/",
    "https://news.ycombinator.com/",
    "https://github.com/servo/servo",
    "https://docs.rs/",
    "https://www.bbc.com/news",
    "https://lite.cnn.com/",
    "https://example.com/",
];

pub const USAGE: &str = "\
spike: step 1 of the Rust browser

USAGE:
  spike [side-by-side] [--left URL] [--right URL]
      Servo on the left, the system webview on the right.
      Keys (click the Servo side first): F1 swap sides, F2 overlap the views,
      F3 print memory, F4 reload both, Esc quit.

  spike memory --engine servo|system [--tabs N] [--url URL] [--settle SECS]
               [--load-timeout SECS]
      Open N tabs (default 10), close all but one, and measure memory before,
      during and after. Writes spike-results/memory-<engine>-<time>.json.

  spike sites [--file PATH] [--timeout SECS] [--no-screenshots]
      Load each site in sites/sites.txt in Servo and record how it went.
      Writes spike-results/sites-<time>.json and .csv, plus screenshots.
";

#[derive(Debug, Clone)]
pub enum Command {
    SideBySide { left: Url, right: Url },
    Memory(MemoryOptions),
    Sites(SitesOptions),
}

#[derive(Debug, Clone)]
pub struct MemoryOptions {
    pub engine: EngineKind,
    pub urls: Vec<Url>,
    pub settle: Duration,
    pub load_timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct SitesOptions {
    pub file: PathBuf,
    pub timeout: Duration,
    pub screenshots: bool,
}

fn url(text: &str) -> Result<Url> {
    Url::parse(text).with_context(|| format!("`{text}` is not a valid URL"))
}

fn secs(text: &str) -> Result<Duration> {
    let value: f64 = text
        .parse()
        .with_context(|| format!("`{text}` is not a number"))?;
    Ok(Duration::from_secs_f64(value))
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Command> {
    let mut args: Vec<String> = args.into_iter().collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        std::process::exit(0);
    }
    let command = if args.first().is_some_and(|a| !a.starts_with("--")) {
        args.remove(0)
    } else {
        "side-by-side".to_owned()
    };

    let mut flags = args.into_iter();
    let mut next = |flag: &str| -> Result<String> {
        flags
            .next()
            .with_context(|| format!("{flag} needs a value"))
    };

    // Parse flags in a loop that knows the command, so unknown flags are reported.
    let mut values: Vec<(String, Option<String>)> = Vec::new();
    loop {
        let Ok(flag) = next("") else { break };
        if flag == "--no-screenshots" {
            values.push((flag, None));
        } else if flag.starts_with("--") {
            let value = next(&flag)?;
            values.push((flag, Some(value)));
        } else {
            bail!("unexpected argument `{flag}`\n\n{USAGE}");
        }
    }
    let get = |name: &str| -> Option<&str> {
        values
            .iter()
            .rev()
            .find(|(flag, _)| flag == name)
            .and_then(|(_, value)| value.as_deref())
    };
    let known = |allowed: &[&str]| -> Result<()> {
        for (flag, _) in &values {
            if !allowed.contains(&flag.as_str()) {
                bail!("`{flag}` doesn't apply to `{command}`\n\n{USAGE}");
            }
        }
        Ok(())
    };

    match command.as_str() {
        "side-by-side" => {
            known(&["--left", "--right"])?;
            Ok(Command::SideBySide {
                left: url(get("--left").unwrap_or("https://servo.org/"))?,
                right: url(get("--right").unwrap_or("https://servo.org/"))?,
            })
        }
        "memory" => {
            known(&["--engine", "--tabs", "--url", "--settle", "--load-timeout"])?;
            let engine = get("--engine")
                .context("memory needs --engine servo or --engine system")?
                .parse::<EngineKind>()
                .map_err(anyhow::Error::msg)?;
            let tabs: usize = get("--tabs").unwrap_or("10").parse().context("--tabs")?;
            if tabs < 2 {
                bail!("--tabs must be at least 2");
            }
            let urls = match get("--url") {
                Some(one) => vec![url(one)?; tabs],
                None => DEFAULT_MEMORY_URLS
                    .iter()
                    .cycle()
                    .take(tabs)
                    .map(|u| url(u))
                    .collect::<Result<_>>()?,
            };
            Ok(Command::Memory(MemoryOptions {
                engine,
                urls,
                settle: secs(get("--settle").unwrap_or("10"))?,
                load_timeout: secs(get("--load-timeout").unwrap_or("30"))?,
            }))
        }
        "sites" => {
            known(&["--file", "--timeout", "--no-screenshots"])?;
            Ok(Command::Sites(SitesOptions {
                file: PathBuf::from(get("--file").unwrap_or("sites/sites.txt")),
                timeout: secs(get("--timeout").unwrap_or("30"))?,
                screenshots: !values.iter().any(|(f, _)| f == "--no-screenshots"),
            }))
        }
        other => bail!("unknown command `{other}`\n\n{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn no_arguments_means_side_by_side() {
        assert!(matches!(
            parse(args(&[])).unwrap(),
            Command::SideBySide { .. }
        ));
    }

    #[test]
    fn memory_uses_ten_different_sites_by_default() {
        let Command::Memory(options) = parse(args(&["memory", "--engine", "webview2"])).unwrap()
        else {
            panic!("expected memory");
        };
        assert_eq!(options.engine, EngineKind::System);
        assert_eq!(options.urls.len(), 10);
        assert_ne!(options.urls[0], options.urls[1]);
    }

    #[test]
    fn memory_with_one_url_repeats_it() {
        let Command::Memory(options) = parse(args(&[
            "memory",
            "--engine",
            "servo",
            "--tabs",
            "3",
            "--url",
            "https://example.com/",
        ]))
        .unwrap() else {
            panic!("expected memory");
        };
        assert_eq!(options.urls.len(), 3);
        assert!(
            options
                .urls
                .iter()
                .all(|u| u.as_str() == "https://example.com/")
        );
    }

    #[test]
    fn flags_from_another_command_are_rejected() {
        assert!(parse(args(&["sites", "--engine", "servo"])).is_err());
        assert!(parse(args(&["memory"])).is_err());
    }
}
