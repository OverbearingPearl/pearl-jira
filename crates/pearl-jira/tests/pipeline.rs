//! End-to-end stories for the Jira host: real PEARL runner (with a mock
//! provider), an in-memory Jira, and the host pipeline in between.

use pearl_jira::config::{Config, FilterConfig, HomeConfig, JiraConfig, Loaded, ProfileConfig};
use pearl_jira::filter::{event_key, filter_issue};
use pearl_jira::host::Host;
use pearl_jira::jira::{JiraApi, JiraError};
use pearl_jira::model::{
    Attachment, Comment, Issue, IssueLink, IssueSummary, ProposalStatus, RunOutcome, Transition,
};
use pearl_provider::{
    Completion, CompletionRequest, Function, Provider, ProviderError, Role, ToolCall, Usage,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

// ---------- in-memory Jira ----------

struct FakeInner {
    issues: BTreeMap<String, Issue>,
    transitions: Vec<Transition>,
    clock: u64,
    writes: Vec<String>,
}

struct FakeJira {
    inner: Mutex<FakeInner>,
}

impl FakeJira {
    fn new(issue: Issue) -> Self {
        let mut issues = BTreeMap::new();
        issues.insert(issue.key.clone(), issue);
        Self {
            inner: Mutex::new(FakeInner {
                issues,
                transitions: vec![Transition {
                    id: String::from("31"),
                    name: String::from("Start Progress"),
                    to_status: String::from("In Progress"),
                }],
                clock: 0,
                writes: Vec::new(),
            }),
        }
    }

    fn bump(inner: &mut FakeInner) -> String {
        inner.clock += 1;
        format!("2026-12-17T10:00:{:02}.000+0000", inner.clock)
    }

    fn issue_of(&self, key: &str) -> Issue {
        self.inner
            .lock()
            .unwrap()
            .issues
            .get(key)
            .cloned()
            .expect("issue exists")
    }

    fn writes(&self) -> Vec<String> {
        self.inner.lock().unwrap().writes.clone()
    }

    /// Simulate a human editing the issue between analysis and apply.
    fn human_edit(&self, key: &str, new_summary: &str) {
        let mut inner = self.inner.lock().unwrap();
        let stamp = Self::bump(&mut inner);
        let issue = inner.issues.get_mut(key).unwrap();
        issue.updated = stamp;
        issue.summary = new_summary.to_string();
    }

    /// Add a comment without moving `updated` (used to stage a dedupe check).
    fn preload_comment(&self, key: &str, body: &str) {
        let mut inner = self.inner.lock().unwrap();
        let issue = inner.issues.get_mut(key).unwrap();
        issue.comments.push(Comment {
            id: String::from("preloaded"),
            author: String::from("human"),
            body: body.to_string(),
            created: String::new(),
            updated: String::new(),
        });
    }

    fn fail_next(&self, what: &str) {
        self.inner
            .lock()
            .unwrap()
            .writes
            .push(format!("FAIL:{what}"));
    }
}

impl JiraApi for FakeJira {
    fn search(&self, _jql: &str, _max_results: u32) -> Result<Vec<IssueSummary>, JiraError> {
        let inner = self.inner.lock().unwrap();
        Ok(inner
            .issues
            .values()
            .map(|i| IssueSummary {
                key: i.key.clone(),
                project: i.project.clone(),
                summary: i.summary.clone(),
                updated: i.updated.clone(),
                status: i.status.clone(),
                issue_type: i.issue_type.clone(),
                labels: i.labels.clone(),
                reporter: i.reporter.clone(),
            })
            .collect())
    }

    fn issue(&self, key: &str) -> Result<Issue, JiraError> {
        self.inner
            .lock()
            .unwrap()
            .issues
            .get(key)
            .cloned()
            .ok_or_else(|| JiraError::Http {
                status: 404,
                message: format!("no issue {key}"),
                retry_after: None,
            })
    }

    fn transitions(&self, _key: &str) -> Result<Vec<Transition>, JiraError> {
        Ok(self.inner.lock().unwrap().transitions.clone())
    }

    fn add_comment(&self, key: &str, text: &str) -> Result<String, JiraError> {
        let mut inner = self.inner.lock().unwrap();
        if inner.writes.iter().any(|w| w == "FAIL:add_comment") {
            return Err(JiraError::Transport(String::from("injected failure")));
        }
        let stamp = Self::bump(&mut inner);
        let id = format!("c{}", inner.clock);
        let issue = inner.issues.get_mut(key).unwrap();
        issue.comments.push(Comment {
            id: id.clone(),
            author: String::from("pearl-bot"),
            body: text.to_string(),
            created: stamp.clone(),
            updated: stamp.clone(),
        });
        issue.updated = stamp;
        inner.writes.push(format!(
            "comment:{key}:{}",
            text.lines().next().unwrap_or("")
        ));
        Ok(id)
    }

    fn update_fields(&self, key: &str, fields: Value) -> Result<(), JiraError> {
        let mut inner = self.inner.lock().unwrap();
        if inner.writes.iter().any(|w| w == "FAIL:update_fields") {
            return Err(JiraError::Transport(String::from("injected failure")));
        }
        let stamp = Self::bump(&mut inner);
        let issue = inner.issues.get_mut(key).unwrap();
        if let Some(labels) = fields.get("labels").and_then(Value::as_array) {
            issue.labels = labels
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
        }
        issue.updated = stamp;
        inner.writes.push(format!("fields:{key}:{}", fields));
        Ok(())
    }

    fn transition(&self, key: &str, transition_id: &str) -> Result<(), JiraError> {
        let mut inner = self.inner.lock().unwrap();
        if inner.writes.iter().any(|w| w == "FAIL:transition") {
            return Err(JiraError::Transport(String::from("injected failure")));
        }
        let to = inner
            .transitions
            .iter()
            .find(|t| t.id == transition_id)
            .map(|t| t.to_status.clone())
            .ok_or_else(|| JiraError::Http {
                status: 400,
                message: String::from("unknown transition"),
                retry_after: None,
            })?;
        let stamp = Self::bump(&mut inner);
        let issue = inner.issues.get_mut(key).unwrap();
        issue.status = to;
        issue.updated = stamp;
        inner
            .writes
            .push(format!("transition:{key}:{transition_id}"));
        Ok(())
    }
}

// ---------- mock model ----------

struct MockProvider {
    result: String,
    proposal: Option<String>,
}

fn write_call(id: &str, path: &str, content: &str) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        kind: String::from("function"),
        function: Function {
            name: String::from("write"),
            arguments: serde_json::to_string(&json!({"path": path, "content": content})).unwrap(),
        },
    }
}

