# TUI Nonblocking Workspace Transport Design

**Date:** 2026-08-10
**Status:** Approved for implementation under the operator's standing instruction to continue the TUI defect campaign without additional approval prompts
**Tracker:** TUI-014

## Problem

The chat TUI currently performs every workspace operation synchronously on the
terminal thread:

- the initial workspace projection;
- the 200 ms periodic projection refresh;
- selected-task persistence;
- typed action dispatch; and
- the authoritative refresh after an accepted action.

The production driver starts a new OS thread and Tokio runtime for each IPC
request, then immediately joins that thread. The extra thread therefore does not
make the TUI asynchronous. Input polling, resize handling, rendering, paste, and
terminal exit all stop until the request returns.

The daemon response timeout is 10 seconds, but that is not an end-to-end UI
bound. Windows pipe open and legacy identity checks have separate retry windows;
Unix connect/write and the outer thread join are not comprehensively bounded;
and compound actions can perform multiple sequential IPC requests. TUI-014 must
therefore remove blocking workspace I/O from the terminal thread rather than
merely shorten one timeout.

## Requirements

1. No workspace driver method may execute on the terminal input/render thread.
2. While any workspace request is delayed, Resize, local navigation, composer
   editing, Paste, redraw, and Quit remain usable within the existing 50 ms input
   poll bound.
3. The initial projection uses a truthful read-only loading presentation so a
   slow initial IPC call does not leave an unresponsive blank alternate screen.
4. Durable mutations and selected-task writes are admitted at most once and are
   never retried automatically by the transport.
5. Only one workspace operation is outstanding. Periodic refreshes coalesce
   instead of accumulating behind a slow request.
6. An accepted mutation remains exclusive through its immediate authoritative
   refresh. No later mutation may use the pre-acceptance projection.
7. A composer draft is cleared only after durable acceptance and only when its
   exact buffer and target still match the submitted checkpoint.
8. Task-selection failure restores durable selection authority without erasing
   composer or target edits made while persistence was pending.
9. Raw projections retain the existing validate, authority-fingerprint,
   terminal-sanitize, and state-reconcile order.
10. Refresh failure is recoverable read-only degradation. A mutation or selection
    whose admitted outcome becomes unknown remains sticky read-only for the TUI
    session.
11. Refresh cadence restarts from completion time, not request start time.
12. Terminal restoration never waits for a blocked workspace worker.
13. Tests use deterministic fakes only: no real provider, daemon, socket, pipe,
    wall-clock sleep, or network dependency.

## Scope

This milestone covers the chat workspace runtime and its CLI workspace transport.
It does not change daemon persistence, provider execution, approval authority,
worktree policy, command idempotency, or audit semantics.

The following remain separate tracked work:

- TUI-017 cold daemon command-consumer readiness;
- TUI-019 legacy administration responsiveness;
- TUI-020 provider-turn progress projection;
- TUI-025 durable history pagination and cursor use; and
- daemon-side atomic `AllRunning` fan-out.

The transport continues to carry the existing typed workspace actions. It does
not invoke providers directly and does not open SQLite or worktrees.

## Options Considered

### 1. Persistent bounded transport actor — selected

`orchestrator-tui` defines a vendor-neutral request/completion contract.
`orchestrator-cli` implements that contract with one named worker thread, a
capacity-one request channel, and a typed completion channel. The terminal loop
only performs nonblocking channel operations.

This preserves the reducer, renderer, terminal guard, and synchronous daemon
client boundary while establishing ordering, backpressure, and deterministic
test seams.

### 2. Convert the entire TUI to Tokio

An async driver plus `tokio::select!` and Crossterm event streams would provide a
single async runtime, but it would replace the terminal lifecycle, public driver
surface, generic backend tests, and event source together. That regression
surface is disproportionate to TUI-014 and would add Tokio responsibility to the
presentation crate.

### 3. Spawn one detached thread per operation

Returning instead of joining would be a small diff, but a 5 Hz refresh loop could
create unbounded threads. It would not provide single-flight refresh, mutation
serialization, completion correlation, or safe shutdown. It moves rather than
solves the ordering problem.

### 4. Shorten the IPC timeout

A shorter timeout still freezes the terminal, incorrectly couples product
correctness to host speed, and does not bound connect/write or compound actions.
It is not a solution.

## Architecture

