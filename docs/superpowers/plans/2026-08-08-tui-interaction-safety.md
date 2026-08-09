# TUI Interaction Safety Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make `colay tui` immediately usable, draft-safe, review-gated, exact-targeted, and fail-closed across terminal resize, paste, daemon failure, Windows, and WSL.

**Architecture:** Preserve the existing presentation-only `WorkspaceState -> UiEffect -> WorkspaceDriver -> WorkspaceSnapshot -> render_workspace` flow. Add focused Composer and overlay document modules, typed dispatch/admin/control projections, and local runtime health degradation without changing provider, database, or daemon schemas. Keep blocking IPC and durable history pagination outside this branch.

**Tech Stack:** Rust 2024, Crossterm 0.29, Ratatui 0.29, `unicode-segmentation` 1, `unicode-width` 0.2, deterministic fake drivers/TestBackend, Cargo workspace gates, PowerShell, and WSL.

## Global Constraints

- Work only in `.worktrees/tui-interaction-safety` on branch `codex/tui-interaction-safety`, based on `origin/main` commit `3b0f0d9c1b2b22f23750600edfd8517c8e3524d5`.
- Do not alter persisted schemas, append-only audit behavior, redaction, approval authority, provider protocols, or worktree ownership.
- Keep `orchestrator-domain` vendor-neutral and I/O-free; TUI presentation types remain vendor-neutral.
- Use Rust `Command` with separated executable/arguments; do not add shell interpolation.
- Automated tests and CI must use fake drivers or `orchestrator-test-support`; never invoke real Codex, Claude, Gemini, or Agy inference.
- Preserve the 4,096-byte Composer limit without splitting UTF-8 or grapheme boundaries.
- Plan/integration approval remains bound to the exact current authority and additionally requires review of the current visual layout.
- A refresh or unclassified dispatch error disables mutations until a valid refresh succeeds.
- Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, and `cargo test --workspace --all-features` before completion.
- Do not delete any worktree.

---

## File Structure

- Create `crates/orchestrator-tui/src/chat/composer.rs`: grapheme-safe bounded buffer, paste normalization, and horizontal display window.
- Create `crates/orchestrator-tui/src/chat/overlay.rs`: shared approval/integration documents, adaptive modal geometry, visual-line metrics, and review keys.
- Create `crates/orchestrator-tui/src/terminal_text.rs`: visible escaping for terminal controls and bidi-format characters.
- Modify `crates/orchestrator-tui/src/chat/model.rs`: typed dispatch outcome, admin intent, primary task control, and presentation sanitization.
- Modify `crates/orchestrator-tui/src/chat/state.rs`: contextual input, prepared actions, responsive focus, overlay state, review/cancel gates, and selection preview.
- Modify `crates/orchestrator-tui/src/chat/render.rs`: caret, viewports, modal body/footer, feedback severity, empty/compact/history truthfulness.
- Modify `crates/orchestrator-tui/src/chat/runtime.rs`: commit-on-accept, fail-closed refresh, selection rollback, Resize/Paste, and dirty draws.
- Modify `crates/orchestrator-tui/src/chat/layout.rs`: reusable adaptive modal/content geometry where needed.
- Modify `crates/orchestrator-tui/src/chat/mod.rs`: export the new presentation interfaces.
- Modify `crates/orchestrator-tui/src/lib.rs`: bracketed-paste RAII, full key modifiers, safe legacy Cancel, exact admin entry intent, and dashboard sanitization.
- Modify `crates/orchestrator-cli/src/chat_tui.rs`: dispatch classification, task primary-control projection, and typed admin action handling.
- Modify `crates/orchestrator-cli/src/app.rs`: exact chat-selected administration target/intent and client-exit propagation.
- Modify `Cargo.toml`, `crates/orchestrator-tui/Cargo.toml`, and `Cargo.lock`: direct Unicode editing/display dependencies.
- Modify `docs/qa/tui-error-tracker.md`: status/evidence after each verified slice.
- Modify `README.md` and `docs/operations.md` only where current key/copy behavior is described.

### Task 1: Grapheme-Safe Composer and Terminal Text Primitives

**Files:**
- Modify: `Cargo.toml`
- Modify: `crates/orchestrator-tui/Cargo.toml`
- Modify: `Cargo.lock`
- Create: `crates/orchestrator-tui/src/chat/composer.rs`
- Create: `crates/orchestrator-tui/src/terminal_text.rs`
- Modify: `crates/orchestrator-tui/src/chat/mod.rs`
- Modify: `crates/orchestrator-tui/src/lib.rs`

**Interfaces:**
- Consumes: no new project interfaces.
- Produces: `ComposerBuffer`, `ComposerViewport`, `InsertOutcome`, `MAX_COMPOSER_BYTES`, `escape_terminal_text`, and `normalize_paste`.

- [x] **Step 1: Add failing Composer and sanitizer unit tests**

Add tests that assert grapheme cursor boundaries, combining-mark/emoji deletion, insertion in the middle, exact 4,096-byte truncation, CR/LF/tab normalization, visible ESC/C1/bidi escaping, and a display window whose cursor column is strictly inside the requested width.

