//! Bank mode's activity log: one line per event (Bank opened or closed, unlock, each page
//! opened or stopped, the clipboard cleared), kept in the browser's data folder under
//! `Logs\bank-activity.log`.
//!
//! Each line is `<signature> <json>`. The signature is Ed25519 over the JSON bytes, and the
//! JSON carries the previous line's signature (`prev`) and a running number (`seq`), so
//! editing, removing or reordering a line breaks the chain. The signing key is made on
//! first use and kept in `Logs\bank-log.key`, sealed with Windows DPAPI so only this
//! Windows user on this PC can unseal it (elsewhere it is a plain file for now); the public
//! key is in `Logs\bank-log.pub` for whoever checks the log (`browser --verify-log`, and
//! later the admin server).
//!
//! Only hosts are logged, never full addresses, so tokens in links never land on disk.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde_json::{Map, Value};

const LOG_FILE: &str = "bank-activity.log";
const KEY_FILE: &str = "bank-log.key";
const PUBLIC_KEY_FILE: &str = "bank-log.pub";

/// Where the log and its keys live.
pub fn log_dir() -> PathBuf {
    platform::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Logs")
}

pub struct ActivityLog {
    key: SigningKey,
    file: File,
    seq: u64,
    prev: String,
}

impl ActivityLog {
    /// Opens the log in `dir`, carrying on its chain, or starts one. `opening` is recorded
    /// as the first event of this run.
    pub fn open(dir: &Path, opening: &[(&str, &str)]) -> Result<ActivityLog> {
        std::fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
        let path = dir.join(LOG_FILE);
        let (key, new_key) = load_key(dir)?;
        if new_key && path.exists() {
            // The old log was signed with a key that's gone; keep it, start a new chain.
            let old = dir.join(format!("bank-activity.{}.log", unix_millis()));
            std::fs::rename(&path, &old).context("setting the old log aside")?;
            log::warn!(
                "Bank activity log: new signing key; the old log is now {}",
                old.display()
            );
        }
        let (seq, prev) = last_entry(&path).unwrap_or((0, String::new()));
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        let mut log = ActivityLog {
            key,
            file,
            seq,
            prev,
        };
        let public = hex(log.key.verifying_key().as_bytes());
        let mut details = vec![("key", public.as_str())];
        details.extend_from_slice(opening);
        log.record("log_opened", &details)?;
        Ok(log)
    }

    /// Appends one signed event.
    pub fn record(&mut self, event: &str, details: &[(&str, &str)]) -> Result<()> {
        let mut entry = Map::new();
        for (name, value) in details {
            entry.insert((*name).to_owned(), Value::from(*value));
        }
        self.seq += 1;
        entry.insert("seq".into(), Value::from(self.seq));
        entry.insert("time".into(), Value::from(utc_now()));
        entry.insert("event".into(), Value::from(event));
        entry.insert("prev".into(), Value::from(self.prev.clone()));
        let json = serde_json::to_string(&entry)?;
        let signature = hex(&self.key.sign(json.as_bytes()).to_bytes());
        writeln!(self.file, "{signature} {json}")?;
        self.file.flush()?;
        self.prev = signature;
        Ok(())
    }
}

/// Checks a log against a public key. Returns how many lines are good, or which line is
/// first wrong and why.
pub fn verify(log: &Path, public_key: &Path) -> Result<usize> {
    let key_hex = std::fs::read_to_string(public_key)
        .with_context(|| format!("reading {}", public_key.display()))?;
    let key_bytes: [u8; 32] = unhex(key_hex.trim())
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| anyhow!("{} isn't a public key", public_key.display()))?;
    let key = VerifyingKey::from_bytes(&key_bytes).map_err(|e| anyhow!("public key: {e}"))?;
    let file = File::open(log).with_context(|| format!("reading {}", log.display()))?;
    let mut prev = String::new();
    let mut seq = None;
    let mut count = 0;
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let number = index + 1;
        let line = line?;
        let (signature, json) = line
            .split_once(' ')
            .ok_or_else(|| anyhow!("line {number} has no signature"))?;
        let signature: [u8; 64] = unhex(signature)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| anyhow!("line {number}: the signature is damaged"))?;
        if key
            .verify(json.as_bytes(), &Signature::from_bytes(&signature))
            .is_err()
        {
            bail!("line {number}: the signature doesn't match (edited, or signed by another key)");
        }
        let entry: Value = serde_json::from_str(json)?;
        if entry["prev"].as_str() != Some(prev.as_str()) {
            bail!("line {number}: a line before it is missing or out of order");
        }
        let this_seq = entry["seq"].as_u64();
        if let (Some(last), Some(this)) = (seq, this_seq)
            && this != last + 1
        {
            bail!("line {number}: a line before it is missing");
        }
        seq = this_seq;
        prev = hex(&signature);
        count += 1;
    }
    Ok(count)
}