```text
Crossterm event / Resize / Paste
              |
              v
      pure WorkspaceState reducer
              |
              v
          typed UiEffect
              |
              v
  nonblocking WorkspaceTransport::submit
              |
       bounded request channel (1)
              |
              v
  CLI-owned named workspace worker
              |
       synchronous WorkspaceDriver
              |
       existing typed daemon IPC
              |
              v
       typed completion + operation ID
              |
  WorkspaceTransport::try_completion
              |
              v
 validate -> fingerprint -> sanitize -> reconcile -> render
```

### TUI transport contract

The presentation crate exposes vendor-neutral transport types:

- `WorkspaceRequest::Refresh(WorkspaceCursor)`;
- `WorkspaceRequest::Dispatch(WorkspaceAction)`;
- `WorkspaceRequest::SelectionChanged(Option<String>)`;
- a monotonically increasing `WorkspaceOperationId`; and
- matching typed `WorkspaceCompletion` values containing the driver result.

`WorkspaceTransport::submit` must be nonblocking and returns an operation ID only
after the request enters the bounded mailbox. `try_completion` must never wait.
Every completion carries the exact operation ID and kind. An unknown or mismatched
completion is a transport protocol failure and is classified according to the
operation whose authority is pending.

The existing synchronous `WorkspaceDriver` remains the worker-side adapter. This
keeps daemon/SQLite details out of `orchestrator-tui` and provides a small fake
surface for actor tests.

### CLI actor

The CLI creates one transport actor after `SqliteWorkspaceDriver::connect` and
keeps it across workspace/administration re-entry. The worker executes requests
strictly FIFO. The actor itself also records at most one outstanding operation,
so direct misuse cannot fill a hidden queue.

Production IPC no longer creates a child thread and immediately joins it. The
workspace worker is already outside Tokio's application thread, so it owns the
blocking bridge to `DaemonClient`. The existing separated executable/argument and
typed JSON IPC contracts remain unchanged.

There is no transport-level retry. This is required because not every daemon
operation is safely replayable even when some submitted commands carry an
idempotency key.

## Runtime State Machine

The terminal runtime has at most one pending operation:

- `InitialRefresh`;
- `PeriodicRefresh`;
- `Dispatch`, including the prepared action and composer checkpoint;
- `PostDispatchRefresh`; or
- `Selection`, including the prior selection and composer checkpoint.

At loop entry, the runtime applies a matching completion, starts a due refresh
only when idle, renders dirty state, then polls input for at most 50 ms. Local
events are always processed on the terminal thread. A response arriving during
one poll is observed on the next loop boundary.

When a periodic deadline passes while another request is pending, the deadline is
coalesced. It does not enqueue another refresh. A completed refresh records the
completion time as the next cadence origin.

### Initial loading

The runtime starts `InitialRefresh` without waiting and renders a static valid
snapshot marked daemon offline and read-only with truthful loading copy. It does
not reconcile that placeholder into retained `WorkspaceState`; therefore a draft
or selection retained across administration is not erased by the placeholder.

Resize, help/local overlays, composer editing, Paste, and Quit remain available.
Persistent actions and administration are rejected with pending/read-only
feedback until the initial projection is authoritative. Initial transport or
validation failure retains the existing fatal session-entry result and restores
the terminal.

### Dispatch

Submitting a typed mutation records the exact composer buffer, cursor position,
and composer target. A second mutation, selection commit, or administration exit
while it is pending is not admitted and receives truthful feedback; the draft is
preserved.

Completion handling is:

- `Accepted`: conditionally clear the unchanged composer, apply feedback, and
  immediately admit `PostDispatchRefresh`;
- `Rejected`: apply feedback, remain online, and permit an explicit retry; or
- driver/protocol disconnect after admission: retain the draft and latch sticky
  mutation uncertainty.

The runtime remains exclusive during `PostDispatchRefresh`. A valid projection
releases the operation. A failed or invalid projection degrades read-only before
another mutation can be admitted.

### Selection persistence

Selection movement becomes an explicit typed persistence effect. The reducer does
not visibly clear `/tasks` while the save is pending. Success conditionally clears
that command only if the exact composer checkpoint is unchanged.

Failure restores the previous task ID/index only. It never restores an old
composer buffer or composer target over newer input. Additional selection commits
are blocked while any operation is pending; task-switcher preview movement remains
local.

### Busy local behavior

The following remain local and responsive while an operation is pending:

- Resize and layout/latch reconciliation;
- composer typing, cursor movement, and Paste;
- focus and non-authoritative view/overlay navigation; and
- Quit, including the dirty-draft two-step confirmation.

