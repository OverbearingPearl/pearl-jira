//! The pearl-jira command line.

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use pearl_jira::config::Loaded;
use pearl_jira::host::Host;
use pearl_jira::jira::{Auth, RestJira};
use pearl_jira::model::{ProposalRecord, ProposalStatus, RunOutcome, clock};
use pearl_provider::Provider;
use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "pearl-jira",
    version,
    about = "Triage Jira issues with PEARL: fetch, filter, analyze, propose, approve, apply, report."
)]
struct Cli {
    /// The config file. Relative paths in it resolve against its directory.
    #[arg(long, short = 'c', default_value = "pearl-jira.toml", global = true)]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run one poll: search, filter, analyze, store proposals.
    Poll {
        #[arg(long, default_value_t = 500)]
        max: u32,
    },
    /// Poll forever (Ctrl-C to stop).
    Serve {
        #[arg(long, default_value_t = 500)]
        max: u32,
        /// Override the poll interval for development.
        #[arg(long)]
        interval_secs: Option<u64>,
    },
    /// Fetch and analyze one issue now, bypassing the poll window.
    Analyze {
        key: String,
        /// Re-analyze even when this issue version was already processed, and
        /// ignore the filter.
        #[arg(long)]
        force: bool,
    },
    /// Ask one read-only follow-up question about an analyzed issue.
    Ask {
        key: String,
        /// Question words. When omitted, the question is read from stdin.
        question: Vec<String>,
        /// Answer about this run instead of the latest finished one.
        #[arg(long)]
        run: Option<String>,
    },
    /// Change a pending comment proposal's body before it is approved.
    Amend {
        id: String,
        #[arg(long)]
        body: String,
    },
    /// List proposals (default: all statuses).
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show one proposal in full.
    Show { id: String },
    /// Approve pending proposals: named ids, or every pending one with --all.
    Approve {
        ids: Vec<String>,
        #[arg(long)]
        all: bool,
        #[arg(long, default_value = "human")]
        by: String,
        /// Apply immediately after approving.
        #[arg(long)]
        apply: bool,
    },
    /// Reject pending proposals.
    Reject {
        ids: Vec<String>,
        #[arg(long)]
        note: Option<String>,
    },
    /// Apply approved proposals (all approved when no ids are named).
    Apply { ids: Vec<String> },
    /// Counts and spend.
    Stats {
        #[arg(long)]
        json: bool,
    },
    /// Markdown digest of recent runs and proposals.
    Digest {
        #[arg(long, default_value_t = 7)]
        days: i64,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let loaded = Loaded::load(&cli.config)?;
    let needs_jira = matches!(
        &cli.command,
        Command::Poll { .. }
            | Command::Serve { .. }
            | Command::Analyze { .. }
            | Command::Apply { .. }
            | Command::Approve { apply: true, .. }
    );
    let needs_model = matches!(
        &cli.command,
        Command::Poll { .. }
            | Command::Serve { .. }
            | Command::Analyze { .. }
            | Command::Ask { .. }
    );
    if needs_jira {
        let mut host = build_host(loaded)?;
        dispatch(&mut host, cli.command).await
    } else if needs_model {
        let mut host = build_model_host(loaded)?;
        dispatch(&mut host, cli.command).await
    } else {
        let mut host = build_offline_host(loaded)?;
        dispatch(&mut host, cli.command).await
    }
}

fn question_text(parts: &[String]) -> Result<String> {
    if !parts.is_empty() {
        return Ok(parts.join(" "));
    }
    let mut stdin = std::io::stdin();
    if stdin.is_terminal() {
        bail!("give a question after the issue key or pipe one on stdin");
    }
    let mut text = String::new();
    stdin
        .read_to_string(&mut text)
        .context("reading the question from stdin")?;
    if text.trim().is_empty() {
        bail!("the question from stdin was empty");
    }
    Ok(text)
}

async fn dispatch<P: Provider + Send + Sync>(host: &mut Host<P>, command: Command) -> Result<()> {
    match command {
        Command::Poll { max } => {
            let report = host.poll_once(max).await?;
            println!("{}", serde_json::to_string(&report)?);
        }
        Command::Serve { max, interval_secs } => {
            let interval = interval_secs
                .unwrap_or_else(|| host.loaded.config.jira.poll_minutes.max(1) * 60)
                .max(1);
            loop {
                match host.poll_once(max).await {
                    Ok(report) => println!(
                        "{} poll: found {} duplicate {} filtered {} analyzed {} failed {} proposals {} auto-applied {}",
                        clock(pearl_jira::model::now_ms()),
                        report.found,
                        report.duplicate,
                        report.filtered,
                        report.analyzed,
                        report.failed,
                        report.proposals,
                        report.auto_applied
                    ),
                    Err(e) => eprintln!("poll failed: {e:#}"),
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(interval)) => {}
                    _ = tokio::signal::ctrl_c() => break,
                }
            }
        }
        Command::Analyze { key, force } => {
            let run = host.analyze_key(&key, force).await?;
            println!(
                "run {} — {:?} ({} rounds, {} up / {} down, {:.1}s)",
                run.id,
                run.outcome,
                run.rounds,
                run.cost_up,
                run.cost_down,
                run.ms as f64 / 1000.0
            );
            if let Some(err) = &run.error {
                eprintln!("error: {err}");
            }
            if let Some(result) = &run.result {
                println!(
                    "{} / {} (confidence {:.2}): {}",
                    result.classification, result.severity, result.confidence, result.summary
                );
            }
            for p in host
                .proposals(None)
                .into_iter()
                .filter(|p| p.run_id == run.id)
            {
                println!(
                    "  proposal {} [{}] {} — {} (co {:.2})",
                    p.id,
                    p.status.as_str(),
                    p.action.summary(),
                    p.reason,
                    p.confidence
                );
            }
            println!("log: {}/pearl-log.jsonl", run.dir);
            if run.outcome != RunOutcome::Done {
                bail!("analysis did not finish cleanly");
            }
        }
        Command::Ask { key, question, run } => {
            let question = question_text(&question)?;
            let answer = host.ask(&key, &question, run.as_deref()).await?;
            println!("{answer}");
        }
        Command::Amend { id, body } => {
            host.amend_comment(&id, &body)?;
            println!("amended {id}");
        }
        Command::List { status, json } => {
            let status = match status {
                Some(word) => Some(
                    ProposalStatus::parse(&word)
                        .ok_or_else(|| anyhow!("unknown status {word:?}"))?,
                ),
                None => None,
            };
            let list = host.proposals(status);
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else if list.is_empty() {
                println!("no proposals");
            } else {
                println!(
                    "{:<28} {:<9} {:<12} {:<6} {:<5} {}",
                    "id", "status", "issue", "risk", "conf", "action"
                );
                for p in &list {
                    println!(
                        "{:<28} {:<9} {:<12} {:<6} {:<5.2} {} — {}",
                        p.id,
                        p.status.as_str(),
                        p.issue_key,
                        p.risk,
                        p.confidence,
                        p.action.summary(),
                        p.reason
                    );
                }
            }
        }
        Command::Show { id } => {
            let p: &ProposalRecord = host
                .store
                .state
                .proposals
                .get(&id)
                .with_context(|| format!("unknown proposal {id}"))?;
            println!("{}", serde_json::to_string_pretty(p)?);
        }
        Command::Approve {
            ids,
            all,
            by,
            apply,
        } => {
            let n = host.approve(&ids, all, &by)?;
            println!("approved {n} proposal(s)");
            if apply {
                let report = host.apply(&[])?;
                println!("{}", serde_json::to_string(&report)?);
                if report.failed > 0 || report.stale > 0 {
                    bail!(
                        "apply finished with {} failed and {} stale",
                        report.failed,
                        report.stale
                    );
                }
            }
        }
        Command::Reject { ids, note } => {
            let n = host.reject(&ids, note.as_deref())?;
            println!("rejected {n} proposal(s)");
        }
        Command::Apply { ids } => {
            let report = host.apply(&ids)?;
            println!("{}", serde_json::to_string(&report)?);
            if report.failed > 0 || report.stale > 0 {
                bail!(
                    "apply finished with {} failed and {} stale",
                    report.failed,
                    report.stale
                );
            }
        }
        Command::Stats { json } => {
            let stats = host.stats();
            if json {
                println!("{}", serde_json::to_string_pretty(&stats)?);
            } else {
                println!(
                    "events: {} (filtered {}, analyzed {}, failed {})",
                    stats.events, stats.events_filtered, stats.events_analyzed, stats.events_failed
                );
                println!(
                    "runs: {} done, {} invalid, {} failed",
                    stats.runs_done, stats.runs_invalid, stats.runs_failed
                );
                println!(
                    "tokens: {} up, {} down, {} rounds",
                    stats.tokens_up, stats.tokens_down, stats.rounds
                );
                println!(
                    "proposals: {} pending, {} approved, {} rejected, {} applied, {} failed, {} stale",
                    stats.proposals_pending,
                    stats.proposals_approved,
                    stats.proposals_rejected,
                    stats.proposals_applied,
                    stats.proposals_failed,
                    stats.proposals_stale
                );
                println!(
                    "actions: {} ok, {} failed",
                    stats.actions_ok, stats.actions_failed
                );
            }
        }
        Command::Digest { days } => println!("{}", host.digest(days)),
    }
    Ok(())
}