```rust
#[test]
fn edits_unicode_on_grapheme_boundaries() {
    let mut buffer = ComposerBuffer::from("Ae\u{301}👨‍👩‍👧‍👦한");
    buffer.move_home();
    buffer.move_right();
    assert_eq!(buffer.cursor_byte(), 1);
    buffer.delete();
    assert_eq!(buffer.as_str(), "A👨‍👩‍👧‍👦한");
    buffer.move_end();
    buffer.backspace();
    assert_eq!(buffer.as_str(), "A👨‍👩‍👧‍👦");
}

#[test]
fn escapes_terminal_controls_and_bidi_formatting_visibly() {
    assert_eq!(
        escape_terminal_text("ok\u{1b}]52;c;secret\u{7}\u{202e}"),
        "ok[U+001B]]52;c;secret[U+0007][U+202E]"
    );
}
```

- [x] **Step 2: Run the focused tests and verify RED**

Run: `cargo test -p orchestrator-tui composer`

Expected: compilation fails because the modules and types do not exist.

- [x] **Step 3: Add direct Unicode dependencies and minimal implementations**

Add to workspace dependencies:

```toml
unicode-segmentation = "1"
unicode-width = "0.2"
```

Add both as `.workspace = true` dependencies to `orchestrator-tui`. Implement these exact public shapes:

```rust
pub const MAX_COMPOSER_BYTES: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertOutcome {
    Changed,
    Unchanged,
    Truncated,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComposerBuffer {
    text: String,
    cursor_byte: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerViewport {
    pub text: String,
    pub cursor_column: u16,
}
```

Implement `From<&str>`, `as_str`, `cursor_byte`, `is_empty`, `set`, `clear`, `insert_char`, `insert_paste`, `backspace`, `delete`, `move_left`, `move_right`, `move_home`, `move_end`, and `display_window(width: u16)`. Use `UnicodeSegmentation::grapheme_indices(true)` for all boundaries and `UnicodeWidthStr::width` for terminal columns. Reserve one visible cell for the caret so `cursor_column < width` whenever `width > 0`.

Implement:

```rust
pub(crate) fn normalize_paste(value: &str) -> String;
pub(crate) fn escape_terminal_text(value: &str) -> String;
pub(crate) fn escape_terminal_text_preserving_newlines(value: &str) -> String;
```

Map CR/LF/tab runs to one ASCII space in paste. Render every C0/C1 control, DEL, `U+202A..U+202E`, `U+2066..U+2069`, `U+061C`, `U+200E`, and `U+200F` as uppercase `[U+XXXX]`; only the newline-preserving function may keep `\n`.

- [x] **Step 4: Run focused tests and package lint**

Run: `cargo test -p orchestrator-tui --all-features`

Expected: all new tests pass.

Run: `cargo fmt --all -- --check`

Expected: exit 0.

Run: `cargo clippy -p orchestrator-tui --all-targets --all-features -- -D warnings`

Expected: exit 0.

- [x] **Step 5: Commit the primitive slice**

```powershell
git add -- Cargo.toml Cargo.lock crates/orchestrator-tui/Cargo.toml crates/orchestrator-tui/src/chat/composer.rs crates/orchestrator-tui/src/chat/mod.rs crates/orchestrator-tui/src/lib.rs crates/orchestrator-tui/src/terminal_text.rs
git commit -m "feat(tui): add safe unicode composer primitives"
```

### Task 2: Draft-Safe Dispatch and Contextual Composer Input

**Files:**
- Modify: `crates/orchestrator-tui/src/chat/model.rs`
- Modify: `crates/orchestrator-tui/src/chat/state.rs`
- Modify: `crates/orchestrator-tui/src/chat/runtime.rs`
- Modify: `crates/orchestrator-cli/src/chat_tui.rs`

**Interfaces:**
- Consumes: `ComposerBuffer`, `InsertOutcome`, and `MAX_COMPOSER_BYTES` from Task 1.
- Produces: `DispatchOutcome`, `PreparedAction`, `UiEffect::Dispatch(PreparedAction)`, `WorkspaceState::handle_paste`, and commit-on-accept runtime behavior.

- [x] **Step 1: Write failing reducer and runtime tests**

Add reducer tests for default Composer focus; literal `/tmp/a?b`, URL, and `q`; F1 help; Control+Alt printable input; first/second `Ctrl+C` with a draft; unknown/read-only draft retention; cursor editing; and paste truncation feedback. Add a scripted runtime test whose first dispatch returns `Rejected`, second returns `Err`, and third returns `Accepted`, asserting the draft clears only on the third result.

```rust
#[test]
fn ordinary_composer_text_is_not_a_global_shortcut() {
    let mut state = WorkspaceState::default();
    let snapshot = snapshot();
    for character in "/tmp/a?b q".chars() {
        assert_eq!(
            state.handle_key(key(KeyCode::Char(character)), &snapshot, area(80, 24)),
            UiEffect::Redraw
        );
    }
    assert_eq!(state.composer(), "/tmp/a?b q");
}
```

- [x] **Step 2: Run focused tests and verify RED**

Run: `cargo test -p orchestrator-tui --all-features`

Expected: failures show Conversation is still the default, shortcuts intercept text, and dispatch clears early.

- [x] **Step 3: Introduce typed dispatch acceptance**

Add to `chat/model.rs`:

```rust
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DispatchOutcome {
    Accepted(ActionFeedback),
    Rejected(ActionFeedback),
}
```

Change `WorkspaceDriver::dispatch` to return `Result<DispatchOutcome, DriverError>`. Map durable command/control/message acceptance to `Accepted`; map Retry, Checkpoint, Provider, unavailable/no-op, validation, and policy responses to `Rejected`. Keep transport/storage failures as `Err(DriverError)`.

Add to `chat/state.rs`:

