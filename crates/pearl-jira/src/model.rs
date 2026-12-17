//! The shapes the host works with: normalized Jira data, the model's two output
//! files, and the records the state store keeps.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Comment {
    pub id: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub updated: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Attachment {
    pub id: String,
    pub filename: String,
    pub mime: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct IssueLink {
    pub kind: String,
    pub key: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub status: String,
}

/// One Jira issue, normalized away from Jira's JSON so the evidence bundle,
/// the tests and the store all speak the same shape.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Issue {
    pub key: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub project: String,
    pub summary: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub issue_type: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub reporter: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub components: Vec<String>,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub updated: String,
    #[serde(default)]
    pub comments: Vec<Comment>,
    #[serde(default)]
    pub links: Vec<IssueLink>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct IssueSummary {
    pub key: String,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub updated: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub issue_type: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub reporter: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Transition {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub to_status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateCandidate {
    pub key: String,
    #[serde(default)]
    pub reason: String,
}

/// `result.json`: the judgment, separate from the actions it suggests.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisResult {
    pub classification: String,
    pub severity: String,
    #[serde(default)]
    pub priority_suggestion: Option<String>,
    #[serde(default)]
    pub component_suggestion: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub missing_info: Vec<String>,
    #[serde(default)]
    pub duplicate_candidates: Vec<DuplicateCandidate>,
    pub confidence: f64,
    #[serde(default)]
    pub reasoning: String,
}

/// A typed action. The host applies only these; nothing in free prose ever
/// reaches Jira.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    AddLabel { label: String },
    Comment { body: String },
    Transition { to_status: String },
}

impl Action {
    pub fn kind(&self) -> &'static str {
        match self {
            Action::AddLabel { .. } => "add_label",
            Action::Comment { .. } => "comment",
            Action::Transition { .. } => "transition",
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Action::AddLabel { label } => format!("add_label {label}"),
            Action::Comment { body } => {
                let first = body.lines().next().unwrap_or("").trim();
                format!("comment: {}", truncate(first, 60))
            }
            Action::Transition { to_status } => format!("transition -> {to_status}"),
        }
    }
}

/// The wire shape of one action in `proposal.json` (flat, with optional
/// fields for each kind).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposedAction {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub to_status: Option<String>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub confidence: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProposalFile {
    #[serde(default)]
    pub actions: Vec<ProposedAction>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    #[default]
    Pending,
    Approved,
    Rejected,
    Applied,
    Failed,
    Stale,
}

impl ProposalStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProposalStatus::Pending => "pending",
            ProposalStatus::Approved => "approved",
            ProposalStatus::Rejected => "rejected",
            ProposalStatus::Applied => "applied",
            ProposalStatus::Failed => "failed",
            ProposalStatus::Stale => "stale",
        }
    }

    pub fn parse(word: &str) -> Option<Self> {
        Some(match word.trim().to_ascii_lowercase().as_str() {
            "pending" => ProposalStatus::Pending,
            "approved" => ProposalStatus::Approved,
            "rejected" => ProposalStatus::Rejected,
            "applied" => ProposalStatus::Applied,
            "failed" => ProposalStatus::Failed,
            "stale" => ProposalStatus::Stale,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposalRecord {
    pub id: String,
    pub run_id: String,
    pub issue_key: String,
    /// The issue's `updated` at analysis time; a different one at apply time
    /// means a human (or another tool) moved the issue and the proposal is
    /// stale.
    pub issue_updated: String,
    pub action: Action,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub confidence: f64,
    pub risk: String,
    pub status: ProposalStatus,
    pub created_at: i64,
    #[serde(default)]
    pub decided_by: Option<String>,
    #[serde(default)]
    pub decided_at: Option<i64>,
    #[serde(default)]
    pub decision_note: Option<String>,
    #[serde(default)]
    pub result: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    Done,
    Invalid,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: String,
    pub issue_key: String,
    pub event_key: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub outcome: RunOutcome,
    #[serde(default)]
    pub error: Option<String>,
    pub model: String,
    #[serde(default)]
    pub answer: Option<String>,
    #[serde(default)]
    pub result: Option<AnalysisResult>,
    #[serde(default)]
    pub cost_up: u32,
    #[serde(default)]
    pub cost_down: u32,
    #[serde(default)]
    pub rounds: u32,
    #[serde(default)]
    pub ms: u64,
    pub dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventRecord {
    pub event_key: String,
    pub issue_key: String,
    pub updated: String,
    pub received_at: i64,
    /// `analyzed`, `filtered`, or `failed`.
    pub status: String,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct IssueState {
    #[serde(default)]
    pub last_event_key: Option<String>,
    #[serde(default)]
    pub last_updated: Option<String>,
    #[serde(default)]
    pub last_run_id: Option<String>,
    #[serde(default)]
    pub last_event_at: i64,
    /// The `updated` stamp of the newest issue version this host itself wrote.
    /// Sibling proposals from one analysis share an older stamp; without this
    /// the first write would make the rest look stale to the host itself.
    #[serde(default)]
    pub last_self_updated: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionRecord {
    pub proposal_id: String,
    pub issue_key: String,
    pub action: Action,
    pub applied_at: i64,
    pub ok: bool,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub before: Option<serde_json::Value>,
    #[serde(default)]
    pub after: Option<serde_json::Value>,
}

pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Local time to the minute, like PEARL's notices.
pub fn clock(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms)
        .ok()
        .map(|t| t.to_zoned_datetime(jiff::tz::TimeZone::system()))
        .map(|z| z.strftime("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| format!("{ms}ms"))
}