struct OfflineJira;

impl pearl_jira::jira::JiraApi for OfflineJira {
    fn search(
        &self,
        _jql: &str,
        _max_results: u32,
    ) -> std::result::Result<Vec<pearl_jira::model::IssueSummary>, pearl_jira::jira::JiraError>
    {
        Err(offline())
    }
    fn issue(
        &self,
        _key: &str,
    ) -> std::result::Result<pearl_jira::model::Issue, pearl_jira::jira::JiraError> {
        Err(offline())
    }
    fn transitions(
        &self,
        _key: &str,
    ) -> std::result::Result<Vec<pearl_jira::model::Transition>, pearl_jira::jira::JiraError> {
        Err(offline())
    }
    fn add_comment(
        &self,
        _key: &str,
        _text: &str,
    ) -> std::result::Result<String, pearl_jira::jira::JiraError> {
        Err(offline())
    }
    fn update_fields(
        &self,
        _key: &str,
        _fields: serde_json::Value,
    ) -> std::result::Result<(), pearl_jira::jira::JiraError> {
        Err(offline())
    }
    fn transition(
        &self,
        _key: &str,
        _transition_id: &str,
    ) -> std::result::Result<(), pearl_jira::jira::JiraError> {
        Err(offline())
    }
}

fn offline() -> pearl_jira::jira::JiraError {
    pearl_jira::jira::JiraError::Config(String::from("this command does not contact Jira"))
}

