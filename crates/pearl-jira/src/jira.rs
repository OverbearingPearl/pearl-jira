//! The Jira boundary. The pipeline talks to `JiraApi`; the real implementation
//! is a small REST client, and tests install an in-memory double.
//!
//! Reads are plain GETs. Writes are only ever called by the applier, after an
//! approval; nothing in the agent sandbox holds these credentials.

use crate::model::{Attachment, Comment, Issue, IssueLink, IssueSummary, Transition};
use base64::Engine;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum JiraError {
    #[error("HTTP {status}: {message}")]
    Http {
        status: u16,
        message: String,
        retry_after: Option<u64>,
    },
    #[error("transport: {0}")]
    Transport(String),
    #[error("decode: {0}")]
    Decode(String),
    #[error("config: {0}")]
    Config(String),
}

impl JiraError {
    pub fn is_stale_search(&self) -> bool {
        matches!(
            self,
            JiraError::Http {
                status: 404 | 410,
                ..
            }
        )
    }
}

pub trait JiraApi: Send + Sync {
    fn search(&self, jql: &str, max_results: u32) -> Result<Vec<IssueSummary>, JiraError>;
    fn issue(&self, key: &str) -> Result<Issue, JiraError>;
    fn transitions(&self, key: &str) -> Result<Vec<Transition>, JiraError>;
    /// Post a plain-text comment, converted to ADF by the implementation.
    /// Returns the new comment's id where Jira reports one.
    fn add_comment(&self, key: &str, text: &str) -> Result<String, JiraError>;
    /// Set fields with Jira's normal update semantics; `fields` is the value of
    /// the request's `fields` object.
    fn update_fields(&self, key: &str, fields: Value) -> Result<(), JiraError>;
    fn transition(&self, key: &str, transition_id: &str) -> Result<(), JiraError>;
}

#[derive(Debug, Clone)]
pub enum Auth {
    Basic { user: String, token: String },
    Bearer(String),
}

