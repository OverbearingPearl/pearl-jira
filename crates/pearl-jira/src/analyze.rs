//! Running one analysis through PEARL.
//!
//! One run is one fresh PEARL log in the run directory, one task, one workspace
//! (the run directory itself). The scenario statement is appended to PEARL's
//! runtime statement in the single System entry: PEARL replays only the newest
//! System entry, so the two are one message. The sandbox keeps the model on
//! loopback; the evidence bundle is already on disk and the model cannot reach
//! Jira.

use anyhow::{Context, Result};
use pearl_core::{NodeState, Position, Queue, Request, Settings};
use pearl_log::{Role, Store as PearlStore};
use pearl_provider::Provider;
use pearl_runner::{Network, Policy, Runner};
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
    std::fs::create_dir_all(&opts.root)
        .with_context(|| format!("creating run directory {}", opts.root.display()))?;
    let log_path = opts.root.join("pearl-log.jsonl");
    let mut store = PearlStore::open(&log_path)
        .with_context(|| format!("opening PEARL log {}", log_path.display()))?;
    store.append(Role::Launch, "pearl-jira")?;
    let ground = pearl_runner::ground::words(&opts.root, Policy::WorkspaceWrite, Network::Loopback);
    let system = format!("{ground}\n\n{}", opts.instructions);
    store.append(Role::System, system)?;

    let queue = Queue::new();
    let (id, _) = queue.place(Request::task(opts.task), Position::Last)?;
    let settings = Settings::new(opts.model.clone());
    let model = settings.model();
    let mut runner = Runner::new(queue.clone(), provider, store.clone(), model)
        .with_settings(settings)
        .with_tools(&opts.root, Policy::WorkspaceWrite)
        .with_net(Network::Loopback);
    let ran = runner.run().await;
    // Keep the list beside the conversation, as PEARL's own product does.
    let _ = store.append_queue(queue.snapshot());
    ran.context("PEARL runner")?;

    let node = queue
        .get(id)
        .context("the task vanished from the queue after running")?;
    let state = match node.state {
        NodeState::Done => "done",
        NodeState::Failed => "failed",
        NodeState::Cancelled => "cancelled",
        NodeState::Paused => "paused",
        NodeState::AwaitingInput => "awaiting_input",
        NodeState::Queued => "queued",
        NodeState::Running => "running",
    }
    .to_string();
    Ok(AnalyzeOutcome {
        state,
        answer: node.result.clone(),
        error: node.error.clone(),
        cost_up: node.cost.up,
        cost_down: node.cost.down,
        rounds: node.cost.rounds,
        ms: node.cost.ms,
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
    // An empty chosen endpoint means "the launch address" (see pearl-agent's
    // own house builder). A profile that wants a different endpoint for the
    // same house can extend this later without touching the runner.
    let endpoint = String::new();
    Ok(pearl_protocols::Client::new(protocol, launch, move || {
        endpoint.clone()
    }))
}