```rust
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedAction {
    pub action: WorkspaceAction,
    pub clear_composer_on_success: bool,
}

pub enum UiEffect {
    None,
    Dispatch(PreparedAction),
    Feedback(ActionFeedback),
    Redraw,
}
```

Replace the raw composer string with `ComposerBuffer`; default focus to Composer. Handle Composer text/editing before unmodified global `/`, `?`, and `q`. Recognize Control shortcuts only when Alt is absent. Add `quit_armed` so the first `Ctrl+C` with a draft warns and the second consecutive `Ctrl+C` emits Quit; any other input clears the arm.

Change `WorkspaceState::handle_key`'s third argument from `LayoutMode` to terminal
`Rect`; derive the active mode with `compute_layout(area, self.primary_view())` so
focus, overlay review, and resize use one geometry source.

Do not clear in `submit_composer`. In runtime, clear only when the returned outcome is `Accepted` and `clear_composer_on_success` is true. `Rejected` and `Err` set feedback and preserve text/cursor.

- [x] **Step 4: Run reducer, runtime, and CLI bridge tests**

Run: `cargo test -p orchestrator-tui --all-features`

Expected: all focused TUI tests pass.

Run: `cargo test -p colay --bin colay chat_tui::tests`

Expected: all direct-database bridge tests pass with explicit Accepted/Rejected classification.

Run: `cargo clippy -p orchestrator-tui -p colay --all-targets --all-features -- -D warnings`

Expected: exit 0.

- [x] **Step 5: Commit the dispatch slice**

```powershell
git add -- crates/orchestrator-tui/src/chat/model.rs crates/orchestrator-tui/src/chat/state.rs crates/orchestrator-tui/src/chat/runtime.rs crates/orchestrator-cli/src/chat_tui.rs
git commit -m "fix(tui): preserve drafts until durable acceptance"
```

### Task 3: Responsive Focus, Selection Preview, and Typed Primary Control

**Files:**
- Modify: `crates/orchestrator-tui/src/chat/model.rs`
- Modify: `crates/orchestrator-tui/src/chat/state.rs`
- Modify: `crates/orchestrator-tui/src/chat/layout.rs`
- Modify: `crates/orchestrator-tui/src/chat/render.rs`
- Modify: `crates/orchestrator-cli/src/chat_tui.rs`

**Interfaces:**
- Consumes: draft-safe `WorkspaceState` and `PreparedAction` from Task 2.
- Produces: `TaskPrimaryControl`, layout-aware `next_focus`, task-switcher preview/commit, arbitrary target selection, and actual Medium Inspector overlay.

- [x] **Step 1: Add failing focus, selection, and control tests**

Cover exact widths 59, 60, 79, 80, 109, and 110; ensure Medium skips Inspector; resizing Wide Inspector to Medium opens an Inspector overlay; Enter on a Medium task opens Inspector; Esc from task switcher leaves durable selection unchanged; Enter commits it; target task 100 is reachable with End+Enter; and Ctrl+Space maps a paused task to Resume and an active task to Pause.

```rust
#[test]
fn medium_focus_ring_never_targets_a_hidden_inspector() {
    let mut state = WorkspaceState::default();
    state.set_focus(FocusPane::Conversation);
    assert_eq!(state.handle_key(key(KeyCode::Tab), &snapshot(), area(80, 24)), UiEffect::Redraw);
    assert_eq!(state.focus(), FocusPane::Composer);
}
```

- [x] **Step 2: Run focused tests and verify RED**

Run: `cargo test -p orchestrator-tui --all-features`

Expected: Medium focus and >9 target tests fail against the current fixed focus/digit behavior.

- [x] **Step 3: Add typed task control and overlay selection state**

Add:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskPrimaryControl {
    Pause,
    Resume,
}
```

Add `#[serde(default)] pub primary_control: Option<TaskPrimaryControl>` to `TaskSummary`. In the CLI projection, set `None` for terminal tasks, `Some(Resume)` when `StoredTask.paused`, and `Some(Pause)` otherwise.

Change focus navigation to accept `LayoutMode`. Wide includes Inspector, Medium omits it, and Narrow changes `PrimaryView` so the focused non-Composer pane is rendered. Add `WorkspaceState::reconcile_layout(area: Rect)` and call it before rendering after Resize.

Represent TaskSwitcher and TargetPicker with `selected_index`. Their arrows, `j/k`, PageUp/PageDown, Home/End, and Enter update preview state; only TaskSwitcher Enter updates `selected_task`. Target indexes 0 and 1 mean Orchestrator and AllRunning; task indexes start at 2. Preserve one-digit shortcuts.

- [x] **Step 4: Render visible selection and run package gates**

Use Ratatui `ListState` in task and picker renderers so the selected row stays visible. Empty panes render actionable text (`No tasks yet` and `Send a goal to start this conversation`). Render Medium Inspector from the real `Overlay::Inspector` path.

Run: `cargo test -p orchestrator-tui --all-features`

Expected: all boundary, selection, and primary-control tests pass.

Run: `cargo test -p colay --bin colay chat_tui::tests`

Expected: primary-control projection tests pass.

Run: `cargo fmt --all -- --check`

Expected: exit 0.

- [x] **Step 5: Commit the navigation slice**

```powershell
git add -- crates/orchestrator-tui/src/chat/layout.rs crates/orchestrator-tui/src/chat/model.rs crates/orchestrator-tui/src/chat/render.rs crates/orchestrator-tui/src/chat/state.rs crates/orchestrator-cli/src/chat_tui.rs
git commit -m "fix(tui): keep focus and task controls visible"
```