Actions that require durable or refreshed authority are not queued for later.
The user must explicitly retry after the current operation completes. This avoids
executing an action against a projection the user has not yet seen.

## Failure Classification

| Failure point | Classification | Result |
| --- | --- | --- |
| actor creation before terminal entry | definite local failure | return error; raw mode is never entered |
| request mailbox rejects before admission | definite local failure | preserve draft/selection and degrade unavailable/read-only |
| initial refresh result or validation fails | entry failure | restore terminal and return escaped error |
| periodic/post-accept refresh fails or is invalid | recoverable refresh uncertainty | keep last valid view, remove mutation authority, recover only on valid refresh |
| admitted dispatch/selection returns transport error | mutation uncertainty | sticky read-only until exit/re-entry |
| completion channel disconnects after mutation admission | mutation uncertainty | sticky read-only; never retry |
| completion ID/kind mismatches a mutation | protocol uncertainty | sticky read-only; never apply the payload |
| completion ID/kind mismatches a read | refresh uncertainty | ignore payload and degrade read-only |
| `DispatchOutcome::Rejected` | authoritative rejection | show feedback; remain writable when snapshot permits |

All driver and protocol error text continues through the existing terminal-text
escaping boundary.

## Terminal and Shutdown Semantics

The TUI owns all terminal state; the actor never writes to the terminal or
`WorkspaceState`. Quit is a client exit, not a daemon task cancellation.

`run_workspace_session` returns through the existing `TerminalGuard`, restoring
bracketed paste, alternate screen, and raw mode before the CLI owner drops the
transport. Actor channel drop is nonblocking. If a driver call is still in flight,
the named worker is detached rather than joined on the terminal path; a late send
finds the completion receiver closed and cannot mutate abandoned UI state.

Administration is entered only while the actor is idle, so the same actor and
`WorkspaceState` can be reused without a stale completion crossing the boundary.
Quit during a pending request is allowed and does not claim that an admitted
mutation was cancelled.

## Deterministic Test Strategy

### TUI runtime

A manual transport and virtual event clock control request completion without
threads, sleeps, sockets, or providers. A recording backend associates flushes
with virtual time and size. Tests cover:

1. delayed initial refresh still renders loading, resizes, and quits;
2. delayed periodic refresh permits focus/input/resize and remains single-flight;
3. delayed dispatch permits editing/resize/quit and is admitted once;
4. a late accepted dispatch preserves a draft edited after submission;
5. accepted dispatch keeps mutation blocked through delayed post-refresh;
6. post-accept refresh failure degrades before another submit;
7. rejected dispatch permits explicit retry;
8. dispatch disconnect remains sticky across later valid projections;
9. delayed selection remains responsive and success conditionally clears `/tasks`;
10. selection failure restores only task authority and preserves newer draft/target;
11. refresh cadence restarts 200 ms after completion with no queued ticks;
12. wrong/stale IDs and completion kinds fail closed; and
13. Quit drops late completion authority without waiting.

Existing synchronous driver tests use an immediate test transport adapter so the
large reducer/render safety suite retains its current assertions.

### CLI actor

Channel-gated fake drivers prove, by ordering rather than elapsed-time assertions,
that:

- submission returns before a blocked driver completes;
- exactly one request is outstanding;
- completion preserves ID, kind, and result;
- a dropped completion consumer lets a late worker exit cleanly; and
- a worker panic/disconnect is reported without blocking the caller.

All automated tests remain fake-only as required by repository policy.

## Acceptance Criteria

- No production `WorkspaceDriver` method is called from the terminal loop.
- Initial, periodic, selection, dispatch, and post-dispatch delays cannot prevent
  local input/render/Resize/Quit progress.
- Actor ingress is bounded, single-flight, FIFO, and non-retrying.
- Composer, selection, validation, degradation, and terminal restoration contracts
  above are covered by deterministic tests.
- Linux PTY and Windows ConPTY CI execute the actual `colay` test-fixture binary
  through a blocked initial refresh; harness self-tests alone are not acceptance
  evidence for the product path.
- TUI-014 is changed from `deferred` to `verified` only after focused Windows
  source tests, repository fmt/Clippy/full-workspace gates, supported-runner PR
  CI, merge, nightly publication, and clean-installed WSL PTY evidence pass.
- TUI-017, TUI-019, TUI-020, and TUI-025 remain accurately deferred.
