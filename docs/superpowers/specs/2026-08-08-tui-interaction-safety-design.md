# TUI Interaction Safety and Recovery Design

## Goal

Make `colay tui` safe and predictable for a user who opens it, types immediately,
reviews a large plan, steers a selected task, loses the daemon, resizes the terminal,
and returns to normal work without losing a draft or acting on the wrong task.

This slice preserves the existing presentation architecture:

```text
terminal event -> WorkspaceState reducer -> typed UiEffect
               -> WorkspaceDriver -> daemon/state boundary
durable projection -> WorkspaceSnapshot -> pure renderer
```

It does not change persisted schemas, provider protocols, orchestration policy,
approval authority, worktree ownership, or audit semantics. Tests use deterministic
drivers, terminal backends, and `orchestrator-test-support`; they never invoke real
provider inference.

## Decision Authority

The user asked Colay to continue finding and fixing scenario-level defects without
repeated questions and to infer decisions from the previously approved rules. Those
rules require explicit targets, review before execution, conservative recovery, and
provider-neutral behavior. This document therefore selects the recommended design
without another blocking interview.

A separate visual companion is not useful for this slice. Exact terminal cells,
cursor coordinates, viewport boundaries, and state transitions are more accurately
reviewed with Ratatui `TestBackend` snapshots and reducer/runtime tests.

## Audit Findings

The audit was performed against `origin/main`
`3b0f0d9c1b2b22f23750600edfd8517c8e3524d5` and found these release-blocking
interaction defects:

- the default focus is Conversation, so a new user cannot type immediately;
- `/` and `?` are intercepted before Composer input and can replace a draft;
- the composer has no caret, cursor movement, Unicode-grapheme editing, or bounded
  bracketed paste;
- submission and unknown-command paths clear text before durable acceptance;
- Medium layout can focus an invisible Inspector and cannot open the promised
  Inspector overlay;
- exact plan and integration cards can be clipped while `y` remains active;
- chat and legacy Cancel paths lack a typed confirmation;
- administration entry loses the chat-selected task and may control another task;
- a failed refresh retains an online, writable-looking snapshot;
- compact mode reports only a width problem and claims execution continues even
  when the daemon is offline;
- task/target overlays do not keep selection visible and targets after number nine
  cannot be selected;
- `Ctrl+Space` says pause/resume but always requests Pause;
- the terminal is redrawn continuously and does not handle Resize or Paste events;
- `Ctrl+C` is ignored in chat and can be mistaken for bare `c` Cancel in legacy;
- dynamic control and bidi-format handling varies inside the current widget stack
  and is not an explicit application safety boundary; and
- history copy promises loading that the driver does not implement.

The durable approval identity checks and known offline read-only checks already fail
closed and remain intact.

## Considered Approaches

### 1. Cosmetic and layout-only patch

This would adjust labels, borders, and panel sizes. It is small, but it leaves draft
loss, wrong-target administration, unreviewed approval, destructive cancellation,
and stale-online mutation risk. It is rejected.

### 2. Full component and transport rewrite

This would replace both chat and legacy runtimes, introduce an asynchronous actor,
and implement real pagination in one change. The long-term shape is attractive, but
it combines presentation, IPC, daemon command, and persisted behavior into a large
regression surface. It is deferred.

### 3. Safety-first interaction kernel, followed by transport work

This keeps the reducer/effect/driver/render boundary and adds typed editing,
confirmation, viewport, health, and administration state. It corrects user-visible
safety defects without changing durable authority. Nonblocking IPC and real history
pagination follow as isolated changes. This is the selected approach.

## Scope

This implementation includes:

- immediate, Unicode-safe Composer editing with a visible caret;
- context-sensitive shortcuts, safe `Ctrl+C`, bracketed paste, and draft retention;
- layout-aware focus and the actual Medium Inspector overlay;
- viewports for task/target selection and confirmation documents;
- review-to-end gates for plan and integration approval;
- exact task capture and confirmation for Cancel;
- exact selected-task and intent transfer into administration;
- typed Pause/Resume projection rather than parsing display strings;
- fail-closed local connectivity degradation and automatic recovery;
- accurate compact/read-only/feedback copy and non-color severity labels;
- dirty rendering and explicit Resize/Paste handling;
- visible escaping of terminal control and bidi-format characters; and
- honest labels for the currently loaded history window.

The following remain out of scope and are recorded in the TUI QA tracker:

- replacing synchronous IPC with a persistent asynchronous transport worker;
- loading durable messages before `before_ordinal` and visual-line conversation
  scrolling;