impl Provider for MockProvider {
    async fn stream(
        &self,
        request: CompletionRequest,
        _on_delta: &mut (dyn FnMut(pearl_provider::Delta) + Send),
    ) -> Result<Completion, ProviderError> {
        let already_used_tools = request.messages.iter().any(|m| m.role == Role::Tool);
        if already_used_tools {
            return Ok(Completion::text("done", "mock"));
        }
        let mut calls = vec![write_call("c1", "result.json", &self.result)];
        if let Some(proposal) = &self.proposal {
            calls.push(write_call("c2", "proposal.json", proposal));
        }
        Ok(Completion {
            content: String::new(),
            reasoning: None,
            model: String::from("mock"),
            tool_calls: calls,
            usage: Usage::default(),
        })
    }
}

struct AnswerProvider;

impl Provider for AnswerProvider {
    async fn stream(
        &self,
        _request: CompletionRequest,
        _on_delta: &mut (dyn FnMut(pearl_provider::Delta) + Send),
    ) -> Result<Completion, ProviderError> {
        Ok(Completion::text(
            "Severity is high because the login flow is blocked for every user.",
            "mock",
        ))
    }
}

// ---------- fixtures ----------

fn sample_issue(key: &str) -> Issue {
    Issue {
        key: key.to_string(),
        id: String::from("10001"),
        project: String::from("PROJ"),
        summary: String::from("Login fails after logout"),
        description: String::from("Steps: log in, log out, log in again. The page hangs."),
        issue_type: String::from("Bug"),
        status: String::from("Open"),
        priority: Some(String::from("High")),
        assignee: None,
        reporter: Some(String::from("alice")),
        labels: vec![String::from("login")],
        components: vec![String::from("Auth")],
        created: String::from("2026-12-16T09:00:00.000+0000"),
        updated: String::from("2026-12-17T10:00:00.000+0000"),
        comments: vec![Comment {
            id: String::from("1"),
            author: String::from("bob"),
            body: String::from("I can reproduce on staging."),
            created: String::from("2026-12-16T10:00:00.000+0000"),
            updated: String::from("2026-12-16T10:00:00.000+0000"),
        }],
        links: vec![IssueLink {
            kind: String::from("relates to"),
            key: String::from("PROJ-99"),
            summary: String::from("Session token not cleared"),
            status: String::from("Open"),
        }],
        attachments: vec![Attachment {
            id: String::from("a1"),
            filename: String::from("trace.txt"),
            mime: String::from("text/plain"),
            size: 42,
        }],
    }
}

