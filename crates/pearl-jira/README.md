# pearl-jira

A scenario host that uses [PEARL](https://github.com/OverbearingPearl/pearl-agent)
to triage Jira issues: trigger → fetch → filter → analyze → propose → approve
→ apply → report.

PEARL is embedded as the engine for the judgment step; the host owns Jira,
filters, approvals, side effects and reporting. It does not use PEARL's TUI
queue or launch the `pearl` binary: the host calls `pearl-host::run_once` in
process and hands a run its evidence files on disk.

The full architecture, role split, commands, configuration and design record
live in the repository README:
<https://github.com/OverbearingPearl/pearl-jira#readme>.

## Install

```sh
cargo install pearl-jira
```

## Start

From the repository, copy `crates/pearl-jira/config/pearl-jira.example.toml`
to `pearl-jira.toml` and `crates/pearl-jira/skills/` beside it, then set the
Jira and model credentials:

```sh
# Jira: JIRA_EMAIL + JIRA_API_TOKEN, or JIRA_TOKEN for a bearer/PAT token
# Model: the usual PEARL resolution (environment or ~/.authinfo)
pearl-jira --config pearl-jira.toml poll
pearl-jira --config pearl-jira.toml list --status pending
pearl-jira --config pearl-jira.toml approve --all --by alice
pearl-jira --config pearl-jira.toml apply
```

The model only proposes; Jira writes happen after approval. Commands that do
not contact Jira (`list`, `show`, `approve` without `--apply`, `reject`,
`amend`, `stats`, `digest`; `ask` only calls the model) need no Jira
credentials.

Part of the [PEARL](https://github.com/OverbearingPearl/pearl-agent) family.

## In the family

- **Built on:** `pearl-host`, `pearl-protocols`, `pearl-provider`.
- **Used by:** nobody.
