//! Configuration for the Jira host. Everything Jira-specific lives here or in
//! the skill file, never in PEARL itself.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default)]
    pub home: HomeConfig,
    pub jira: JiraConfig,
    #[serde(default)]
    pub filter: FilterConfig,
    #[serde(default)]
    pub profile: ProfileConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct HomeConfig {
    #[serde(default = "default_home")]
    pub dir: String,
}

impl Default for HomeConfig {
    fn default() -> Self {
        Self {
            dir: default_home(),
        }
    }
}

fn default_home() -> String {
    String::from(".pearl-jira")
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct JiraConfig {
    pub base_url: String,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub jql: Option<String>,
    #[serde(default = "default_poll_minutes")]
    pub poll_minutes: u64,
    #[serde(default = "default_search_path")]
    pub search_path: String,
    #[serde(default = "default_lookback_padding")]
    pub lookback_padding_minutes: u64,
}

fn default_poll_minutes() -> u64 {
    5
}
fn default_search_path() -> String {
    String::from("/rest/api/3/search")
}
fn default_lookback_padding() -> u64 {
    5
}

impl JiraConfig {
    /// The JQL one poll asks. An explicit `jql` wins; otherwise the window is
    /// twice the poll interval (plus padding), so a slow poll or a restart does
    /// not lose an update. Idempotency keys make the overlap harmless.
    pub fn poll_jql(&self) -> String {
        if let Some(jql) = &self.jql {
            return jql.clone();
        }
        let window = self.poll_minutes.max(1) * 2 + self.lookback_padding_minutes;
        if self.project.trim().is_empty() {
            format!("updated >= -{window}m ORDER BY updated ASC")
        } else {
            format!(
                "project = {} AND updated >= -{window}m ORDER BY updated ASC",
                self.project
            )
        }
    }

    /// The site name event keys are scoped by.
    pub fn site(&self) -> String {
        self.base_url
            .trim()
            .trim_end_matches('/')
            .to_ascii_lowercase()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct FilterConfig {
    #[serde(default)]
    pub projects: Vec<String>,
    #[serde(default)]
    pub issue_types: Vec<String>,
    #[serde(default)]
    pub skip_labels: Vec<String>,
    #[serde(default)]
    pub ignore_users: Vec<String>,
    #[serde(default)]
    pub skip_statuses: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ProfileConfig {
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default = "default_protocol")]
    pub protocol: String,
    #[serde(default = "default_instructions")]
    pub instructions_file: String,
    #[serde(default)]
    pub auto_apply_labels: bool,
    #[serde(default = "default_min_confidence")]
    pub auto_apply_min_confidence: f64,
    #[serde(default = "default_max_actions")]
    pub max_actions: usize,
    #[serde(default = "default_max_comment_chars")]
    pub max_comment_chars: usize,
}

impl Default for ProfileConfig {
    fn default() -> Self {
        Self {
            model: default_model(),
            base_url: String::new(),
            protocol: default_protocol(),
            instructions_file: default_instructions(),
            auto_apply_labels: false,
            auto_apply_min_confidence: default_min_confidence(),
            max_actions: default_max_actions(),
            max_comment_chars: default_max_comment_chars(),
        }
    }
}

fn default_model() -> String {
    String::from("deepseek-chat")
}
fn default_protocol() -> String {
    String::from("openai-chat-completions")
}
fn default_instructions() -> String {
    String::from("skills/jira-triage/SKILL.md")
}
fn default_min_confidence() -> f64 {
    0.8
}
fn default_max_actions() -> usize {
    12
}
fn default_max_comment_chars() -> usize {
    8000
}

/// The loaded config and the directory relative paths are resolved against.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub config: Config,
    pub path: PathBuf,
    pub base_dir: PathBuf,
}

impl Loaded {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config {}", path.display()))?;
        let config: Config =
            toml::from_str(&text).with_context(|| format!("parsing config {}", path.display()))?;
        if config.jira.base_url.trim().is_empty() {
            anyhow::bail!("jira.base_url is empty in {}", path.display());
        }
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let base_dir = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Ok(Self {
            config,
            path,
            base_dir,
        })
    }

    pub fn home_dir(&self) -> PathBuf {
        let dir = Path::new(&self.config.home.dir);
        if dir.is_absolute() {
            dir.to_path_buf()
        } else {
            self.base_dir.join(dir)
        }
    }

    pub fn instructions_path(&self) -> PathBuf {
        let p = Path::new(&self.config.profile.instructions_file);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.base_dir.join(p)
        }
    }

    pub fn instructions(&self) -> Result<String> {
        let path = self.instructions_path();
        std::fs::read_to_string(&path)
            .with_context(|| format!("reading instructions {}", path.display()))
    }

    pub fn provider_base_url(&self) -> String {
        if !self.config.profile.base_url.trim().is_empty() {
            return self.config.profile.base_url.trim().to_string();
        }
        match std::env::var("PEARL_BASE_URL") {
            Ok(url) if !url.trim().is_empty() => url.trim().to_string(),
            _ => String::from("https://api.deepseek.com"),
        }
    }
}
