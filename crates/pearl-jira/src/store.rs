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
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Seek, SeekFrom, Write};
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
/// The claim is an advisory lock held by the open file, so the kernel drops it
/// when the holder exits however it exits, and a file left behind by a dead
/// process is simply taken again.
struct StateLock {
    /// Held open for as long as the claim lasts; dropping it releases the lock.
    _file: File,
}

fn acquire_lock(base: &Path) -> Result<StateLock> {
    let path = base.join("state.lock");
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("opening lock {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => {
            let _ = file.set_len(0);
            let _ = file.seek(SeekFrom::Start(0));
            let _ = writeln!(file, "{}", std::process::id());
            let _ = file.flush();
            Ok(StateLock { _file: file })
        }
        Err(TryLockError::WouldBlock) => {
            let who = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
                .map(|pid| format!(" (pid {pid})"))
                .unwrap_or_default();
            Err(anyhow!(
                "{} is in use by another pearl-jira{who}",
                base.display()
            ))
        }
        Err(TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("taking lock {}", path.display()))
        }
    }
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