impl Auth {
    pub fn from_env() -> Result<Self, JiraError> {
        if let Ok(token) = std::env::var("JIRA_TOKEN") {
            if !token.trim().is_empty() {
                return Ok(Auth::Bearer(token.trim().to_string()));
            }
        }
        let user = std::env::var("JIRA_EMAIL")
            .or_else(|_| std::env::var("JIRA_USERNAME"))
            .ok()
            .filter(|s| !s.trim().is_empty());
        let token = std::env::var("JIRA_API_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty());
        match (user, token) {
            (Some(user), Some(token)) => Ok(Auth::Basic {
                user: user.trim().to_string(),
                token: token.trim().to_string(),
            }),
            _ => Err(JiraError::Config(String::from(
                "no Jira credentials: set JIRA_TOKEN, or JIRA_EMAIL (or JIRA_USERNAME) and JIRA_API_TOKEN",
            ))),
        }
    }

    fn header(&self) -> String {
        match self {
            Auth::Basic { user, token } => {
                let raw = format!("{user}:{token}");
                format!(
                    "Basic {}",
                    base64::engine::general_purpose::STANDARD.encode(raw.as_bytes())
                )
            }
            Auth::Bearer(token) => format!("Bearer {token}"),
        }
    }
}

pub struct RestJira {
    agent: ureq::Agent,
    base: String,
    search_path: String,
    auth: Auth,
}

const MAX_ATTEMPTS: u32 = 4;
const BASE_BACKOFF_MS: u64 = 250;
const MAX_BACKOFF_MS: u64 = 8_000;
const MAX_RETRY_AFTER_MS: u64 = 30_000;

impl RestJira {
    pub fn new(base_url: &str, search_path: &str, auth: Auth) -> Result<Self, JiraError> {
        if base_url.trim().is_empty() {
            return Err(JiraError::Config(String::from("jira.base_url is empty")));
        }
        let base = base_url.trim().trim_end_matches('/').to_string();
        if !base.starts_with("http://") && !base.starts_with("https://") {
            return Err(JiraError::Config(format!(
                "jira.base_url must start with http:// or https://: {base:?}"
            )));
        }
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(30))
            .build();
        Ok(Self {
            agent,
            base,
            search_path: search_path.to_string(),
            auth,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    /// Retry a request on 429 or, for idempotent methods, 5xx and transport
    /// errors. A POST is retried only on 429: the server refused it whole.
    fn with_retry<T>(
        &self,
        idempotent: bool,
        mut once: impl FnMut() -> Result<T, JiraError>,
    ) -> Result<T, JiraError> {
        let mut attempt = 0u32;
        loop {
            match once() {
                Ok(value) => return Ok(value),
                Err(error) => {
                    attempt += 1;
                    if attempt >= MAX_ATTEMPTS || !retryable(&error, idempotent) {
                        return Err(error);
                    }
                    std::thread::sleep(Duration::from_millis(backoff_ms(&error, attempt)));
                }
            }
        }
    }

    fn get_json(
        &self,
        url: &str,
        query: &[(&str, String)],
        what: &str,
    ) -> Result<Value, JiraError> {
        let auth = self.auth.header();
        self.with_retry(true, || {
            let mut request = self
                .agent
                .get(url)
                .set("Authorization", &auth)
                .set("Accept", "application/json");
            for (key, value) in query {
                request = request.query(key, value);
            }
            let response = request.call().map_err(|e| map_ureq(e, what))?;
            let text = response
                .into_string()
                .map_err(|e| JiraError::Decode(format!("{what}: {e}")))?;
            serde_json::from_str(&text).map_err(|e| JiraError::Decode(format!("{what}: {e}")))
        })
    }

    fn send_json(
        &self,
        method: &str,
        url: &str,
        body: &Value,
        what: &str,
    ) -> Result<Value, JiraError> {
        let body =
            serde_json::to_string(body).map_err(|e| JiraError::Decode(format!("{what}: {e}")))?;
        let auth = self.auth.header();
        let idempotent = method != "POST";
        self.with_retry(idempotent, || {
            let request = match method {
                "POST" => self.agent.post(url),
                "PUT" => self.agent.put(url),
                other => {
                    return Err(JiraError::Config(format!("unsupported method {other}")));
                }
            };
            let response = request
                .set("Authorization", &auth)
                .set("Accept", "application/json")
                .set("Content-Type", "application/json")
                .send_string(&body)
                .map_err(|e| map_ureq(e, what))?;
            let text = response
                .into_string()
                .map_err(|e| JiraError::Decode(format!("{what}: {e}")))?;
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            serde_json::from_str(&text).map_err(|e| JiraError::Decode(format!("{what}: {e}")))
        })
    }
}

fn retryable(error: &JiraError, idempotent: bool) -> bool {
    match error {
        JiraError::Http { status: 429, .. } => true,
        JiraError::Http { status, .. } if (500..=599).contains(status) => idempotent,
        JiraError::Transport(_) => idempotent,
        _ => false,
    }
}

fn backoff_ms(error: &JiraError, attempt: u32) -> u64 {
    if let JiraError::Http {
        retry_after: Some(secs),
        ..
    } = error
    {
        return secs.saturating_mul(1000).min(MAX_RETRY_AFTER_MS);
    }
    let shift = attempt.saturating_sub(1).min(10);
    BASE_BACKOFF_MS
        .saturating_mul(1u64 << shift)
        .min(MAX_BACKOFF_MS)
}

fn map_ureq(error: ureq::Error, what: &str) -> JiraError {
    match error {
        ureq::Error::Status(status, response) => {
            let retry_after = response
                .header("Retry-After")
                .and_then(|v| v.trim().parse::<u64>().ok());
            let body = response.into_string().unwrap_or_default();
            let body = crate::model::truncate(body.trim(), 600);
            JiraError::Http {
                status,
                message: format!("{what}: {body}"),
                retry_after,
            }
        }
        ureq::Error::Transport(t) => JiraError::Transport(format!("{what}: {t}")),
    }
}

fn str_at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = v;
    for seg in path {
        cur = cur.get(*seg)?;
    }
    cur.as_str().filter(|s| !s.is_empty())
}

fn author_of(v: &Value) -> String {
    str_at(v, &["displayName"])
        .or_else(|| str_at(v, &["name"]))
        .or_else(|| str_at(v, &["accountId"]))
        .unwrap_or("unknown")
        .to_string()
}

fn text_of(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => adf_to_text(other),
    }
}

/// Flatten Jira's Atlassian Document Format (or a plain string) into readable
/// text. Good enough for evidence; the model never needs markup fidelity.
pub fn adf_to_text(v: &Value) -> String {
    let mut out = String::new();
    walk_adf(v, &mut out);
    let mut cleaned = String::new();
    let mut blank = 0usize;
    for line in out.lines() {
        if line.trim().is_empty() {
            blank += 1;
            if blank <= 1 {
                cleaned.push('\n');
            }
        } else {
            blank = 0;
            cleaned.push_str(line.trim_end());
            cleaned.push('\n');
        }
    }
    cleaned.trim().to_string()
}

fn walk_adf(v: &Value, out: &mut String) {
    match v {
        Value::String(s) => out.push_str(s),
        Value::Array(items) => {
            for item in items {
                walk_adf(item, out);
            }
        }
        Value::Object(o) => {
            let kind = o.get("type").and_then(Value::as_str).unwrap_or("");
            if kind == "text" {
                if let Some(t) = o.get("text").and_then(Value::as_str) {
                    out.push_str(t);
                }
                return;
            }
            if kind == "hardBreak" {
                out.push('\n');
                return;
            }
            if kind == "mention" {
                let attrs = o.get("attrs");
                let text = attrs
                    .and_then(|a| a.get("text").or_else(|| a.get("displayName")))
                    .and_then(Value::as_str)
                    .unwrap_or("@user");
                out.push_str(text);
                return;
            }
            if kind == "inlineCard" || kind == "blockCard" || kind == "embedCard" {
                if let Some(url) = o
                    .get("attrs")
                    .and_then(|a| a.get("url"))
                    .and_then(Value::as_str)
                {
                    out.push_str(url);
                }
                return;
            }
            match kind {
                "listItem" => out.push_str("- "),
                "heading" => out.push_str("## "),
                "codeBlock" => out.push_str("```\n"),
                _ => {}
            }
            if let Some(content) = o.get("content").and_then(Value::as_array) {
                for child in content {
                    walk_adf(child, out);
                }
            }
            match kind {
                "paragraph" | "heading" | "listItem" | "blockquote" => out.push('\n'),
                "codeBlock" => out.push_str("\n```\n"),
                _ => {}
            }
        }
        _ => {}
    }
}

/// Build the minimal ADF document Jira's v3 comment API expects from plain
/// text: one paragraph per line.
pub fn adf_document(text: &str) -> Value {
    let mut content = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            content.push(json!({"type": "paragraph", "content": []}));
        } else {
            content.push(json!({
                "type": "paragraph",
                "content": [{"type": "text", "text": line}]
            }));
        }
    }
    if content.is_empty() {
        content.push(json!({"type": "paragraph", "content": []}));
    }
    json!({"type": "doc", "version": 1, "content": content})
}

