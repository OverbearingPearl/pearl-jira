//! Validation of the two files the model writes. Free prose never reaches
//! Jira; these are the only doors.

use crate::model::{Action, AnalysisResult, ProposalFile, ProposedAction};

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedAction {
    pub action: Action,
    pub reason: String,
    pub confidence: f64,
}

const SEVERITIES: &[&str] = &["blocker", "high", "medium", "low"];
const PRIORITIES: &[&str] = &["highest", "high", "medium", "low", "lowest"];

pub fn validate_result(r: &AnalysisResult) -> Result<(), String> {
    let classification = r.classification.trim();
    if classification.is_empty() || classification.chars().count() > 40 {
        return Err(String::from(
            "classification must be a short non-empty word",
        ));
    }
    if !SEVERITIES.contains(&r.severity.trim().to_ascii_lowercase().as_str()) {
        return Err(format!(
            "severity {:?} is not one of {:?}",
            r.severity, SEVERITIES
        ));
    }
    if let Some(p) = &r.priority_suggestion {
        let p = p.trim();
        if !p.is_empty() && !PRIORITIES.contains(&p.to_ascii_lowercase().as_str()) {
            return Err(format!("priority_suggestion {p:?} is not allowed"));
        }
    }
    if r.summary.trim().is_empty() || r.summary.chars().count() > 2000 {
        return Err(String::from(
            "summary must be between 1 and 2000 characters",
        ));
    }
    if !r.confidence.is_finite() || !(0.0..=1.0).contains(&r.confidence) {
        return Err(format!(
            "confidence {} is not between 0 and 1",
            r.confidence
        ));
    }
    for d in &r.duplicate_candidates {
        if d.key.trim().is_empty() {
            return Err(String::from("duplicate candidate has an empty key"));
        }
    }
    Ok(())
}

pub fn parse_result_file(text: &str) -> Result<AnalysisResult, String> {
    let result: AnalysisResult =
        serde_json::from_str(text).map_err(|e| format!("result.json: {e}"))?;
    validate_result(&result)?;
    Ok(result)
}

fn confidence_of(proposed: &ProposedAction, fallback: f64) -> Result<f64, String> {
    let c = proposed.confidence.unwrap_or(fallback);
    if !c.is_finite() || !(0.0..=1.0).contains(&c) {
        return Err(format!("action confidence {c} is not between 0 and 1"));
    }
    Ok(c)
}

pub fn parse_proposal_file(
    text: &str,
    result_confidence: f64,
    max_actions: usize,
    max_comment_chars: usize,
) -> Result<Vec<ParsedAction>, String> {
    let file: ProposalFile =
        serde_json::from_str(text).map_err(|e| format!("proposal.json: {e}"))?;
    if file.actions.len() > max_actions {
        return Err(format!(
            "proposal has {} actions, more than the {} allowed",
            file.actions.len(),
            max_actions
        ));
    }
    let mut out = Vec::with_capacity(file.actions.len());
    for (at, proposed) in file.actions.iter().enumerate() {
        let kind = proposed.kind.trim().to_ascii_lowercase();
        let action = match kind.as_str() {
            "add_label" => {
                let label = proposed
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("action {at}: add_label needs a label"))?;
                if label.chars().any(char::is_whitespace) {
                    return Err(format!(
                        "action {at}: Jira labels cannot contain whitespace: {label:?}"
                    ));
                }
                if label.chars().count() > 64 {
                    return Err(format!("action {at}: label is longer than 64 characters"));
                }
                Action::AddLabel {
                    label: label.to_string(),
                }
            }
            "comment" => {
                let body = proposed
                    .body
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("action {at}: comment needs a body"))?;
                if body.chars().count() > max_comment_chars {
                    return Err(format!(
                        "action {at}: comment is longer than {max_comment_chars} characters"
                    ));
                }
                Action::Comment {
                    body: body.to_string(),
                }
            }
            "transition" => {
                let to_status = proposed
                    .to_status
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("action {at}: transition needs a to_status"))?;
                if to_status.chars().count() > 80 {
                    return Err(format!("action {at}: to_status is too long"));
                }
                Action::Transition {
                    to_status: to_status.to_string(),
                }
            }
            other => {
                return Err(format!(
                    "action {at}: unknown action type {other:?}; use add_label, comment, or transition"
                ));
            }
        };
        out.push(ParsedAction {
            action,
            reason: proposed.reason.trim().to_string(),
            confidence: confidence_of(proposed, result_confidence)?,
        });
    }
    Ok(out)
}

pub fn risk_of(action: &Action) -> &'static str {
    match action {
        Action::AddLabel { .. } => "low",
        Action::Comment { .. } => "medium",
        Action::Transition { .. } => "high",
    }
}
