# 1. Why pearl-jira is a separate host

Date: 2026-12-17

## Status

Accepted.

## Context

Jira triage is a workflow: an event arrives, the host fetches the issue,
filters deterministically, asks a model for a judgment, collects proposed
actions, waits for approval, applies them, and records statistics. PEARL is a
queue-centric agent harness: its value is the queue, the replayable log, fold,
cost accounting and the OS sandbox. It has no Jira client, no scheduler, no
approval store and no business rules, and ADR 121 deliberately kept its prompt
short and its workspace single.

Putting Jira support inside `pearl-agent` would couple vendor APIs, credentials
and changing team policy to the product, reverse the simplification of ADR
121, and give the interactive surface responsibilities it does not own. A
generic workflow engine in PEARL would be the same mistake with a larger
vocabulary.

## Options considered

- **Build Jira support into `pearl-agent`.** Fast for one path, but makes the
  core product carry Jira-specific state, credentials, prompts and release
  cadence, and reopens the harness process ADR 121 removed.
- **Let the model orchestrate the whole pipeline with MCP tools.** Attractive
  for connectors, but it moves triggers, filtering, approvals and side effects
  into the model. External writes are not revertible like file writes, and the
  pipeline becomes hard to audit or test deterministically.
- **A separate host crate that embeds PEARL for the judgment step.** Chosen.
  The host owns triggers, Jira, filters, approvals, application and reporting;
  PEARL owns one run: queue, log, sandbox, tools, fold and cost.

## Decision

`pearl-jira` is a separate repository and crate. Its host process is the only
holder of Jira credentials and the only writer to Jira. One analysis is one
PEARL run in a run directory: a fresh log, one queued task, a short runtime
statement plus the scenario skill as the single System entry, the evidence
bundle as workspace files, and `Network::Loopback`.

The model produces two validated files, `result.json` and `proposal.json`,
through PEARL's ordinary `write` tool. Only typed actions exist (`add_label`,
`comment`, `transition`). Every action is stored with the issue's `updated`
stamp and applied only after approval (low-risk labels may be auto-applied
when a profile explicitly enables it with a confidence floor). The applier
re-reads the issue, refuses stale proposals, records its own writes as `self`
events so the next poll does not analyze them, and uses a visible marker to
make comment retries idempotent.

Events are identified by a hash of site, issue key and `updated`, persisted in
a file-backed state store guarded by a single-host lock. Search pages through
the old `startAt`/`total` and newer `nextPageToken` shapes, and retries 429 and
idempotent 5xx responses with backoff and `Retry-After`.

## Consequences

PEARL gains a real consumer without growing workflow code. A Jira rule, skill
or credential change ships in the host repository; a PEARL change reaches it
through the embedded crates. The model can never write to Jira directly, so a
prompt injection in an issue stays data rather than an action.

The host embeds PEARL's current public crates directly, so upstream API changes
must be followed here. The general primitives this host wants from PEARL (a
stable embed host API with structured outcomes, external keys on queue nodes,
a host-supplied tool port with effect classes, and per-profile network and
credential policy) stay upstream work driven by this consumer.

Cost: two release streams to keep in step, and a Jira integration that needs a
real-site smoke test before every minor release. The approval step keeps the
human in the loop, so autonomous transitions remain out of scope for now.