- daemon-side atomic `AllRunning` fan-out;
- provider-turn progress projection and cold-start readiness signaling;
- a full responsive rewrite of the legacy administration dashboard;
- signal handling beyond terminal key events, mouse support, clipboard/export,
  `NO_COLOR`, and non-TTY snapshot mode.

## Interaction Model

### Composer buffer

`WorkspaceState` owns a `ComposerBuffer` rather than a raw `String`:

```rust
pub struct ComposerBuffer {
    text: String,
    cursor_byte: usize,
}
```

The buffer has a 4,096-byte limit and edits on Unicode grapheme boundaries. It
supports Left, Right, Home, End, Backspace, Delete, character insertion, and bounded
paste. A single-line paste maps CR, LF, and tab runs to one space and visibly escapes
other disallowed control/bidi characters. Truncation stops before a grapheme that
would exceed the limit and reports `[WARN] paste truncated at 4096 bytes`.

The renderer computes a horizontally scrolled display window by terminal column
width and places the Ratatui frame cursor at the visible grapheme boundary. The
buffer itself always retains the complete bounded value.

Default focus is Composer. Printable `/`, `?`, and `q` are ordinary Composer input.
Outside Composer, `/` opens the command palette, `?` or `F1` opens help, and `q`
quits. Control shortcuts are recognized only when Control is present without Alt,
so Windows AltGr input is not discarded. `Ctrl+C` never maps to task Cancel. With an
empty Composer it exits the client and durable workers continue independently. With
a non-empty draft, the first `Ctrl+C` retains the draft and arms quit with an explicit
warning; only a second consecutive `Ctrl+C` exits and discards it. Any other input
disarms quit.

Bracketed paste is enabled after entering the alternate screen and disabled before
leaving it. Paste events are accepted only by an editor, never as global shortcuts,
and pasted newlines do not submit.

### Prepared dispatch and draft ownership

The reducer returns a typed prepared dispatch:

```rust
pub struct PreparedAction {
    pub action: WorkspaceAction,
    pub clear_composer_on_success: bool,
}

pub enum DispatchOutcome {
    Accepted(ActionFeedback),
    Rejected(ActionFeedback),
}
```

The composer is not cleared when Enter is pressed. The runtime clears it only after
the driver returns `DispatchOutcome::Accepted`; an I/O-level `Ok` is not sufficient.
Unavailable, no-op, validation, or policy responses return `Rejected` and preserve
the draft just like unknown commands, read-only rejections, driver errors, and failed
refreshes. Commands opened from overlays do not accidentally clear an unrelated
draft. Administration navigation is a local accepted transition and clears only the
exact command draft that opened it.

### Focus and responsive layout

The focus ring is derived from the active layout:

| Layout | Focus order |
| --- | --- |
| Wide | Tasks, Conversation, Inspector, Composer |
| Medium | Tasks, Conversation, Composer |
| Narrow | Tasks, Conversation, Inspector, Composer; the focused primary pane is shown |
| TooSmall | no mutations; `q`, `Esc`, and `Ctrl+C` may exit |

Resize reconciles focus before the next draw. If a visible Wide Inspector becomes
hidden at Medium width, focus returns to Tasks and an Inspector overlay retains the
user's context. Enter on a selected Medium task opens that same overlay.

Task switcher movement is a preview. Enter commits and persists the selected task;
Esc restores the prior selection. Target picker uses arrows, `j/k`, PageUp/PageDown,
Home/End, and Enter, while digits one through nine remain shortcuts. A selected row
is always visibly marked and kept within the viewport.

### Typed task control

`TaskSummary` gains a vendor-neutral `TaskPrimaryControl` projection:

```rust
pub enum TaskPrimaryControl {
    Pause,
    Resume,
}
```

The CLI bridge derives it from the authoritative stored `paused` flag and terminal
task state. `Ctrl+Space` dispatches exactly the projected action or explains why no
primary control is available. The TUI never infers control authority from a display
string.

## Confirmation and Review Model

Overlays carry their own kind, selected row, scroll offset, and review state. Plan
and integration content is produced by one width-aware document builder shared by
the reducer and renderer. Ratatui paragraph line measurement determines the same
visual end for both.

The review latch is bound to a `ReviewLayoutKey` containing the exact approval
identity, authoritative document content, modal body width, modal body height, and
total visual-line count. Resize, reflow, or document change invalidates that key and
requires review again unless the newly laid-out document fits in one body viewport.
The reducer recomputes this key before accepting every `y`; stale review state can
therefore never authorize newly hidden content.

Confirmation overlays use an adaptive modal with:

- a fixed identity header;
- a scrollable authoritative body;
- a fixed position and action footer;
- Up/Down, PageUp/PageDown, Home/End navigation; and
- a `reviewed_to_end` latch.

If all authoritative content fits, the latch starts true. Otherwise, `y` is locked
until the user reaches the final visual line. Scrolling upward after reaching the end
does not erase the fact that the end was reviewed while the `ReviewLayoutKey` remains
identical. Revision, proposal hash, batch, preview, content, or viewport changes
close or relock the overlay as applicable.

Blocked integration previews use the same review surface, show sources and blockers,
and never enable `y`; the footer points to `/resolve` when available.

Cancel opens a separate confirmation capturing the exact task ID. Only unmodified
`y` emits `RequestTaskControl::Cancel`; `n` or Esc closes it. The legacy dashboard
uses the same two-step behavior. Repeated or modified key events cannot confirm a
mutation.

## Administration Targeting

Administration entry becomes typed:

```rust
pub enum AdministrationIntent {
    Dashboard,
    Handover,
    Provider,
}

WorkspaceAction::OpenAdministration {
    task_id: Option<String>,
    intent: AdministrationIntent,
}
```

`WorkspaceExit` carries the same values. `/admin`, `/handover`, and `/provider`
capture the current chat selection and preserve their distinct intents. The CLI
queries and renders only that exact task. With no selection, the admin task panel is
empty and task-scoped controls remain unavailable; it never falls back to
`tasks.first()`.

Handover and Provider intents open the corresponding explicit picker immediately.
Returning to chat retains the composer, target, navigation, and selected task.

## Connectivity and Error Recovery

The last valid projection remains readable, but a refresh or refreshed-snapshot
validation error locally degrades it before another key can mutate state:

```text
Online
  -> refresh/validation failure
Local Offline + READ ONLY + approvals closed
  -> next valid refresh
authoritative connectivity and controls restored
```

The local read-only reason states that refresh failed and controls are disabled until
a valid refresh. Plan and integration authority is removed from the degraded local
copy, which also closes open confirmation overlays. A dispatch transport error uses
the same conservative degradation because durable acceptance is unknown. A normal
domain rejection may remain online when the driver can classify it in a later
transport change; the current untyped driver error is treated conservatively.

Feedback renders `[INFO]`, `[WARN]`, or `[ERROR]` text, so severity never depends on
color. A read-only reason is always visible even when feedback exists. New editing
clears obsolete transient feedback, while the connectivity guard remains.

Selection persistence is transactional from the user's perspective. The reducer may
preview a new task, but if `selection_changed` fails the runtime restores the prior
selected task and index, keeps the Composer target unchanged, and reports `[ERROR]`.
When the snapshot is locally offline/read-only, navigation remains local and no
selection persistence request is attempted until a valid refresh restores authority.

Compact mode distinguishes width from height and includes the actual daemon state:

- online: execution may continue in the daemon;
- stale/offline: execution status is unknown and controls are disabled;
- guidance reports the current dimensions and the required `60x8` minimum.

## Terminal Text Integrity

Presentation snapshots are validated first and then copied through a terminal-text
sanitizer. Persisted and redacted source values are not modified. The current locked
Ratatui release filters several controls, but dependency behavior varies by code
point and is not treated as the application boundary. C0/C1 controls, ESC, DEL,
zero-width bidi overrides/isolates, and paragraph-direction controls are rendered as
visible `[U+XXXX]` tokens. Newline remains a layout boundary where the field permits
it. Composer input follows the same visible-escape contract.

Approval identifiers and hashes remain exact because their validation permits only
their existing safe alphabets. Tests cover OSC 52, CSI, BEL, C1 CSI, RLO/LRO,
LRI/RLI/FSI/PDI, and mixed normal Unicode at both TestBackend cell and recorded
Crossterm output boundaries. This makes safety an application contract instead of
relying on transitive widget behavior.

## Implementation and Review Slices

The feature remains one integration branch but is built and reviewed as independent
commits with a focused green gate after each:

1. Composer buffer, shortcut context, paste RAII, cursor, and prepared dispatch.
2. Layout-aware focus, task/target viewport, typed primary control, and truthful copy.
3. Shared confirmation document, resize-bound review latch, and chat/legacy Cancel.
4. Exact administration target/intent bridge and selection rollback.
5. Fail-closed connectivity, severity/compact rendering, terminal text integrity,
   Resize handling, and dirty rendering.
6. QA tracker update, Windows full gates, WSL scenario verification, and independent
   review.