/// The default log and key, for `--verify-log` with no path.
pub fn default_paths() -> (PathBuf, PathBuf) {
    let dir = log_dir();
    (dir.join(LOG_FILE), dir.join(PUBLIC_KEY_FILE))
}

/// The public key file beside a log.
pub fn public_key_beside(log: &Path) -> PathBuf {
    log.parent().unwrap_or(Path::new(".")).join(PUBLIC_KEY_FILE)
}

/// Loads the signing key, or makes one. Returns whether it is new.
fn load_key(dir: &Path) -> Result<(SigningKey, bool)> {
    let path = dir.join(KEY_FILE);
    if let Ok(sealed) = std::fs::read(&path) {
        let secret = platform::unseal_secret(&sealed)
            .and_then(|bytes| <[u8; 32]>::try_from(bytes.as_slice()).ok());
        match secret {
            Some(secret) => return Ok((SigningKey::from_bytes(&secret), false)),
            None => log::warn!("Bank activity log: the signing key can't be unsealed here"),
        }
    }
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).map_err(|e| anyhow!("making a signing key: {e}"))?;
    let key = SigningKey::from_bytes(&secret);
    let sealed = platform::seal_secret(&secret).ok_or_else(|| anyhow!("sealing the key"))?;
    secret.fill(0);
    std::fs::write(&path, sealed).context("saving the signing key")?;
    std::fs::write(
        dir.join(PUBLIC_KEY_FILE),
        hex(key.verifying_key().as_bytes()),
    )
    .context("saving the public key")?;
    Ok((key, true))
}

/// The last line's number and signature, to carry the chain on.
fn last_entry(path: &Path) -> Option<(u64, String)> {
    let file = File::open(path).ok()?;
    let last = BufReader::new(file).lines().map_while(Result::ok).last()?;
    let (signature, json) = last.split_once(' ')?;
    let entry: Value = serde_json::from_str(json).ok()?;
    Some((entry["seq"].as_u64()?, signature.to_owned()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Now in UTC, like `2026-12-17T14:05:09.123Z`.
fn utc_now() -> String {
    utc_string(unix_millis())
}

fn utc_string(millis: u128) -> String {
    let secs = (millis / 1000) as i64;
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60,
        millis % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_times_read_right() {
        assert_eq!(utc_string(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(utc_string(1_797_516_309_123), "2026-12-17T14:05:09.123Z");
        assert_eq!(utc_string(951_782_400_000), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn the_log_chain_catches_edits_and_gaps() {
        let dir = std::env::temp_dir().join(format!("activity-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        {
            let mut log = ActivityLog::open(&dir, &[("policy", "none")]).unwrap();
            log.record("bank_opened", &[]).unwrap();
            log.record("page_opened", &[("host", "www.kotak.com")])
                .unwrap();
        }
        {
            // A second run carries the same chain on.
            let mut log = ActivityLog::open(&dir, &[]).unwrap();
            log.record("bank_closed", &[]).unwrap();
        }
        let path = dir.join(LOG_FILE);
        let public = dir.join(PUBLIC_KEY_FILE);
        assert_eq!(verify(&path, &public).unwrap(), 5);

        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("www.kotak.com", "www.evil.com")).unwrap();
        assert!(verify(&path, &public).is_err());

        let lines: Vec<&str> = text.lines().collect();
        let without_one = [lines[0], lines[1], lines[3], lines[4]].join("\n") + "\n";
        std::fs::write(&path, without_one).unwrap();
        assert!(verify(&path, &public).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