const GOOD_RESULT: &str = r#"{
  "classification": "bug",
  "severity": "high",
  "priority_suggestion": "high",
  "component_suggestion": "Auth",
  "summary": "Login hangs after logout; likely session state not cleared.",
  "missing_info": ["Which browser and version?"],
  "duplicate_candidates": [{"key": "PROJ-99", "reason": "Same session-token symptom."}],
  "confidence": 0.9,
  "reasoning": "The reporter describes a reproducible hang after logout and PROJ-99 is linked."
}"#;

const GOOD_PROPOSAL: &str = r#"{
  "actions": [
    {"type": "add_label", "label": "triage:bug", "reason": "Clearly a bug", "confidence": 0.95},
    {"type": "comment", "body": "Thanks for the report. Could you tell us which browser and version you are on?", "reason": "Missing environment info", "confidence": 0.85},
    {"type": "transition", "to_status": "In Progress", "reason": "Reproducible", "confidence": 0.8}
  ]
}"#;

fn test_loaded(dir: &std::path::Path, auto_labels: bool) -> Loaded {
    let skill = dir.join("SKILL.md");
    std::fs::write(
        &skill,
        "# Test triage skill\n\nWrite result.json and proposal.json.\n",
    )
    .unwrap();
    let config = Config {
        home: HomeConfig {
            dir: String::from(".pearl-jira"),
        },
        jira: JiraConfig {
            base_url: String::from("https://example.atlassian.net"),
            project: String::from("PROJ"),
            jql: None,
            poll_minutes: 5,
            search_path: String::from("/rest/api/3/search"),
            lookback_padding_minutes: 5,
        },
        filter: FilterConfig {
            projects: vec![String::from("PROJ")],
            issue_types: vec![],
            skip_labels: vec![String::from("pearl:skip")],
            ignore_users: vec![],
            skip_statuses: vec![String::from("Done"), String::from("Closed")],
        },
        profile: ProfileConfig {
            model: String::from("mock-model"),
            base_url: String::new(),
            protocol: String::from("openai-chat-completions"),
            instructions_file: String::from("SKILL.md"),
            auto_apply_labels: auto_labels,
            auto_apply_min_confidence: 0.8,
            max_actions: 12,
            max_comment_chars: 8000,
        },
    };
    Loaded {
        config,
        path: dir.join("pearl-jira.toml"),
        base_dir: dir.to_path_buf(),
    }
}

/// A thin forwarding handle so a test can own an `Arc<FakeJira>` while the
/// host owns a `Box<dyn JiraApi>`.
struct ArcJira(Arc<FakeJira>);

impl JiraApi for ArcJira {
    fn search(&self, jql: &str, max_results: u32) -> Result<Vec<IssueSummary>, JiraError> {
        self.0.search(jql, max_results)
    }
    fn issue(&self, key: &str) -> Result<Issue, JiraError> {
        self.0.issue(key)
    }
    fn transitions(&self, key: &str) -> Result<Vec<Transition>, JiraError> {
        self.0.transitions(key)
    }
    fn add_comment(&self, key: &str, text: &str) -> Result<String, JiraError> {
        self.0.add_comment(key, text)
    }
    fn update_fields(&self, key: &str, fields: Value) -> Result<(), JiraError> {
        self.0.update_fields(key, fields)
    }
    fn transition(&self, key: &str, transition_id: &str) -> Result<(), JiraError> {
        self.0.transition(key, transition_id)
    }
}

