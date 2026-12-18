//! Running one analysis through PEARL's embedding face.
//!
//! `pearl-host` owns the run: a fresh log, the runtime statement plus the
//! scenario skill in one System entry, one keyed task, the sandbox and the
//! queue snapshot. This crate only decides what to ask and reads the result.

use anyhow::{Context, Result};
use pearl_host::{Network, Policy, RunRequest, run_once};
use pearl_provider::Provider;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct AnalyzeOptions {
    /// The run directory: workspace root, log directory and evidence bundle.
    pub root: PathBuf,
    pub model: String,
    /// The scenario instructions (usually the jira-triage skill file).
    pub instructions: String,
    /// The task the row is asked.
    pub task: String,
    /// Optional external key for idempotent placement.
    pub key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AnalyzeOutcome {
    pub state: String,
    pub answer: Option<String>,
    pub error: Option<String>,
    pub cost_up: u32,
    pub cost_down: u32,
    pub rounds: u32,
    pub ms: u64,
}

pub async fn analyze_with<P: Provider + Sync>(
    provider: P,
    opts: AnalyzeOptions,
) -> Result<AnalyzeOutcome> {
    let mut request = RunRequest::new(&opts.root, &opts.model, &opts.task)
        .with_launch("pearl-jira")
        .with_system(&opts.instructions)
        .with_policy(Policy::WorkspaceWrite)
        .with_network(Network::Loopback);
    if let Some(key) = opts.key {
        request = request.with_key(key);
    }
    let outcome = run_once(provider, request).await.context("PEARL run")?;
    Ok(AnalyzeOutcome {
        state: outcome.state_name().to_string(),
        answer: outcome.answer,
        error: outcome.error,
        cost_up: outcome.cost_up,
        cost_down: outcome.cost_down,
        rounds: outcome.rounds,
        ms: outcome.ms,
    })
}

/// Build the provider PEARL's ecosystem resolves keys and endpoints for.
pub fn provider_from_profile(
    profile: &crate::config::ProfileConfig,
    base_url: &str,
) -> Result<impl Provider + Send + Sync + 'static> {
    let protocol: pearl_protocols::Protocol = profile
        .protocol
        .parse()
        .map_err(|e: String| anyhow::anyhow!(e))?;
    let launch = base_url.trim().to_string();
    let endpoint = String::new();
    Ok(pearl_protocols::Client::new(protocol, launch, move || {
        endpoint.clone()
    }))
}
