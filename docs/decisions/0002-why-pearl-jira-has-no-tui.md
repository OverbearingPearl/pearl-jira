# 2. Why pearl-jira has no TUI

Date: 2026-12-18

## Status

Accepted.

## Context

A person reviewing a triage proposal sometimes wants to ask a follow-up — why
this severity, what should the reporter be asked, what changed in the linked
issue. `pearl-agent` already has a queue surface for interactive work, and
copying that surface into a second host would teach users another key map and
give the family a second screen to maintain. Approval itself is a list and a
batch decision, not a long-running editing session.

## Options considered

- **Build or copy a TUI for pearl-jira.** A second screen, key map and test
  suite; mostly used to read a proposal and approve it, which the CLI already
  does. Non-technical approvers would still need a browser, not a terminal.
- **Share pearl-agent's TUI.** The queue surface is shaped around composing
  and steering tasks, not reviewing proposals, and pulling it in couples the
  Jira host to the interactive product's release and dependencies.
- **No TUI: batch CLI plus a one-shot read-only question command.** Chosen.
  The primary path stays `poll` → `list` → `show` → `approve` → `apply` →
  `digest`. `ask <KEY> "question"` runs a read-only PEARL task over a copied
  evidence bundle in its own discussion log; `amend` edits a pending comment
  directly. Deep code exploration is handed to `pearl-agent` when installed.

## Decision

`pearl-jira` never opens a terminal surface and never depends on `pearl-tui`.
Its human interface is the CLI. `ask` is non-interactive, read-only, keeps a
separate `discussions/<KEY>/<timestamp>-ask/` directory and cannot change the
proposal queue or Jira. `amend` changes only the body of a pending comment and
stays inside the approval and audit path. If a browser-based approval view is
ever needed, it is a local Web page for reviewers, not a TUI copy.

The run itself goes through `pearl-host` (ADR 122 in `pearl-agent`), which
gives this host a stable one-run boundary and structured outcome without the
TUI stack.

## Consequences

Users learn one `pearl-agent` TUI at most, and a `pearl-jira` operator never
needs it. There is one screen implementation to maintain across the family.
Follow-up questions cost one command, not a mode switch, and they cannot
accidentally write anything.

Cost: `ask` is one question per invocation; a long back-and-forth needs
several calls (or the user moves to `pearl-agent`). Non-CLI approvers are not
served until a Web view exists, and that view is deliberately deferred until
a real team asks for it.