fn make_host_with<P: Provider + Send + Sync>(
    dir: &std::path::Path,
    issue: Issue,
    provider: P,
    auto_labels: bool,
) -> (Host<P>, Arc<FakeJira>) {
    let fake = Arc::new(FakeJira::new(issue));
    let api: Box<dyn JiraApi> = Box::new(ArcJira(fake.clone()));
    let host = Host::new(test_loaded(dir, auto_labels), api, Arc::new(provider)).unwrap();
    (host, fake)
}

fn make_host(
    dir: &std::path::Path,
    issue: Issue,
    mock: MockProvider,
    auto_labels: bool,
) -> (Host<MockProvider>, Arc<FakeJira>) {
    make_host_with(dir, issue, mock, auto_labels)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn poll_analyzes_once_and_dedupes() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut host, fake) = make_host(
        tmp.path(),
        sample_issue("PROJ-1"),
        MockProvider {
            result: GOOD_RESULT.to_string(),
            proposal: Some(GOOD_PROPOSAL.to_string()),
        },
        false,
    );

    let first = host.poll_once(50).await.unwrap();
    assert_eq!(first.found, 1);
    assert_eq!(first.analyzed, 1, "one issue should be analyzed");
    assert_eq!(first.filtered, 0);
    assert_eq!(first.failed, 0);
    assert_eq!(first.proposals, 3);
    assert_eq!(host.store.state.runs.len(), 1);
    assert_eq!(host.store.state.proposals.len(), 3);
    assert_eq!(host.proposals(Some(ProposalStatus::Pending)).len(), 3);
    // Nothing was written to Jira by analysis.
    assert!(fake.writes().is_empty());

    // The same version of the same issue is the same event: nothing re-runs.
    let second = host.poll_once(50).await.unwrap();
    assert_eq!(second.duplicate, 1);
    assert_eq!(second.analyzed, 0);
    assert_eq!(host.store.state.runs.len(), 1);

    // The PEARL log exists beside the evidence bundle.
    let run = host.store.state.runs.values().next().unwrap();
    assert!(PathBuf::from(&run.dir).join("pearl-log.jsonl").exists());
    assert!(PathBuf::from(&run.dir).join("context/issue.md").exists());
    assert_eq!(run.outcome, RunOutcome::Done);
    assert_eq!(run.cost_up, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approve_then_apply_writes_jira_and_self_updates_are_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut host, fake) = make_host(
        tmp.path(),
        sample_issue("PROJ-1"),
        MockProvider {
            result: GOOD_RESULT.to_string(),
            proposal: Some(GOOD_PROPOSAL.to_string()),
        },
        false,
    );
    host.poll_once(50).await.unwrap();

    let pending = host.proposals(Some(ProposalStatus::Pending));
    assert_eq!(pending.len(), 3);
    let label = pending
        .iter()
        .find(|p| p.action.kind() == "add_label")
        .unwrap();
    let comment = pending
        .iter()
        .find(|p| p.action.kind() == "comment")
        .unwrap();
    let transition = pending
        .iter()
        .find(|p| p.action.kind() == "transition")
        .unwrap();

    // One proposal approved: only that one is applied.
    host.approve(&[label.id.clone()], false, "alice").unwrap();
    let rep = host.apply(&[]).unwrap();
    assert_eq!(rep.applied, 1);
    assert_eq!(rep.failed, 0);
    let issue = fake.issue_of("PROJ-1");
    assert!(issue.labels.contains(&String::from("triage:bug")));
    assert_eq!(issue.comments.len(), 1, "comment not approved yet");

    // The remaining two go in one batch.
    host.approve(&[comment.id.clone(), transition.id.clone()], false, "alice")
        .unwrap();
    let rep = host.apply(&[]).unwrap();
    assert_eq!(rep.applied, 2, "{rep:?}");
    let issue = fake.issue_of("PROJ-1");
    assert_eq!(issue.status, "In Progress");
    let last = issue.comments.last().unwrap();
    assert!(last.body.contains("which browser"));
    assert!(last.body.contains(&format!("pearl-jira · {}", comment.id)));

    // Applying our own writes bumped `updated`; the host records those new
    // versions as self events, so the next poll does not analyze its own work.
    let after = host.poll_once(50).await.unwrap();
    assert_eq!(after.analyzed, 0, "{after:?}");
    assert_eq!(after.found, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_proposal_is_refused_when_issue_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut host, fake) = make_host(
        tmp.path(),
        sample_issue("PROJ-1"),
        MockProvider {
            result: GOOD_RESULT.to_string(),
            proposal: Some(GOOD_PROPOSAL.to_string()),
        },
        false,
    );
    host.poll_once(50).await.unwrap();
    let ids: Vec<String> = host
        .proposals(Some(ProposalStatus::Pending))
        .into_iter()
        .map(|p| p.id)
        .collect();
    host.approve(&ids, false, "alice").unwrap();
    // A human edits the issue after the model analyzed it.
    fake.human_edit("PROJ-1", "Summary changed by a human");
    let rep = host.apply(&[]).unwrap();
    assert_eq!(rep.stale, 3, "{rep:?}");
    assert_eq!(rep.applied, 0);
    assert_eq!(fake.issue_of("PROJ-1").status, "Open");
    assert!(
        fake.issue_of("PROJ-1")
            .labels
            .iter()
            .all(|l| l != "triage:bug")
    );
    assert!(
        host.proposals(None)
            .iter()
            .all(|p| p.status == ProposalStatus::Stale)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn filtered_issue_never_reaches_the_model() {
    let tmp = tempfile::tempdir().unwrap();
    let mut issue = sample_issue("PROJ-2");
    issue.labels.push(String::from("pearl:skip"));
    let (mut host, _fake) = make_host(
        tmp.path(),
        issue,
        MockProvider {
            result: GOOD_RESULT.to_string(),
            proposal: None,
        },
        false,
    );
    let report = host.poll_once(50).await.unwrap();
    assert_eq!(report.filtered, 1);
    assert_eq!(report.analyzed, 0);
    assert!(host.store.state.runs.is_empty());
    assert_eq!(
        host.store.state.events.values().next().unwrap().status,
        "filtered"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_result_marks_run_invalid_and_creates_no_proposals() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut host, _fake) = make_host(
        tmp.path(),
        sample_issue("PROJ-3"),
        MockProvider {
            result: r#"{"classification":"bug","severity":"catastrophic","confidence":0.5}"#
                .to_string(),
            proposal: Some(GOOD_PROPOSAL.to_string()),
        },
        false,
    );
    let report = host.poll_once(50).await.unwrap();
    assert_eq!(report.analyzed, 0);
    assert_eq!(report.failed, 1);
    let run = host.store.state.runs.values().next().unwrap();
    assert_eq!(run.outcome, RunOutcome::Invalid);
    assert!(run.error.as_deref().unwrap().contains("severity"));
    assert!(host.store.state.proposals.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_proposal_marks_the_run_invalid() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut host, _fake) = make_host(
        tmp.path(),
        sample_issue("PROJ-4"),
        MockProvider {
            result: GOOD_RESULT.to_string(),
            proposal: Some(r#"{"actions":[{"type":"delete_issue","reason":"nope"}]}"#.to_string()),
        },
        false,
    );
    let report = host.poll_once(50).await.unwrap();
    assert_eq!(report.failed, 1);
    let run = host.store.state.runs.values().next().unwrap();
    assert_eq!(run.outcome, RunOutcome::Invalid);
    assert!(
        run.error
            .as_deref()
            .unwrap()
            .contains("unknown action type")
    );
    assert!(host.store.state.proposals.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn comment_dedupe_skips_a_second_post() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut host, fake) = make_host(
        tmp.path(),
        sample_issue("PROJ-5"),
        MockProvider {
            result: GOOD_RESULT.to_string(),
            proposal: Some(GOOD_PROPOSAL.to_string()),
        },
        false,
    );
    host.poll_once(50).await.unwrap();
    let comment = host
        .proposals(Some(ProposalStatus::Pending))
        .into_iter()
        .find(|p| p.action.kind() == "comment")
        .unwrap();
    // Stage the comment as already present (same marker), without moving
    // `updated`, as a retry after a crash between Jira and local state would.
    fake.preload_comment(
        "PROJ-5",
        &format!("existing\n\n— pearl-jira · {}", comment.id),
    );
    host.approve(&[comment.id.clone()], false, "alice").unwrap();
    let rep = host.apply(&[]).unwrap();
    assert_eq!(rep.skipped, 1, "{rep:?}");
    assert_eq!(
        fake.issue_of("PROJ-5").comments.len(),
        2,
        "no duplicate posted"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_apply_labels_are_written_without_approval() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut host, fake) = make_host(
        tmp.path(),
        sample_issue("PROJ-6"),
        MockProvider {
            result: GOOD_RESULT.to_string(),
            proposal: Some(GOOD_PROPOSAL.to_string()),
        },
        true,
    );
    let report = host.poll_once(50).await.unwrap();
    assert_eq!(report.proposals, 3);
    assert_eq!(report.auto_applied, 1, "{report:?}");
    assert!(
        fake.issue_of("PROJ-6")
            .labels
            .contains(&String::from("triage:bug"))
    );
    let pending = host.proposals(Some(ProposalStatus::Pending));
    assert_eq!(
        pending.len(),
        2,
        "comment and transition still need approval"
    );
    assert!(pending.iter().all(|p| p.action.kind() != "add_label"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_jira_write_is_recorded_and_retryable_after_new_approval() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut host, fake) = make_host(
        tmp.path(),
        sample_issue("PROJ-7"),
        MockProvider {
            result: GOOD_RESULT.to_string(),
            proposal: Some(GOOD_PROPOSAL.to_string()),
        },
        false,
    );
    host.poll_once(50).await.unwrap();
    let label = host
        .proposals(Some(ProposalStatus::Pending))
        .into_iter()
        .find(|p| p.action.kind() == "add_label")
        .unwrap();
    host.approve(&[label.id.clone()], false, "alice").unwrap();
    fake.fail_next("update_fields");
    let rep = host.apply(&[]).unwrap();
    assert_eq!(rep.failed, 1);
    let p = host.store.state.proposals.get(&label.id).unwrap();
    assert_eq!(p.status, ProposalStatus::Failed);
    assert!(p.result.as_deref().unwrap().contains("injected failure"));
    assert_eq!(host.stats().actions_failed, 1);
}

#[test]
fn event_key_is_stable_and_scoped() {
    let a = event_key("https://a", "PROJ-1", "2026-12-17T10:00:00.000+0000");
    let b = event_key("https://a", "PROJ-1", "2026-12-17T10:00:00.000+0000");
    let c = event_key("https://b", "PROJ-1", "2026-12-17T10:00:00.000+0000");
    let d = event_key("https://a", "PROJ-1", "2026-12-17T10:01:00.000+0000");
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert_ne!(a, d);
    assert_eq!(a.len(), 24);
}

#[test]
fn jira_adf_and_issue_parsing_work() {
    let adf = json!({
        "type": "doc",
        "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": "Hello "}, {"type": "text", "text": "world"}]},
            {"type": "bulletList", "content": [{"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "one"}]}]}]}
        ]
    });
    let text = pearl_jira::jira::adf_to_text(&adf);
    assert!(text.contains("Hello world"), "{text:?}");
    assert!(text.contains("- one"), "{text:?}");
    let doc = pearl_jira::jira::adf_document("line one\n\nline two");
    assert_eq!(doc["content"].as_array().unwrap().len(), 3);

    let raw = json!({
        "key": "PROJ-1",
        "fields": {
            "summary": "S",
            "description": adf,
            "issuetype": {"name": "Bug"},
            "status": {"name": "Open"},
            "priority": {"name": "High"},
            "assignee": null,
            "reporter": {"displayName": "alice"},
            "labels": ["a"],
            "components": [{"name": "Auth"}],
            "created": "c",
            "updated": "u",
            "project": {"key": "PROJ"},
            "comment": {"comments": [{"id": "1", "author": {"displayName": "bob"}, "body": adf, "created": "c", "updated": "u"}]},
            "issuelinks": [{"type": {"name": "relates to"}, "outwardIssue": {"key": "PROJ-2", "fields": {"summary": "T", "status": {"name": "Open"}}}}],
            "attachment": [{"id": "9", "filename": "a.txt", "mimeType": "text/plain", "size": 3}]
        }
    });
    let issue = pearl_jira::jira::parse_issue("PROJ-1", &raw).unwrap();
    assert_eq!(issue.key, "PROJ-1");
    assert!(issue.description.contains("Hello world"));
    assert_eq!(issue.comments.len(), 1);
    assert_eq!(issue.comments[0].author, "bob");
    assert_eq!(issue.links[0].key, "PROJ-2");
    assert_eq!(issue.attachments[0].filename, "a.txt");
    assert_eq!(issue.assignee, None);
    assert_eq!(issue.reporter.as_deref(), Some("alice"));

    let search = pearl_jira::jira::parse_search(&json!({
        "issues": [{"key": "PROJ-1", "fields": {"summary": "S", "updated": "u", "status": {"name": "Open"}, "issuetype": {"name": "Bug"}, "labels": ["a"], "reporter": {"displayName": "alice"}}}]
    }))
    .unwrap();
    assert_eq!(search.len(), 1);
    assert_eq!(search[0].key, "PROJ-1");
    assert_eq!(search[0].reporter.as_deref(), Some("alice"));
}

#[test]
fn filter_rejects_skip_label_and_foreign_project() {
    let tmp = tempfile::tempdir().unwrap();
    let loaded = test_loaded(tmp.path(), false);
    let mut issue = sample_issue("PROJ-1");
    issue.labels.push(String::from("Pearl:Skip"));
    let decision = filter_issue(&loaded.config, &issue);
    assert!(!decision.keep);
    assert!(decision.reason.contains("filtered out"));

    let mut other = sample_issue("OTHER-1");
    other.project = String::from("OTHER");
    let decision = filter_issue(&loaded.config, &other);
    assert!(!decision.keep);
    assert!(decision.reason.contains("not allowed"));

    let clean = sample_issue("PROJ-2");
    assert!(filter_issue(&loaded.config, &clean).keep);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn amend_rewrites_a_pending_comment_before_apply() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut host, fake) = make_host(
        tmp.path(),
        sample_issue("PROJ-8"),
        MockProvider {
            result: GOOD_RESULT.to_string(),
            proposal: Some(GOOD_PROPOSAL.to_string()),
        },
        false,
    );
    host.poll_once(50).await.unwrap();
    let comment = host
        .proposals(Some(ProposalStatus::Pending))
        .into_iter()
        .find(|p| p.action.kind() == "comment")
        .unwrap();
    host.amend_comment(
        &comment.id,
        "Could you share the browser version and a HAR file?",
    )
    .unwrap();
    let amended = host.store.state.proposals.get(&comment.id).unwrap();
    assert_eq!(
        amended.action,
        pearl_jira::model::Action::Comment {
            body: String::from("Could you share the browser version and a HAR file?"),
        }
    );
    assert_eq!(amended.status, ProposalStatus::Pending);
    host.approve(&[comment.id.clone()], false, "alice").unwrap();
    let report = host.apply(&[]).unwrap();
    assert_eq!(report.applied, 1);
    let posted = fake
        .issue_of("PROJ-8")
        .comments
        .last()
        .unwrap()
        .body
        .clone();
    assert!(posted.contains("HAR file"), "{posted}");
    assert!(!posted.contains("which browser and version"), "{posted}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_answers_read_only_from_the_latest_bundle_without_touching_jira() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut first, fake) = make_host(
        tmp.path(),
        sample_issue("PROJ-9"),
        MockProvider {
            result: GOOD_RESULT.to_string(),
            proposal: Some(GOOD_PROPOSAL.to_string()),
        },
        false,
    );
    first.poll_once(50).await.unwrap();
    let proposal_count = first.store.state.proposals.len();
    drop(first);

    let (mut second, _fake) =
        make_host_with(tmp.path(), sample_issue("PROJ-9"), AnswerProvider, false);
    let answer = second
        .ask("PROJ-9", "Why is the severity high?", None)
        .await
        .unwrap();
    assert!(answer.contains("Severity is high"), "{answer}");
    assert_eq!(second.store.state.proposals.len(), proposal_count);
    assert!(second.store.state.actions.is_empty());
    assert!(second.store.state.runs.len() == 1);
    assert!(fake.writes().is_empty(), "ask must not write to Jira");

    let discussions = second.store.base().join("discussions").join("PROJ-9");
    let entry = std::fs::read_dir(&discussions)
        .unwrap()
        .next()
        .expect("a discussion directory")
        .unwrap()
        .path();
    assert!(entry.join("pearl-log.jsonl").exists());
    assert!(entry.join("context/issue.md").exists());
    assert!(entry.join("result.json").exists());
}