### Task 4: Scrollable Exact Review and Destructive Confirmation

**Files:**
- Create: `crates/orchestrator-tui/src/chat/overlay.rs`
- Modify: `crates/orchestrator-tui/src/chat/mod.rs`
- Modify: `crates/orchestrator-tui/src/chat/state.rs`
- Modify: `crates/orchestrator-tui/src/chat/render.rs`

**Interfaces:**
- Consumes: layout-aware state from Task 3.
- Produces: `OverlayDocument`, `ReviewLayoutKey`, `modal_geometry`, `review_metrics`, `WorkspaceState::confirmation_ready`, plan/integration review state, and exact chat Cancel confirmation.

- [x] **Step 1: Add failing review-gate tests**

Create long multi-node plans and multi-source integrations at 60x20, 80x24, and 110x30. Assert `y` is rejected before the visual end, PageDown/End changes the position footer, End unlocks exact approval, narrowing the terminal relocks it, a changed hash closes it, blocked integration sources/blockers are visible without an approval action, and `/cancel` dispatches only after `y` for the captured task ID.

```rust
#[test]
fn resize_relocks_a_previously_reviewed_plan() {
    let mut state = state_with_long_plan_open(area(110, 30));
    state.handle_key(key(KeyCode::End), &snapshot(), area(110, 30));
    assert!(state.confirmation_ready(&snapshot(), area(110, 30)));
    assert!(!state.confirmation_ready(&snapshot(), area(60, 20)));
}
```

- [x] **Step 2: Run the focused tests and verify RED**

Run: `cargo test -p orchestrator-tui --all-features`

Expected: the new module is absent and current approval dispatches immediately.

- [x] **Step 3: Implement one shared modal document and review key**

Define:

```rust
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayDocument {
    pub title: &'static str,
    pub identity: Vec<String>,
    pub body: Vec<String>,
    pub approvable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewLayoutKey {
    pub authority: Vec<String>,
    pub document: Vec<String>,
    pub body_width: u16,
    pub body_height: u16,
    pub total_visual_lines: usize,
}
```

Build plan and integration documents in `overlay.rs`, including every current authoritative field. Compute an adaptive modal with two-cell horizontal and one-cell vertical margins, then split it into bordered identity, scrollable body, and fixed three-line footer. Use `Paragraph::line_count(body_width)` to compute visual rows and `max_scroll`.

Overlay review state stores `scroll` and `reviewed_key: Option<ReviewLayoutKey>`. On every navigation and `y`, recompute the key from snapshot+area. If it differs, clear the latch; if `max_scroll == 0`, latch immediately; otherwise latch only when scroll reaches `max_scroll`.

Expose `pub(crate) fn confirmation_ready(&self, snapshot: &WorkspaceSnapshot, area:
Rect) -> bool` so input gating and the fixed footer compare the stored review key to
the same freshly computed document/layout key without mutating during render.

Open blocked integration cards as read-only review documents with sources, blockers, and `/resolve` guidance; keep `approvable=false`.

Add `Overlay::CancelConfirmation { task_id: String }`. `/cancel` opens it after read-only/selection checks. Only unmodified Press `y` emits the exact Cancel prepared action; `n`/Esc closes it.

- [x] **Step 4: Render fixed footer and verify all modal sizes**

Render `[LOCKED] review to end before y`, `[READY] y approve exact ...`, or `[BLOCKED] /resolve ...` in the fixed footer plus `line X/Y`. Use `Paragraph::scroll((scroll_u16, 0))` only for the body.

Run: `cargo test -p orchestrator-tui --all-features`

Expected: all plan/integration/cancel and resize-relock tests pass.

Run: `cargo clippy -p orchestrator-tui --all-targets --all-features -- -D warnings`

Expected: exit 0.

- [x] **Step 5: Commit the confirmation slice**

```powershell
git add -- crates/orchestrator-tui/src/chat/mod.rs crates/orchestrator-tui/src/chat/overlay.rs crates/orchestrator-tui/src/chat/render.rs crates/orchestrator-tui/src/chat/state.rs
git commit -m "fix(tui): gate exact actions on visible review"
```

### Task 5: Exact Administration Target and Safe Legacy Controls

**Files:**
- Modify: `crates/orchestrator-tui/src/chat/model.rs`
- Modify: `crates/orchestrator-tui/src/chat/state.rs`
- Modify: `crates/orchestrator-tui/src/chat/runtime.rs`
- Modify: `crates/orchestrator-tui/src/lib.rs`
- Modify: `crates/orchestrator-cli/src/chat_tui.rs`
- Modify: `crates/orchestrator-cli/src/app.rs`

**Interfaces:**
- Consumes: prepared actions and exact Cancel confirmation from Tasks 2 and 4.
- Produces: `AdministrationIntent`, exact `WorkspaceExit::Administration`, `run_with_intent`, `LegacyTuiExit`, and two-step legacy Cancel.

- [x] **Step 1: Add failing exact-target and modifier tests**

Test `/admin`, `/handover`, and `/provider` with selected task B while the original CLI selector is A. Assert the exit and dashboard request use B and distinct intents. Test no selection produces an empty admin task panel instead of `tasks.first()`. Feed full `KeyEvent`s to legacy: Control+C returns client exit, modified `c` never cancels, bare `c` opens confirmation, and only subsequent unmodified `y` returns Cancel for the displayed task.

```rust
state.set_composer("/handover");
assert_eq!(
    state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24)),
    UiEffect::Dispatch(PreparedAction {
        action: WorkspaceAction::OpenAdministration {
            task_id: Some("task-b".to_owned()),
            intent: AdministrationIntent::Handover,
        },
        clear_composer_on_success: true,
    })
);
```