fn optional(v: &Value, path: &[&str]) -> Option<String> {
    str_at(v, path).map(str::to_string)
}

pub fn parse_issue(key_fallback: &str, v: &Value) -> Result<Issue, JiraError> {
    let fields = v.get("fields").unwrap_or(&Value::Null);
    let comments = fields
        .get("comment")
        .and_then(|c| c.get("comments"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|c| Comment {
                    id: c.get("id").map(value_string).unwrap_or_default(),
                    author: c.get("author").map(author_of).unwrap_or_default(),
                    body: text_of(c.get("body")),
                    created: c
                        .get("created")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    updated: c
                        .get("updated")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    let links = fields
        .get("issuelinks")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|l| {
                    let kind = str_at(l, &["type", "name"])
                        .or_else(|| str_at(l, &["type", "outward"]))
                        .unwrap_or("relates to")
                        .to_string();
                    let other = l.get("outwardIssue").or_else(|| l.get("inwardIssue"))?;
                    Some(IssueLink {
                        kind,
                        key: other
                            .get("key")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        summary: str_at(other, &["fields", "summary"])
                            .unwrap_or("")
                            .to_string(),
                        status: str_at(other, &["fields", "status", "name"])
                            .unwrap_or("")
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let attachments = fields
        .get("attachment")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|a| Attachment {
                    id: a.get("id").map(value_string).unwrap_or_default(),
                    filename: a
                        .get("filename")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    mime: a
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    size: a.get("size").and_then(Value::as_u64).unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default();
    let labels = fields
        .get("labels")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let components = fields
        .get("components")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|c| c.get("name").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(Issue {
        key: v
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or(key_fallback)
            .to_string(),
        id: v.get("id").map(value_string).unwrap_or_default(),
        project: str_at(fields, &["project", "key"])
            .unwrap_or("")
            .to_string(),
        summary: fields
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        description: text_of(fields.get("description")),
        issue_type: str_at(fields, &["issuetype", "name"])
            .unwrap_or("")
            .to_string(),
        status: str_at(fields, &["status", "name"])
            .unwrap_or("")
            .to_string(),
        priority: optional(fields, &["priority", "name"]),
        assignee: fields
            .get("assignee")
            .filter(|v| !v.is_null())
            .map(author_of),
        reporter: fields
            .get("reporter")
            .filter(|v| !v.is_null())
            .map(author_of),
        labels,
        components,
        created: fields
            .get("created")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        updated: fields
            .get("updated")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        comments,
        links,
        attachments,
    })
}

fn value_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

pub fn parse_search(v: &Value) -> Result<Vec<IssueSummary>, JiraError> {
    let issues = v
        .get("issues")
        .and_then(Value::as_array)
        .ok_or_else(|| JiraError::Decode(String::from("search response has no issues array")))?;
    Ok(issues
        .iter()
        .map(|i| {
            let f = i.get("fields").unwrap_or(&Value::Null);
            IssueSummary {
                key: i
                    .get("key")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                project: str_at(f, &["project", "key"]).unwrap_or("").to_string(),
                summary: f
                    .get("summary")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                updated: f
                    .get("updated")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                status: str_at(f, &["status", "name"]).unwrap_or("").to_string(),
                issue_type: str_at(f, &["issuetype", "name"]).unwrap_or("").to_string(),
                labels: f
                    .get("labels")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                reporter: f.get("reporter").filter(|v| !v.is_null()).map(author_of),
            }
        })
        .collect())
}

pub fn parse_transitions(v: &Value) -> Vec<Transition> {
    v.get("transitions")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|t| Transition {
                    id: t.get("id").map(value_string).unwrap_or_default(),
                    name: t
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    to_status: str_at(t, &["to", "name"]).unwrap_or("").to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

const ISSUE_FIELDS: &str = "summary,description,issuetype,status,priority,assignee,reporter,labels,components,created,updated,comment,issuelinks,attachment,project";

impl JiraApi for RestJira {
    fn search(&self, jql: &str, max_results: u32) -> Result<Vec<IssueSummary>, JiraError> {
        if max_results == 0 {
            return Ok(Vec::new());
        }
        let url = self.url(&self.search_path);
        let page_size = max_results.min(100);
        let fields = String::from("summary,status,updated,issuetype,labels,project,reporter");
        let mut all: Vec<IssueSummary> = Vec::new();
        let mut start_at: u32 = 0;
        let mut next_token: Option<String> = None;
        // Bound the loop even if a server keeps returning the same token.
        for _ in 0..1000 {
            let remaining = max_results - all.len() as u32;
            let want = remaining.min(page_size).to_string();
            let mut query: Vec<(&str, String)> = vec![
                ("jql", jql.to_string()),
                ("maxResults", want),
                ("fields", fields.clone()),
            ];
            if let Some(token) = &next_token {
                query.push(("nextPageToken", token.clone()));
            } else if start_at > 0 {
                query.push(("startAt", start_at.to_string()));
            }
            let value = self.get_json(&url, &query, "search")?;
            let issues = parse_search(&value)?;
            let got = issues.len();
            all.extend(issues);
            if all.len() as u32 >= max_results || got == 0 {
                break;
            }
            // Jira Cloud's newer search endpoint pages with a token; the older
            // one pages with startAt/total. Follow whichever shape answered.
            if let Some(token) = value.get("nextPageToken").and_then(Value::as_str) {
                if token.is_empty() {
                    break;
                }
                next_token = Some(token.to_string());
                continue;
            }
            if value.get("isLast").and_then(Value::as_bool) == Some(true) {
                break;
            }
            start_at += got as u32;
            if let Some(total) = value.get("total").and_then(Value::as_u64) {
                if u64::from(start_at) >= total {
                    break;
                }
            }
        }
        all.truncate(max_results as usize);
        Ok(all)
    }

    fn issue(&self, key: &str) -> Result<Issue, JiraError> {
        let url = self.url(&format!("/rest/api/3/issue/{key}"));
        let query = [("fields", String::from(ISSUE_FIELDS))];
        let value = self.get_json(&url, &query, &format!("issue {key}"))?;
        parse_issue(key, &value)
    }

    fn transitions(&self, key: &str) -> Result<Vec<Transition>, JiraError> {
        let url = self.url(&format!("/rest/api/3/issue/{key}/transitions"));
        let value = self.get_json(&url, &[], &format!("transitions {key}"))?;
        Ok(parse_transitions(&value))
    }

    fn add_comment(&self, key: &str, text: &str) -> Result<String, JiraError> {
        let url = self.url(&format!("/rest/api/3/issue/{key}/comment"));
        let value = self.send_json(
            "POST",
            &url,
            &json!({"body": adf_document(text)}),
            "add comment",
        )?;
        Ok(value.get("id").map(value_string).unwrap_or_default())
    }

    fn update_fields(&self, key: &str, fields: Value) -> Result<(), JiraError> {
        let url = self.url(&format!("/rest/api/3/issue/{key}"));
        let _ = self.send_json("PUT", &url, &json!({"fields": fields}), "update fields")?;
        Ok(())
    }

    fn transition(&self, key: &str, transition_id: &str) -> Result<(), JiraError> {
        let url = self.url(&format!("/rest/api/3/issue/{key}/transitions"));
        let _ = self.send_json(
            "POST",
            &url,
            &json!({"transition": {"id": transition_id}}),
            "transition",
        )?;
        Ok(())
    }
}
