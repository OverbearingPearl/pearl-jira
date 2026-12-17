//! File-backed state and an append-only audit log.
//!
//! One host process owns a home directory. State is a single JSON document
//! written atomically (temp file + rename); every mutation that matters to an
//! operator is also appended to `audit.jsonl`, which is never rewritten.

use crate::model::{ActionRecord, EventRecord, IssueState, ProposalRecord, RunRecord};
use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct State {
    #[serde(default)]
    pub events: BTreeMap<String, EventRecord>,
    #[serde(default)]
    pub issues: BTreeMap<String, IssueState>,
    #[serde(default)]
    pub runs: BTreeMap<String, RunRecord>,
    #[serde(default)]
    pub proposals: BTreeMap<String, ProposalRecord>,
    #[serde(default)]
    pub actions: Vec<ActionRecord>,
    #[serde(default)]
    pub last_poll_at: Option<i64>,
}

/// An exclusive claim on one home directory, taken beside `state.json`.
/// A second host on the same home refuses instead of overwriting the first.
struct StateLock {
    path: PathBuf,
}

impl Drop for StateLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .status()
            .map(|status| status.success())
            .unwrap_or(true)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

fn acquire_lock(base: &Path) -> Result<StateLock> {
    let path = base.join("state.lock");
    for attempt in 0..2 {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                let _ = writeln!(file, "{}", std::process::id());
                return Ok(StateLock { path });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let holder = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| text.trim().parse::<u32>().ok());
                let alive = holder.map(process_alive).unwrap_or(true);
                if !alive && attempt == 0 {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                let who = holder
                    .map(|pid| format!(" (pid {pid})"))
                    .unwrap_or_default();
                return Err(anyhow!(
                    "{} is in use by another pearl-jira{who}; remove {} if that process is gone",
                    base.display(),
                    path.display()
                ));
            }
            Err(e) => {
                return Err(e).with_context(|| format!("taking lock {}", path.display()));
            }
        }
    }
    Err(anyhow!(
        "could not take the state lock in {}",
        base.display()
    ))
}

pub struct Store {
    base: PathBuf,
    pub state: State,
    _lock: StateLock,
}

impl Store {
    pub fn open(base: impl AsRef<Path>) -> Result<Self> {
        let base = base.as_ref().to_path_buf();
        std::fs::create_dir_all(&base)
            .with_context(|| format!("creating host home {}", base.display()))?;
        let lock = acquire_lock(&base)?;
        let path = base.join("state.json");
        let state = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("parsing state {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e).with_context(|| format!("reading state {}", path.display())),
        };
        Ok(Self {
            base,
            state,
            _lock: lock,
        })
    }

    pub fn base(&self) -> &Path {
        &self.base
    }

    pub fn runs_dir(&self) -> PathBuf {
        self.base.join("runs")
    }

    pub fn save(&self) -> Result<()> {
        let path = self.base.join("state.json");
        let tmp = self.base.join("state.json.tmp");
        let text = serde_json::to_string_pretty(&self.state)?;
        std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, &path).with_context(|| format!("replacing {}", path.display()))?;
        Ok(())
    }

    pub fn audit(&self, kind: &str, detail: Value) -> Result<()> {
        let line = serde_json::json!({
            "ts": crate::model::now_ms(),
            "kind": kind,
            "detail": detail,
        });
        let path = self.base.join("audit.jsonl");
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        writeln!(file, "{}", serde_json::to_string(&line)?)?;
        Ok(())
    }

    pub fn has_event(&self, event_key: &str) -> bool {
        self.state.events.contains_key(event_key)
    }
}
