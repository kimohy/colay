# Colay

[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)

## Install

Requires Node.js 22 or newer. Install the stable channel (the default) with:

```text
npm install --global @kimohy/colay
colay --version
```

Beta and nightly channels are available when you explicitly opt in:

```text
npm install --global @kimohy/colay@beta
npm install --global @kimohy/colay@nightly
```

Colay currently supports Windows x64, macOS Apple Silicon (ARM64), and Linux
x64. The Linux x64 package contains a musl-linked binary and deliberately has
no npm `libc` selector, so it can install on both musl and glibc Linux hosts.
For beta and stable builds without Node.js, download the matching archive from
[GitHub Releases](https://github.com/kimohy/colay/releases). Nightly workflow
artifacts expire after 14 days; npm is the normal way to install a nightly.

Colay is a local-first enterprise orchestrator for approved Codex CLI, Claude Code, Antigravity CLI (`agy`), and Gemini CLI installations. Agy and Gemini are independent providers and remain available together. Colay selects a provider and logical model profile, records why it made that decision, preserves work in isolated Git worktrees, and can resume from a vendor-neutral checkpoint after a provider becomes unavailable.

The orchestrator never rotates identities, bypasses quotas, scrapes usage pages, extracts credentials, purchases credits, or calls unofficial provider endpoints. Provider inference is performed only by the official CLIs with their existing authenticated state. Tests use fake binaries and consume no provider credit.

## Commands

```text
colay init
colay daemon {start|status|stop|restart}
colay run "<task>"
colay run --task-file task.json
colay run --plan-only "<task>"
colay status [--json]
colay providers [--json]
colay providers {enable|disable} <provider>
colay profiles [--json]
colay profiles set <provider> <profile> --model <id> [--effort low|medium|high]
colay profiles reset <provider> <profile>
colay usage [--json]
colay usage override <provider> --entered-by <audit-identity> [--used N] [--limit N] [--remaining N]
colay handover <task-id> --to <provider>
colay pause <task-id>
colay resume <task-id>
colay cancel <task-id>
colay explain-routing <task-id> [--json]
colay checkpoint <task-id> [--json]
colay doctor [--json]
colay compatibility [--json]
colay migrate {status|plan}
colay migrate apply [--dry-run]
colay migrate rollback plan [--backup <local-backup>]
colay migrate rollback apply --plan-hash <sha256> --approved-by <identity>
colay rollback plan --to <version>
colay rollback apply --to <version> --plan-hash <sha256> --approved-by <identity>
colay tui [task-id]
```

`colay run` is a conversation-first compatibility entry point. It can answer or interview in a
non-Git directory and does not create a writable task merely because the command was submitted. A
complete candidate can be promoted only by a later explicit approval of its exact sealed revision;
that promotion requires a Git repository with a valid base commit and no unresolved merge, rebase,
cherry-pick, revert, or bisect operation. `run --plan-only` starts the same bounded read-only
provider conversation and persists its interview, requirement, and planning evidence in the
user-global workspace partition. Its additional promotion fence means the invocation does not
create a task or worktree, request writable execution, or require a Git base commit.

`colay tui` is the primary durable chat workspace. It starts or reconnects to
the user daemon, registers the current workspace, restores the latest session and selected task, and shows
a text-only task list, conversation timeline, inspector, attention queue, and
explicit composer target. The daemon continues after the TUI closes.

Every session-level message first goes to one eligible official CLI through an
explicitly read-only sandbox and conversation adapter. The adapter returns one strict
outcome: a completed answer, an interview question with an immutable partial
requirement revision, a complete worktree-task candidate, or redacted attention.
Answers and interviews never create tasks, attempts, leases, or worktrees. A
complete candidate is planned and repository-validated, but still creates no
task until the operator approves the exact current revision and hashes.

The wide layout has three panes; medium terminals hide the inspector, narrow
terminals show one selected primary view, and terminals smaller than `60x8` show
read-only compact status with the actual missing dimension. Focus starts in the
Composer, so normal text, `/`, `?`, and `q` can be typed immediately. Use
Left/Right/Home/End plus Backspace/Delete to edit by Unicode grapheme. Bracketed
paste is accepted only by the active Composer or command editor, normalizes
newlines and tabs to spaces, never submits, and warns if the safe 4,096-byte
limit truncates it; other panes and overlays ignore paste. Compact `TooSmall`
mode also ignores paste, preserves any hidden draft, and reports the missing
dimensions instead of dispatching. Every paste event, including an ignored or
no-op paste, cancels a pending dirty-draft `Ctrl+C` quit confirmation and clears
only that confirmation's warning. Feedback replacement, reconciliation, and
resize do the same. Outside the Composer,
`/` opens commands, `?` or `F1` opens help, and `q` exits. `Ctrl+C` exits
immediately only with an empty draft; a non-empty draft requires a second
consecutive `Ctrl+C` after the complete `[WARN] Ctrl+C again: discard draft`
message is visible. Compact geometry smaller than `38x3` cannot show that
message through every overlay, so it never arms the destructive `Ctrl+C` latch;
resize first, or use explicit `q` to exit. `Esc` exits when no Cancel confirmation
is open; with Cancel open, the first `Esc` closes it and the next exits.

Use `Tab`/`Shift+Tab` to traverse panes, `Ctrl+P` or `/tasks` to switch tasks,
`Ctrl+O` for the overview, `Ctrl+L` for the Loaded Log, and `Ctrl+T` to change the
Composer target. Arrow keys plus `j`/`k` navigate task and picker selection;
exact review documents use arrow keys, PageUp/PageDown, Home, and End. Selecting
a task never silently retargets the Composer. Picker authority changes only on
an unmodified commit key; modified Enter, digit, `o`, or `a` input cannot commit
a preview. `/cancel` opens a confirmation for
the exact selected task; only a subsequent unmodified `y` cancels, while `n` or
Esc closes it. `/tasks` clears its own command only after a task selection is
committed; `Ctrl+P` preserves unrelated draft text, and persistence failure
restores the exact draft and cursor. `/admin` opens the preserved five-panel
administration dashboard with freshly reloaded layered configuration and returns
to chat without losing the explicit target. The Loaded Log renders
at most 100 messages from the current loaded projection and anchors its visible
content to the newest wrapped tail. Conversation also bounds each rendered tail
to 100 logical entries. Separate notices identify the Conversation or Loaded Log
entry cap, local wrapped-row clipping, and older durable history; no notice
promises load-on-scroll pagination.

`colay daemon start` is idempotent while its user-global owner lease is healthy; one process serves
all registered workspaces in that native OS user environment.
The TUI performs daemon reconnect on startup. A stopped or stale daemon leaves
the timeline readable but disables messages and task controls until
`colay daemon restart`; it never opens a network listener. Messages are
redacted before durable command submission and again before conversation
projection.

Refresh uncertainty is fail-closed. Inline Inspector content is rendered only
for the current selection. After a valid writable refresh, the TUI restores the
authoritative Inspector selection (including an authoritative absence), clears
any stale list index, and does not persist a local preview as authority.

For compatibility, `/plan` can explicitly revalidate the newest session-level goal,
but it cannot bypass the provider interview or create approval authority without a
complete latest requirement revision. Normally the conversation adapter requests
planning automatically after requirements are complete. The daemon requires one bounded JSON graph, validates its DAG,
providers, profiles, concurrency, write-scope isolation, verification plan, Git
readiness, and base commit, then seals those results without creating a task or
worktree. `/approve` shows the requirement revision, validation hash, base
commit, checks, exact proposal hash, nodes, dependencies, scopes,
providers/profiles, risks, and proposed parallelism. Only `y` submits typed
approval for that exact authority;
`n`/`Esc`, an offline daemon, an invalid plan, or a changed hash fails closed.
Chat text such as "yes" has no approval authority. A newer user message or a
changed Git `HEAD` invalidates the pending approval. Review readiness is bound to
a private digest of the raw authority and document computed before presentation
sanitation. Raw terminal controls are never retained in the presentation
snapshot, but a raw-control/literal-text display collision still invalidates the
review latch.

No writable task before approval is a hard boundary. Exact approval atomically
materializes the graph as queued session tasks. The daemon then claims only
dependency-ready tasks, enforcing exact global/provider limits and normalized
write-scope ownership in SQLite. Independent tasks run concurrently through
official CLI adapters in separate Git worktrees and reach `completed` only
after sealed checkpoint evidence and independent verification.

Phase 3 established the exact proposal-hash approval boundary, Phase 4 added
bounded parallel execution, and Phase 5 completes the approved-result workflow
without weakening either boundary.

Send `@task-<id> ...` to create an ordered durable instruction for one current
graph task, or `@all ...` to fan out separately auditable instructions. Task
selection still never changes the composer target. After intended sources are
completed and verified, `/integrate` creates a read-only sealed preview. Its
card displays the exact SHA-256 hash, base, ordered evidence, changed paths,
blockers, and dedicated destination. `/approve` requires `y` for that exact
preview; every source is revalidated before application only to the retained
`.colay/integration/<batch-id>` worktree. `/resolve` turns a resolvable overlap
or application failure into one auditable task whose result requires a new
preview and approval. Merge to the user's branch, push, publication, automatic
cleanup, and chat `/retry` remain unavailable. Use `colay resume <task-id>` to
restart an existing non-terminal task, including one persisted in `planned`, without
creating a second task identity.

## Model profiles

Colay analyzes each task and automatically selects `economy`, `standard`, or `premium`; users do not choose a model per run. The built-in mappings below are current as of 2026-07-20:

| Provider | Economy (`low`) | Standard (`medium`) | Premium (`high`) |
| --- | --- | --- | --- |
| Codex | `gpt-5.6-luna` | `gpt-5.6-terra` | `gpt-5.6-sol` |
| Claude | `claude-haiku-4-5` | `claude-sonnet-5` | `claude-fable-5` |
| Agy | `gemini-3.5-flash-low` | `gemini-3.5-flash-medium` | `gemini-3.1-pro-high` |
| Gemini | `gemini-3.1-flash-lite` | `gemini-3.5-flash` | `gemini-3.1-pro-preview` |

Inspect effective settings with `colay profiles` or `colay profiles --json`. Administrators can override one entry with `colay profiles set <provider> <profile> --model <id> [--effort low|medium|high]`, and remove the writable-layer override with `colay profiles reset <provider> <profile>`. Reset reveals the compiled or lower-precedence value; it does not delete it. The TUI exposes the same matrix and editor under `f:profiles`.

Layered TOML remains supported for managed deployments. A configured model must also be available to the installed official provider CLI and the authenticated account; a preset does not grant model access.

Agy defaults to priority `80`, between Claude (`90`) and Gemini (`70`). Its official CLI is invoked with bounded plain-text output using `--print`, an explicit safe mode, and `--sandbox`; Colay never adds `--dangerously-skip-permissions`. Agy quota usage remains unknown unless an administrator configures an approved usage probe or records a manual override.

## Configuration

Colay resolves versioned TOML configuration in this order, with later layers overriding earlier ones:

```text
compiled defaults
< $COLAY_HOME/config.toml
< <repository>/.colay/config.toml
< $COLAY_CONFIG
< --config
```

`COLAY_HOME` defaults to `~/.colay` on Unix and `%USERPROFILE%\.colay` on Windows. Configuration files are partial overrides: tables merge by key, while arrays replace the lower-precedence array rather than concatenate. Every loaded file must declare the supported `config_version`. Absent automatic layers are ignored, but normal runtime commands fail when an explicitly selected `$COLAY_CONFIG` or `--config` file is missing. `init` is the creation-path exception: it treats a missing explicit selector as the destination for its new minimal override.

Durable orchestration state uses one user-global SQLite database per native OS user environment,
with every encountered directory isolated by `workspace_id`. Windows and WSL therefore use
separate native state roots. A repository `.colay/config.toml` is only an optional policy override;
a legacy `.codex/orchestrator/config.toml` is discovered without moving its state. If automatic
discovery finds both policy files, Colay fails closed until `--config` explicitly selects one.
`init` writes a minimal configuration override safely. `run --plan-only` initializes persisted
conversation and planning state in the global workspace partition, while its promotion fence keeps
writable task/worktree tables empty. Start from [`config.example.toml`](config.example.toml).

See [`docs/architecture.md`](docs/architecture.md), [`docs/security.md`](docs/security.md), [`docs/operations.md`](docs/operations.md), [`docs/compatibility.md`](docs/compatibility.md), [`docs/testing.md`](docs/testing.md), and [`docs/release.md`](docs/release.md) for the implemented boundary and current limitations.