Each slice must pass `cargo fmt --all -- --check`, its focused package/tests, and
`cargo clippy` for the affected package before the next slice. The final branch must
pass the repository-wide required gates.

## Render Scheduling and Terminal Lifecycle

The runtime draws only when dirty: initial state, accepted input, selection change,
feedback change, valid refresh change, connectivity degradation, or Resize. It still
polls input within 50 ms and refreshes at the existing 200 ms interval. This removes
the 20 FPS idle redraw loop without changing synchronous driver semantics.

Key Repeat is accepted only for text editing and navigation, never for dispatch,
approval, Cancel, or administration entry. Resize events recompute layout and mark
the frame dirty. Paste events go only to the active editor.

Terminal setup and restoration order is:

```text
enter: raw -> alternate screen -> bracketed paste
leave: bracketed paste off -> alternate screen off -> raw off
```

Partial setup failure and normal Drop use the same reverse-order cleanup. Cleanup
remains best effort in Drop; an explicit restore path reports the primary I/O error.

## Truthful History Boundary

This slice does not claim to load older messages. Conversation copy distinguishes
`more loaded messages above` from `older durable messages are outside this loaded
window`. The log overlay is named `LOADED LOG`, not `FULL LOG`. Real indexed loading
with `before_ordinal` belongs to the transport/pagination change.

## Testing Strategy

Reducer and buffer tests cover:

- typing `hello` immediately after startup;
- literal `/tmp/a?b`, URLs, `q`, Hangul, combining marks, and emoji;
- grapheme movement/deletion, horizontal viewport, AltGr-like input, and the exact
  4,096-byte paste boundary;
- draft retention for unknown command, read-only state, and failed dispatch;
- layout-specific focus rings and Medium Inspector entry;
- task/target selection across 100 tasks;
- Pause/Resume projection and unavailable control copy;
- Cancel/admin exact task capture; and
- approval locking before, and exact dispatch after, the visual end.

Ratatui backend tests cover `59/60/79/80/109/110` column boundaries, `80x7`,
`60x20`, `80x24`, and `110x30`; cursor cells for ASCII/Hangul/emoji/long input;
selected-row viewports; multi-node approval pages and fixed footer; empty states;
compact connectivity; severity labels; honest history copy; and visible control/bidi
escaping.

Scripted runtime tests cover dispatch failure followed by retry, online-to-offline
degradation and recovery, selection-persistence rollback, Resize, Paste, exact admin
exit, and no idle frame growth. Terminal-control tests cover every partial setup
failure, normal cleanup order, paste isolation, modified legacy `Ctrl+C`, and two-step
legacy Cancel.

CLI bridge tests prove that selecting task B overrides an original task A selector
for Dashboard, Handover, and Provider entry. All tests use fake drivers, direct test
state, or `orchestrator-test-support` binaries.

## Acceptance Criteria

- A fresh interactive TUI accepts normal text immediately and shows an accurate
  caret without breaking Unicode.
- Paths, URLs, questions, AltGr characters, and multiline paste cannot invoke a
  global action or submit unexpectedly.
- A draft is cleared only after typed durable acceptance, survives every tested
  error, and requires a second consecutive `Ctrl+C` before explicit discard-on-exit.
- No focus points at an invisible pane at any responsive boundary.
- Approval and Cancel cannot dispatch until their required exact review/confirmation
  state is satisfied; approval review is invalidated by viewport reflow.
- Administration never substitutes a different task for the selected task.
- Failed selection persistence restores the prior visible selection without changing
  the Composer target or issuing writes while locally offline.
- A failed refresh disables every mutation before the next key is handled and a
  valid refresh restores normal operation.
- Compact/read-only/history text makes no claim the runtime cannot prove.
- Terminal control and bidi-format input is visibly escaped in test output.
- Idle operation does not continuously redraw, while input latency remains bounded
  by 50 ms and refresh cadence by 200 ms plus driver latency.
- Focused TUI/CLI tests and the repository-required fmt, clippy, and full workspace
  test gates pass on Windows; the same user paths are exercised under WSL with no
  real provider invocation.

## Follow-up Sequence

1. Introduce a persistent asynchronous `WorkspaceTransport` actor with injectable
   clock and ID sources so daemon loss cannot freeze rendering.
2. Add indexed `LoadOlder(before_ordinal)` pagination and visual-line conversation
   viewports.
3. Move `AllRunning` fan-out into one atomic daemon command.
4. Add provider-turn progress and command-consumer readiness projections.
5. Consolidate the legacy dashboard onto the chat component/runtime model and add
   non-TTY, signal, no-color, and export support.