struct OfflineProvider;

impl Provider for OfflineProvider {
    async fn stream(
        &self,
        _request: pearl_provider::CompletionRequest,
        _on_delta: &mut (dyn FnMut(pearl_provider::Delta) + Send),
    ) -> std::result::Result<pearl_provider::Completion, pearl_provider::ProviderError> {
        Err(pearl_provider::ProviderError::Transport(String::from(
            "offline command",
        )))
    }
}

fn build_offline_host(loaded: Loaded) -> Result<Host<OfflineProvider>> {
    Host::new(loaded, Box::new(OfflineJira), Arc::new(OfflineProvider))
}

type RealProvider = pearl_protocols::Client<fn() -> String>;

fn empty_endpoint() -> String {
    String::new()
}

fn real_provider(loaded: &Loaded) -> Result<RealProvider> {
    let base = loaded.provider_base_url();
    let protocol: pearl_protocols::Protocol = loaded
        .config
        .profile
        .protocol
        .parse()
        .map_err(|e: String| anyhow!("{e}"))?;
    Ok(pearl_protocols::Client::new(
        protocol,
        base,
        empty_endpoint as fn() -> String,
    ))
}

fn build_host(loaded: Loaded) -> Result<Host<RealProvider>> {
    let provider = real_provider(&loaded)?;
    let auth = Auth::from_env().map_err(|e| anyhow!("{e}"))?;
    let api = RestJira::new(
        &loaded.config.jira.base_url,
        &loaded.config.jira.search_path,
        auth,
    )
    .map_err(|e| anyhow!("{e}"))?;
    Host::new(loaded, Box::new(api), Arc::new(provider))
}

fn build_model_host(loaded: Loaded) -> Result<Host<RealProvider>> {
    let provider = real_provider(&loaded)?;
    Host::new(loaded, Box::new(OfflineJira), Arc::new(provider))
}
