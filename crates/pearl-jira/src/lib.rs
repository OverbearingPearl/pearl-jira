//! pearl-jira — a scenario host around PEARL.
//!
//! The host owns triggers, the Jira client, filters, approvals, applying
//! actions and reporting. PEARL owns the judgment loop: queue, log, fold,
//! sandbox and tools.

pub mod analyze;
pub mod config;
pub mod evidence;
pub mod filter;
pub mod host;
pub mod jira;
pub mod model;
pub mod store;
pub mod validate;