- [x] **Step 2: Run focused tests and verify RED**

Run: `cargo test -p orchestrator-tui --all-features`

Expected: targetless action and code-only legacy input fail the new assertions.

Run: `cargo test -p colay --bin colay`

Expected: original-selector fallback fails the new task-B assertion.

- [x] **Step 3: Add typed admin exits and intent-aware legacy entry**

Define:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdministrationIntent {
    Dashboard,
    Handover,
    Provider,
}

pub enum WorkspaceExit {
    Quit,
    Administration {
        task_id: Option<String>,
        intent: AdministrationIntent,
    },
}

pub enum LegacyTuiExit {
    Action(ControlAction),
    ReturnToWorkspace,
    ExitClient,
}
```

Make `WorkspaceAction::OpenAdministration` carry the same fields. Runtime converts it directly to the typed exit and commits only that command draft. Change legacy input to pass `KeyEvent`, not only `KeyCode`. Add `cancel_confirmation: Option<String>` to `InteractionState`, render the exact task ID, and require unmodified `y`.

Add this exact entry point:

```rust
pub fn run_with_intent(
    snapshot: &DashboardSnapshot,
    intent: AdministrationIntent,
) -> Result<LegacyTuiExit, TuiError>;
```

Handover/Provider pre-open their explicit picker. Base `q`/Esc returns
`ReturnToWorkspace`, Control+C returns `ExitClient`, and a confirmed control returns
`Action(ControlAction)`. Keep `run(snapshot) -> Result<ControlAction, TuiError>` as a
compatibility wrapper entering Dashboard and mapping either exit variant to
`ControlAction::Quit`.

In `app::tui`, pass the exit task ID and intent into `legacy_tui`. In `legacy_tui`, select with:

```rust
let task = selected_task_id
    .as_deref()
    .and_then(|selected| tasks.iter().find(|task| task.task_id.to_string() == selected));
