//! Deterministic filtering and identity.
//!
//! The model never decides whether an event enters the pipeline: JQL, labels,
//! users and statuses do. What survives reaches the model with a stable key so
//! a redelivered or re-polled update is the same event.

use crate::config::Config;
use crate::model::{Issue, IssueSummary};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub keep: bool,
    pub reason: String,
}

impl Decision {
    fn keep() -> Self {
        Self {
            keep: true,
            reason: String::from("passed filters"),
        }
    }
    fn skip(reason: impl Into<String>) -> Self {
        Self {
            keep: false,
            reason: reason.into(),
        }
    }
}

/// A stable identity for "this version of this issue on this site". Poll
/// overlap and webhook retries compute the same key and are processed once.
pub fn event_key(site: &str, issue_key: &str, updated: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(site.as_bytes());
    hasher.update(b"|");
    hasher.update(issue_key.as_bytes());
    hasher.update(b"|");
    hasher.update(updated.as_bytes());
    hex::encode(&hasher.finalize()[..12])
}

fn eq_ignore_case(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn contains_ignore_case(list: &[String], needle: &str) -> bool {
    list.iter().any(|v| eq_ignore_case(v, needle))
}

/// Filter an event using only the summary the search returned, before spending
/// a fetch on it.
pub fn filter_summary(cfg: &Config, summary: &IssueSummary) -> Decision {
    filter_parts(
        cfg,
        &summary.labels,
        &summary.status,
        &summary.issue_type,
        summary.reporter.as_deref(),
        None,
        &summary.project,
    )
}

/// Filter the full issue; this is the authoritative check before analysis.
pub fn filter_issue(cfg: &Config, issue: &Issue) -> Decision {
    filter_parts(
        cfg,
        &issue.labels,
        &issue.status,
        &issue.issue_type,
        issue.reporter.as_deref(),
        issue.assignee.as_deref(),
        &issue.project,
    )
}

fn filter_parts(
    cfg: &Config,
    labels: &[String],
    status: &str,
    issue_type: &str,
    reporter: Option<&str>,
    assignee: Option<&str>,
    project: &str,
) -> Decision {
    let projects: Vec<String> = if cfg.filter.projects.is_empty() {
        if cfg.jira.project.trim().is_empty() {
            Vec::new()
        } else {
            vec![cfg.jira.project.clone()]
        }
    } else {
        cfg.filter.projects.clone()
    };
    if !projects.is_empty() && !contains_ignore_case(&projects, project) {
        return Decision::skip(format!("project {project:?} is not allowed"));
    }
    if !cfg.filter.issue_types.is_empty()
        && !contains_ignore_case(&cfg.filter.issue_types, issue_type)
    {
        return Decision::skip(format!("issue type {issue_type:?} is filtered out"));
    }
    if !status.is_empty() && contains_ignore_case(&cfg.filter.skip_statuses, status) {
        return Decision::skip(format!("status {status:?} is filtered out"));
    }
    for label in labels {
        if contains_ignore_case(&cfg.filter.skip_labels, label) {
            return Decision::skip(format!("label {label:?} is filtered out"));
        }
    }
    for user in [reporter, assignee].into_iter().flatten() {
        if contains_ignore_case(&cfg.filter.ignore_users, user) {
            return Decision::skip(format!("user {user:?} is ignored"));
        }
    }
    Decision::keep()
}
