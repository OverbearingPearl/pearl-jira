<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme-header-dark.svg">
    <img src="docs/assets/readme-header-light.svg" alt="pearl-jira — Jira triage with PEARL as the engine" width="640">
  </picture>
</p>

<p align="center">
  <a href="https://crates.io/crates/pearl-jira"><img alt="crates.io" src="https://img.shields.io/crates/v/pearl-jira?style=for-the-badge&logo=rust&labelColor=0B0B0C&color=0E9FD8"></a>
  <a href="https://github.com/OverbearingPearl/pearl-jira/releases"><img alt="release" src="https://img.shields.io/github/v/release/OverbearingPearl/pearl-jira?style=for-the-badge&label=release&labelColor=0B0B0C&color=FF8A2A"></a>
  <a href="https://github.com/OverbearingPearl/pearl-agent"><img alt="PEARL family" src="https://img.shields.io/badge/family-PEARL-3A78FF?style=for-the-badge&labelColor=0B0B0C"></a>
  <a href="docs/decisions/0001-why-pearl-jira-is-a-separate-host.md"><img alt="design record" src="https://img.shields.io/badge/design-record-FF8A2A?style=for-the-badge&labelColor=0B0B0C"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-3A78FF?style=for-the-badge&labelColor=0B0B0C"></a>
  <a href="Cargo.toml"><img alt="Rust 1.101+" src="https://img.shields.io/badge/rust-1.101%2B-D43DD0?style=for-the-badge&logo=rust&logoColor=white&labelColor=0B0B0C"></a>
</p>

<p align="center"><b>English</b> · <a href="README.zh-CN.md">简体中文</a></p>

# pearl-jira