```

Never fall back to the first returned task. Propagate `LegacyTuiExit::ExitClient` out of the chat loop.

- [x] **Step 4: Run TUI and CLI bridge gates**

Run: `cargo test -p orchestrator-tui --all-features`

Expected: modifier and two-step confirmation tests pass.

Run: `cargo test -p colay --bin colay`

Expected: exact selection/intent tests pass without a provider process.

Run: `cargo fmt --all -- --check`

Expected: exit 0.

- [x] **Step 5: Commit the administration slice**

```powershell
git add -- crates/orchestrator-tui/src/chat/model.rs crates/orchestrator-tui/src/chat/runtime.rs crates/orchestrator-tui/src/chat/state.rs crates/orchestrator-tui/src/lib.rs crates/orchestrator-cli/src/app.rs crates/orchestrator-cli/src/chat_tui.rs
git commit -m "fix(tui): preserve exact task across administration"
```

### Task 6: Cursor, Truthful Copy, Accessible Feedback, and Viewport Rendering

**Files:**
- Modify: `crates/orchestrator-tui/src/chat/render.rs`
- Modify: `crates/orchestrator-tui/src/chat/state.rs`
- Modify: `README.md`
- Modify: `docs/operations.md`

**Interfaces:**
- Consumes: Composer viewport, selection state, primary control, and modal document from Tasks 1-4.
- Produces: visible caret, severity labels, accurate compact/history copy, empty-state guidance, and stable boundary snapshots.

- [x] **Step 1: Add failing TestBackend snapshots**

At 60x20, 80x24, 110x30, and 160x50 assert exact cursor position for ASCII, Hangul, emoji, and long input. At 80x7 assert height guidance; at 59x30 assert width guidance. Assert offline compact text does not say execution continues. Assert `[ERROR]` and `READ ONLY` are both visible, selected task 100 is in the list window, Medium Inspector shows the selected task, empty panes guide the user, and history uses `LOADED LOG` plus `older durable messages are outside this loaded window`.

- [x] **Step 2: Run renderer tests and verify RED**

Run: `cargo test -p orchestrator-tui chat::render::tests -- --nocapture`

Expected: cursor, compact, severity, selection, empty-state, and history assertions fail.

- [x] **Step 3: Implement bounded rendering and cursor placement**

In `render_composer`, call `state.composer_viewport(area.width)` and render only its text. When Composer is focused, call:

```rust
frame.set_cursor_position((
    area.x.saturating_add(viewport.cursor_column),
    area.y.saturating_add(1),
));
```

Prefix feedback with `FeedbackLevel::label()` and combine the read-only reason in the same footer without allowing transient feedback to hide it. Render compact dimensions and state-specific text: online says execution may continue; stale/offline says status is unknown and controls are disabled.

Render task/picker lists with selected markers and `ListState`. Render empty Tasks/Conversation/TaskSwitcher guidance. Rename Full Log to Loaded Log. Distinguish in-memory clipping from unavailable durable history.

Update README/operations bindings for default Composer focus, F1, contextual `/`/`?`, cursor keys, safe paste, review navigation, two-step Cancel, and honest Loaded Log limits.

- [x] **Step 4: Run focused rendering and documentation checks**

Run: `cargo test -p orchestrator-tui chat::render::tests`

Expected: all TestBackend snapshots pass.

Run: `cargo test -p orchestrator-tui`

Expected: all TUI tests pass.

Run: `git diff --check`

Expected: exit 0.

- [x] **Step 5: Commit the rendering slice**

```powershell
git add -- README.md docs/operations.md crates/orchestrator-tui/src/chat/render.rs crates/orchestrator-tui/src/chat/state.rs
git commit -m "fix(tui): render truthful responsive workspace state"
```

### Task 7: Fail-Closed Runtime, Paste RAII, Resize, and Dirty Draws

**Files:**
- Modify: `crates/orchestrator-tui/src/chat/model.rs`
- Modify: `crates/orchestrator-tui/src/chat/state.rs`
- Modify: `crates/orchestrator-tui/src/chat/runtime.rs`
- Modify: `crates/orchestrator-tui/src/lib.rs`

**Interfaces:**
- Consumes: typed DispatchOutcome, Composer paste, responsive reconciliation, and admin exits.
- Produces: `WorkspaceSnapshot::degrade_local`, event-aware runtime loop, selection rollback, bracketed-paste lifecycle, and dirty render scheduling.

- [x] **Step 1: Add failing scripted runtime and terminal-control tests**

Use a queued fake driver to assert online -> refresh error -> Offline/read-only before a queued mutation, then valid refresh -> Online recovery. Assert dispatch `Err` preserves draft and degrades. Assert failed `selection_changed` restores the previous selection and does not change Composer target. Feed Resize and Paste events. Count backend draws over several identical refresh cycles and assert only initial/changed frames draw.

Extend fake terminal calls and assert:

```rust
assert_eq!(
    recorded,
    vec![
        "enable_raw",
        "enter_alternate",
        "enable_bracketed_paste",
        "disable_bracketed_paste",
        "leave_alternate",
        "disable_raw",
    ]
);
```

Also inject failure at each setup operation and assert completed operations unwind in reverse order.

- [x] **Step 2: Run runtime/lifecycle tests and verify RED**

Run: `cargo test -p orchestrator-tui --all-features`

Expected: stale online state, continuous drawing, ignored events, and missing paste calls fail.

- [x] **Step 3: Implement fail-closed snapshot degradation and event handling**

Add:

```rust
impl WorkspaceSnapshot {
    pub fn degrade_local(&mut self, reason: impl Into<String>) {
        self.daemon = DaemonConnectivity::Offline;
        self.read_only_reason = Some(reason.into());
        self.plan_approval = None;
        self.integration_approval = None;
    }
}
```

On refresh error or refreshed validation error, call it before polling another event and reconcile overlays. On dispatch `Err`, degrade because acceptance is unknown. A later valid snapshot replaces the degraded copy and restores its authoritative connectivity.

Before `selection_changed`, retain the exact prior selection and Composer target. Skip persistence while locally read-only. On persistence error, restore the prior selection/index, assert the target is unchanged, and report `[ERROR]`.

Handle `Event::Resize(width, height)` by reconciling layout/review keys and marking dirty. Handle `Event::Paste(text)` only through `WorkspaceState::handle_paste`. Accept Repeat only for Composer text/editing and list/scroll navigation; ignore it for Enter, approval, Cancel, admin, and task control.

Draw only when `dirty`. Mark dirty on state/effect/feedback/snapshot/connectivity/resize changes. Poll for at most the smaller of 50 ms and the remaining 200 ms refresh deadline. Compare a successful snapshot with the current snapshot before marking dirty.

- [x] **Step 4: Extend terminal RAII and pass focused gates**

Add `enable_bracketed_paste` and `disable_bracketed_paste` to `TerminalControl`; implement them with Crossterm `EnableBracketedPaste` and `DisableBracketedPaste`. Enter raw -> alternate -> paste; restore paste -> alternate -> raw. Add `fn restore(&mut self) -> Result<(), io::Error>` as an explicit idempotent normal-return path, with Drop as fallback.

Run: `cargo test -p orchestrator-tui --all-features`

Expected: all recovery, event, draw-count, and cleanup-order tests pass.

Run: `cargo clippy -p orchestrator-tui --all-targets --all-features -- -D warnings`

Expected: exit 0.

- [x] **Step 5: Commit the runtime slice**

```powershell
git add -- crates/orchestrator-tui/src/chat/model.rs crates/orchestrator-tui/src/chat/runtime.rs crates/orchestrator-tui/src/chat/state.rs crates/orchestrator-tui/src/lib.rs
git commit -m "fix(tui): fail closed and redraw only on change"
```

### Task 8: Presentation-Boundary Control and Bidi Escaping

**Files:**
- Modify: `crates/orchestrator-tui/src/terminal_text.rs`
- Modify: `crates/orchestrator-tui/src/chat/model.rs`
- Modify: `crates/orchestrator-tui/src/chat/runtime.rs`
- Modify: `crates/orchestrator-tui/src/lib.rs`
- Modify: `crates/orchestrator-tui/src/chat/render.rs`

**Interfaces:**
- Consumes: escape helpers from Task 1 and snapshot acceptance flow from Task 7.
- Produces: `WorkspaceSnapshot::sanitize_terminal_text`, `DashboardSnapshot::sanitize_terminal_text`, and backend-byte integrity tests.

- [x] **Step 1: Add failing complete-snapshot and backend-byte tests**

Populate repository/session/task/message/plan/integration/inspector/feedback and legacy dashboard fields with normal Unicode plus ESC, OSC 52, BEL, C1 CSI, RLO/LRO, and isolates. Assert TestBackend contains visible `[U+XXXX]` tokens and no attacker control cell. Render through `CrosstermBackend<Vec<u8>>` and assert output contains neither `]52;` preceded by ESC nor the original C0/C1/bidi bytes.

```rust
assert!(rendered.contains("[U+001B]]52;c;secret[U+0007]"));
assert!(!backend_bytes.windows(5).any(|window| window == b"\x1b]52;"));
```

- [x] **Step 2: Run integrity tests and verify RED**

Run: `cargo test -p orchestrator-tui --all-features`

Expected: dynamic fields are filtered inconsistently or lack visible tokens.

- [x] **Step 3: Sanitize every presentation field exactly once**

Implement `WorkspaceSnapshot::sanitize_terminal_text(&mut self)` and recursively sanitize repository/session/task titles/states/dependencies, plan fields/nodes, integration fields/sources/blockers, timeline content/labels, attention, inspector fields, and read-only reason. Preserve newline only for message body and instruction text. Validate first, sanitize second, then store/render the presentation copy.

Implement `DashboardSnapshot::sanitize_terminal_text(&mut self)` over TaskPanel, provider rows/options, routing, handover, verification, control strings, usage audit identity, and model profiles. Clone and sanitize once at `run`/`run_with_intent` entry. Sanitize every `ActionFeedback` message in its constructor or `WorkspaceState::set_feedback`.

Do not alter or persist source records. Exact validated hex hashes and IDs remain byte-identical.

- [x] **Step 4: Run TUI integrity and full package tests**

Run: `cargo test -p orchestrator-tui --all-features`

Expected: visible tokens exist and no dangerous raw control sequence reaches recorded output.

Run: `cargo test -p orchestrator-tui --all-features`

Expected: all TUI tests pass.

Run: `cargo fmt --all -- --check`

Expected: exit 0.

- [x] **Step 5: Commit the presentation boundary**

```powershell
git add -- crates/orchestrator-tui/src/terminal_text.rs crates/orchestrator-tui/src/chat/model.rs crates/orchestrator-tui/src/chat/render.rs crates/orchestrator-tui/src/chat/runtime.rs crates/orchestrator-tui/src/lib.rs
git commit -m "fix(tui): escape terminal control text visibly"
```

### Task 9: Tracker Closure, Cross-Platform QA, and Full Gates

Tasks 1-8 and their review-driven corrections are complete in committed code.
Task 9 source qualification is complete for current commit `141a68b`: final
Windows gates, WSL delta qualification, repository verification, and durable
evidence passed. TUI-032 is `verified`, and two independent final reviewers
reported no findings. This commit records the evidence; deployed-nightly QA is
a separate campaign.

**Files:**
- Modify: `docs/qa/tui-error-tracker.md`
- Create: `docs/qa/tui-windows-wsl-verification-2026-08-08.md`

**Interfaces:**
- Consumes: all prior implementation slices.
- Produces: traceable defect statuses, command evidence, Windows/WSL scenario results, and a review-ready branch.

- [x] **Step 1: Run focused Windows user scenarios without real providers**

Run:

```powershell
cargo test --locked -p orchestrator-tui --all-features
cargo test --locked -p colay --bin colay
cargo test --locked -p colay --features test-fixtures --test chat_tui_reconnect -- --test-threads=1
```

Expected: every command exits 0 and invokes no real provider.

Use TestBackend/scripted event evidence to record startup typing, path/question input, Unicode cursor, paste, 100-task selection, Medium Inspector, multi-page approval+resize relock, Cancel, selector A/selection B admin entry, refresh failure/recovery, compact 80x7/59x30, idle draw count, `TooSmall` hidden paste, ignored/no-op paste quit-latch disarm, raw-control review collisions, authoritative Inspector `Some`/`None` recovery, modified picker commits, and doctor-fixture capacity/pair fairness.

- [x] **Step 2: Run WSL build and deterministic TUI scenarios**

From WSL, resolve the worktree path with `wslpath`, set `COLAY_TEST_FAKE_PROVIDERS_ONLY=1`, and run:

```bash
cargo test --locked -p orchestrator-tui --all-features
cargo test --locked -p colay --bin colay
cargo test --locked -p colay --features test-fixtures --test chat_tui_reconnect -- --test-threads=1
```

Expected: every command exits 0. Record WSL distribution, kernel, terminal dimensions used by deterministic tests, Rust/Cargo versions, command duration, and test counts. Do not invoke actual provider inference or modify the user's globally installed nightly package.

- [x] **Step 3: Run repository-required verification**

Run: `cargo fmt --all -- --check`

Expected: exit 0.

Run: `cargo clippy --workspace --all-targets --all-features -- -D warnings`

Expected: exit 0 with no warnings.

Run: `cargo test --workspace --all-features`

Expected: exit 0 with no failed tests.

Run: `git diff --check origin/main...HEAD`

Expected: exit 0.

- [x] **Step 4: Update durable QA evidence**

Set TUI-001..013, TUI-015..016, TUI-018, TUI-021..024, and TUI-026..032 to `verified` only when their named evidence and final platform/gate evidence pass. Keep TUI-014, TUI-017, TUI-019, TUI-020, and TUI-025 `deferred` with their named follow-up. Add exact commit SHA, commands, test counts, durations, OS/runtime versions, and any remaining external/environmental limitation to both QA documents.

- [x] **Step 5: Commit the QA evidence**

```powershell
git add -- README.md docs/operations.md docs/qa/tui-error-tracker.md docs/qa/tui-windows-wsl-verification-2026-08-08.md docs/superpowers/plans/2026-08-08-tui-interaction-safety.md
git commit -m "docs(qa): record TUI safety verification"
```

- [x] **Step 6: Perform independent final review**

Dispatch one read-only specification-compliance reviewer and one read-only code-quality reviewer. Resolve every blocker with a new failing regression test before code changes. Re-run the focused test and the three repository gates after the last correction. Confirm `git status --short` is empty and `git diff --check origin/main...HEAD` exits 0.

### Task 10: Cross-Platform CI Follow-up and Nightly Qualification

PR #26 exposed two platform-sensitive runtime-test defects after the source
campaign: a fixed viewport still re-queried the non-TTY host terminal, and
scheduled refresh scenarios used scheduler-sensitive wall-clock sleeps.

**Files:**
- Modify: `crates/orchestrator-tui/src/chat/runtime.rs`
- Modify: `docs/qa/tui-error-tracker.md`
- Modify: `docs/qa/tui-windows-wsl-verification-2026-08-08.md`

- [x] **Step 1: Preserve CI RED evidence and determine both root causes**

Record the duplicate push/PR failures on Ubuntu and macOS, distinguish the
portable `WouldBlock` defect from scheduler-dependent refresh ordering, and do
not attribute either failure to provider credentials.

- [x] **Step 2: Add portable runtime and clock regressions**

Use a fixed-viewport backend whose `size()` always returns `WouldBlock`, and
assert that the runtime exits normally without querying it. Assert scheduled
events advance an exact virtual refresh clock.

- [x] **Step 3: Correct viewport and refresh-test time ownership**

Use Ratatui's current frame area as the initial runtime layout. Keep production
event sources on monotonic `Instant`, while scheduled test events advance exact
virtual time without sleeping.

- [x] **Step 4: Requalify Windows and WSL source**

Run focused tests, repeated runtime stress, the required repository gates, and
the fake-only WSL TUI/CLI/reconnect checks against one exact code commit.

- [x] **Step 5: Restore PR CI, merge, and qualify the deployed nightly**

Push the correction, require green Ubuntu/macOS/Windows checks, merge PR #26,
wait for nightly publication, then clean-install and exercise the deployed WSL
package including the real-provider manual canaries authorized for deployed QA.

### Task 11: Review and Adjacent-Scenario State Synchronization

GitHub review and a fresh user-scenario audit found five defects after the first
cross-platform correction: local `/tasks` draft ownership, stale administration
configuration, hidden dirty-draft quit authority, palette contract drift, and
destructive warning truncation/overlay occlusion.

**Files:**
- Modify: `crates/orchestrator-cli/src/app.rs`
- Modify: `crates/orchestrator-tui/src/chat/input.rs`
- Modify: `crates/orchestrator-tui/src/chat/render.rs`
- Modify: `crates/orchestrator-tui/src/chat/runtime.rs`
- Modify: `crates/orchestrator-tui/src/chat/state.rs`
- Modify: `docs/qa/tui-error-tracker.md`
- Modify: `docs/qa/tui-windows-wsl-verification-2026-08-08.md`

- [x] **Step 1: Reproduce TUI-035..039 before implementation**

Add deterministic RED coverage for successful/failed/empty/disappeared `/tasks`
commits, two administration entries with changed layered config, async and
resize feedback replacement, palette parser/render parity, 60-column read-only
warning copy, compact Cancel geometry, and geometry below the visible-warning
threshold.

- [x] **Step 2: Couple state authority to committed and visible UI state**

Clear `/tasks` only after a resolvable selection commit and include the exact
Composer buffer in rollback. Reload `ConfigRuntime` inside each legacy admin
entry. Centralize feedback/latch replacement, disarm on resize, render the short
dirty-draft warning with highest priority, and never arm it below compact 38x3.
Keep `q` as direct tiny-terminal exit; `Esc` closes an active Cancel confirmation
before a following `Esc` exits. Align the private palette with its 11 live
commands without removing public typed Retry/Checkpoint compatibility.

- [x] **Step 3: Perform independent review and focused verification**

Resolve every review finding test-first. Require TUI 252 passed plus 2 doctests,
CLI 109 passed on Windows, npm 67 passed, formatting, focused warning-denied
Clippy, diff-check, and an independent Critical/Important/Minor 0/0/0 verdict.

- [x] **Step 4: Requalify exact commit 34da123 on Windows and WSL**

Run all three required workspace Cargo gates without provider credentials on
Windows. Archive exact commit `34da123d56488bffa4b9872a2b014f49a27e1368`,
verify its SHA-256 on both hosts, and run fake-only WSL formatting, TUI, Linux
CLI, reconnect, and workspace Clippy from a WSL-native extraction. Confirm no
residual product process/socket and do not touch the user's global nightly.

- [x] **Step 5: Complete Task 10 step 5 against the new PR head**

Push code and evidence, require the new Ubuntu/macOS/Windows PR checks, address
the two GitHub review threads with exact commit evidence, merge only when the
head is green, then qualify the newly published nightly from an isolated WSL
install including the explicitly authorized bounded real-provider canaries.

Completed on 2026-08-09: PR #26 merged as `ccedd4629b0b2b9f3087d16f86afe926a3e9e9f8`
after all six duplicate platform checks passed and both review threads were
resolved. Release run `31307865301` published
`0.1.1-nightly.20260809.ccedd46`. Its isolated WSL install, fake-only daemon and
four-provider baseline, six installed-wrapper PTY scenarios, state cleanup, and
one no-retry manual canary per actual provider completed. Codex and
Agy/Antigravity returned the canonical result; Claude quota/billing and Gemini
authentication remained explicit external account-readiness constraints.