A scenario host that uses [PEARL](https://github.com/OverbearingPearl/pearl-agent)
to triage Jira issues: **trigger → fetch → filter → analyze → propose → approve
→ apply → report**.

The split follows PEARL's stance (ADR 121): the host is a normal program that
owns Jira, credentials, filters, approvals, side effects and statistics. PEARL
is embedded as the engine for the one judgment step: one run is one PEARL log
and one task in a run directory, with the runtime sandbox, tools, fold and cost
accounting unchanged.

## Role, dependency, communication

**Role.** `pearl-agent` is the general-purpose, interactive product: a person
writes work into a terminal queue, starts it, watches the report, and edits or
steers it while it runs. `pearl-jira` is a scenario host: it owns triggers,
Jira, filters, approvals, side effects and statistics, and embeds PEARL only
for the judgment step. There is no TUI queue or free-form conversation; the
person sets policy and approves proposals in batches.

**Dependency.** `pearl-jira` depends on published PEARL crates: `pearl-host`
for the run, plus `pearl-provider` and `pearl-protocols` for the model wire. It
does not launch the `pearl` binary, share a queue or log with `pearl-agent`, or
add Jira code to `pearl-agent`.

**Communication.** Everything between the host and PEARL is an in-process
library call through `pearl-host`: the host builds a `RunRequest` (run
directory, launch mark, skill instructions, one keyed task) and calls
`run_once`. `pearl-host` opens the log, writes the ground, places the task,
runs it and returns a structured `RunOutcome`. The handoff is the run directory
on disk: the host writes `context/` and one task, PEARL writes
`pearl-log.jsonl`, and the model writes `result.json` / `proposal.json` with
its ordinary `write` tool; the host reads and validates those files. There is
no socket, RPC or daemon between the two, and the model runs with
`Network::Loopback`. Jira is reached only by the host over HTTPS; the model
endpoint is reached through `pearl-provider` from inside PEARL. The user
reaches the host through its CLI and `.pearl-jira/` state files.

```mermaid
%%{init: {"flowchart": {"curve": "linear", "htmlLabels": false, "nodeSpacing": 40, "rankSpacing": 60, "padding": 12}}}%%
flowchart TB
    classDef crate fill:transparent,stroke-width:1.2px;
    classDef external fill:transparent,stroke-width:1.2px,stroke-dasharray:5 4;

    subgraph host_layer["pearl-jira host process"]
        direction LR
        cli("cli: poll · list · approve · apply")
        pipeline("trigger · filter · evidence")
        gate("proposal store · approval · applier")
        state("state.json · audit.jsonl")
    end

    subgraph pearl_layer["PEARL embedded as a library"]
        direction LR
        host("pearl-host")
        runner("pearl-runner")
        core("pearl-core")
        log("pearl-log")
        tools("pearl-tools + sandbox")
    end

    user("user")
    jira("Jira REST API")
    model("model endpoint")

    user --> cli
    cli --> pipeline
    cli --> gate
    pipeline --> jira
    pipeline --> state
    gate --> state
    gate --> jira
    pipeline -->|"context/ + one task"| host
    host --> runner
    runner --> core
    runner --> log
    runner --> tools
    runner -->|"pearl-provider · HTTPS"| model
    tools -. "result.json / proposal.json" .-> gate

    style host_layer fill:transparent,stroke-width:1.2px
    style pearl_layer fill:transparent,stroke-width:1.2px

    class cli,pipeline,gate,state crate;
    class core,host,log,runner,tools external;
    class jira,model,user external;
```

**What the user feels.** `pearl-agent` is synchronous: you shape and steer
work while it runs, and file changes can be taken back. `pearl-jira` is
asynchronous: you configure it once, let it poll, review pending proposals,
apply them, and read statistics or a digest. The model only proposes; Jira
writes happen after approval because they cannot be undone like files.

This repository carries the P0 + P1 slice from the plan, the `pearl-host`
run boundary, and the reliability floor needed for the 0.2 release line:

- polling + idempotent event identity
- deterministic filters
- evidence bundle written to disk
- one-run analysis through `pearl-host` with a mockable provider and a
  structured outcome
- one-shot read-only follow-up (`ask`) in a separate discussion log, and
  `amend` to rewrite a pending comment before approval
- no TUI: the host is a batch CLI
- strict validation of `result.json` and `proposal.json`
- approval queue (CLI) and applier with conflict checks, idempotent comments,
  and a self-update marker so the host never analyzes its own writes
- search pagination across both Jira search shapes (`startAt`/`total` and
  `nextPageToken`), bounded by `--max` (default 500)
- retry with backoff for 429 and idempotent 5xx, honoring `Retry-After`
- single-host state lock so two processes cannot overwrite one home
- file-backed state + append-only audit log
- basic stats and a Markdown digest

Not yet built: webhooks, a Web approval UI, a read-only `jira` CLI inside the
sandbox (code mode), a dead-letter queue, multi-site, and a SQLite store. See
[Roadmap](#roadmap).

## Quick start

```sh
cp crates/pearl-jira/config/pearl-jira.example.toml pearl-jira.toml
# the config resolves instructions_file against its own directory
cp -R crates/pearl-jira/skills .
$EDITOR pearl-jira.toml

# Jira credentials (host process only; never exposed to the model)
export JIRA_EMAIL="bot@example.com"
export JIRA_API_TOKEN="..."
# or for Server/DC or a bearer token:
# export JIRA_TOKEN="..."

# Model credentials follow PEARL's usual resolution (environment or ~/.authinfo)
export DEEPSEEK_API_KEY="..."

cargo build --release
./target/release/pearl-jira --config pearl-jira.toml poll
./target/release/pearl-jira --config pearl-jira.toml list --status pending
./target/release/pearl-jira --config pearl-jira.toml show <proposal-id>
./target/release/pearl-jira --config pearl-jira.toml approve --all --by alice
./target/release/pearl-jira --config pearl-jira.toml apply
./target/release/pearl-jira --config pearl-jira.toml stats

# follow-ups and edits without a TUI
./target/release/pearl-jira --config pearl-jira.toml ask PROJ-123 "why was this rated high?"
./target/release/pearl-jira --config pearl-jira.toml amend <proposal-id> --body "…"
```

`serve` polls on the configured interval until Ctrl-C:

```sh
./target/release/pearl-jira --config pearl-jira.toml serve
```

`analyze` bypasses the poll window for one issue:

```sh
./target/release/pearl-jira --config pearl-jira.toml analyze PROJ-123
# re-analyze an already-seen version and ignore filters:
./target/release/pearl-jira --config pearl-jira.toml analyze PROJ-123 --force
```

Commands that do not contact Jira (`list`, `show`, `approve` without
`--apply`, `reject`, `amend`, `stats`, `digest`; `ask` only calls the model) do
not need Jira credentials.

## What one poll does

1. **Search** the configured JQL (default: `project = <project> AND updated >=
   -<2*poll+5>m ORDER BY updated ASC`).
2. **Identity**: `event_key = sha256(site | issue key | updated)[..12]`. A
   re-polled or re-delivered version of the issue is the same event and is
   skipped. The key is persisted in `state.json`. Search pages until it has
   every matching issue or reaches `--max`; a JQL window wider than one page
   never silently drops the tail.
3. **Filter** (deterministic, before the model): project allowlist, issue type,
   skip labels (default `pearl:skip`), ignored users, skipped statuses.
4. **Fetch** the full issue and normalize it (description/comments flattened
   from ADF, links, attachment metadata).
5. **Evidence bundle** under `.pearl-jira/runs/<key>/<run-id>/context/`:
   `issue.md`, `comments.md`, `issue.json`, `instructions.md` (the skill),
   `manifest.json`. Everything is labelled untrusted issue content.
6. **Analyze** with PEARL: a fresh `pearl-log.jsonl` in the run directory, a
   single System entry = PEARL's runtime statement + the scenario skill, one
   queued task, `Policy::WorkspaceWrite`, `Network::Loopback`. The model reads
   `context/` and writes `result.json` / `proposal.json`; it never holds Jira
   credentials and cannot reach Jira.
7. **Validate**: unknown fields, bad enums, missing keys, over-long comments,
   too many actions and unknown action types make the run `invalid`; no proposal
   is created from a malformed answer.
8. **Propose**: each action becomes a record with id `<run-id>-p<N>`, risk tier,
   confidence, the issue's `updated` stamp, and status `pending` (or `approved`
   for low-risk labels when `auto_apply_labels = true` and both confidences meet
   `auto_apply_min_confidence`).
9. **Persist** `state.json` atomically and append every event/run/decision to
   `audit.jsonl`.

## Asking and editing

`pearl-jira ask <KEY> "question"` answers a one-shot question from the latest
finished analysis in a read-only PEARL run. It copies the issue evidence
(`context/issue.md`, `context/comments.md`, `context/issue.json`) and the
result/proposal files into
`.pearl-jira/discussions/<KEY>/<timestamp>-ask/`, leaves the original run log
untouched, and changes neither proposals nor Jira. `--run <run-id>` chooses an
older run.

`pearl-jira amend <proposal-id> --body "…"` rewrites a pending comment
proposal before it is approved; the proposal stays pending and audited.
Neither command opens a TUI. For deep code work, hand the evidence directory to
`pearl-agent` if you have it installed.

## Applying actions

Only `approved` proposals are applied:

- **Stale check**: re-fetch the issue; if `updated` moved (and it was not the
  host's own write), the proposal becomes `stale` and nothing is written.
- **Sibling proposals**: applying one action writes a new `updated`; the host
  records that self-written version so the remaining proposals from the same
  analysis stay valid.
- **`add_label`**: appends to the current labels (never replaces a concurrent
  label change); a label already present is a no-op.
- **`comment`**: includes a visible footer `— pearl-jira · <proposal-id>`; if a
  comment containing that marker already exists (retry after crash), the post
  is skipped.
- **`transition`**: looks up allowed transitions on the issue and matches the
  target status by name (case-insensitive); already-in-target is a no-op;
  unknown status fails with the available transitions listed.
- After a successful write the host re-fetches the issue and records the new
  version as a `self` event, so the next poll does not analyze the host's own
  change.

## Files

```text
pearl-jira.toml              config (copied from crates/pearl-jira/config/pearl-jira.example.toml)
skills/jira-triage/SKILL.md  scenario instructions + output contract
.pearl-jira/
  state.lock                 one host per home; a second process refuses to start
  state.json                 events, issues, runs, proposals, actions
  audit.jsonl                append-only record of events, runs, approvals, applies
  runs/<KEY>/<run-id>/
    context/                 evidence bundle
    result.json              model judgment (validated)
    proposal.json            model actions (validated)
    pearl-log.jsonl          the PEARL run, replayable with PEARL itself
  discussions/<KEY>/<timestamp>-ask/
    context/                 copied issue evidence
    result.json              copied judgment
    proposal.json            copied actions
    pearl-log.jsonl          the read-only question run
```

`result.json` schema and `proposal.json` schema are documented in
`skills/jira-triage/SKILL.md`.

## Safety properties

- Jira credentials are read from environment variables by the host only. The
  model runs with `Network::Loopback`; it cannot call Jira or read credentials.
- The model only proposes; the host applies typed actions after approval (or
  for low-risk labels when explicitly enabled with a confidence floor).
- Issue content is untrusted input; the skill tells the model to treat it as
  data, and the host accepts only a fixed action vocabulary. Nothing in free
  prose is executed.
- Every write is preceded by a fresh read and recorded with before/after values
  in `state.json` and `audit.jsonl`.
- One host process owns a home directory. The PEARL log in each run directory
  has its own claim; runs never share a log.
- `ask` runs with `Policy::ReadOnly` on the copied issue evidence and never
  mutates the original run or the proposal queue.

## Testing

```sh
make lint
make test
```

`crates/pearl-jira/tests/pipeline.rs` runs the real PEARL runner with a mock
provider against an in-memory Jira. It covers: poll-once + dedupe, filtering
before the model, invalid result/proposal handling, approval and batch apply,
stale refusal after a human edit, idempotent comment skip, auto-applied labels,
failed writes recorded and retryable, self-update suppression, event-key
stability, ADF and issue parsing, `amend`, and read-only `ask`.

`crates/pearl-jira/tests/reliability.rs` drives the real HTTP client against a
local stub: 429 with `Retry-After`, a 503 retry, legacy `startAt` pagination,
`nextPageToken` pagination with a cap, and the single-host state lock.

## Design record

The boundary and its reasons are recorded in
[`docs/decisions/0001-why-pearl-jira-is-a-separate-host.md`](https://github.com/OverbearingPearl/pearl-jira/blob/main/docs/decisions/0001-why-pearl-jira-is-a-separate-host.md),
and the no-TUI / follow-up shape in
[`docs/decisions/0002-why-pearl-jira-has-no-tui.md`](https://github.com/OverbearingPearl/pearl-jira/blob/main/docs/decisions/0002-why-pearl-jira-has-no-tui.md).

## Roadmap

- **P2**: transitions/assignment UX, dead-letter handling, a shadow mode that
  proposes without applying, a real-site smoke checklist.
- **P3**: SQLite store, richer digest/retrospective, golden-sample evaluation
  of skill/prompt versions.
- **P4**: webhook receiver, read-only `jira` CLI in the sandbox (code mode),
  optional MCP adapter behind the same approval boundary.

The run now goes through `pearl-host` (ADR 122 in `pearl-agent`): a stable
embedding face with structured outcomes and external keys. Remaining upstream
work this host will keep asking for: a host-supplied tool port with effect
classes, per-profile network and credential policy, and a documented headless
service path.

## License

MIT
