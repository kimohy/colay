# TUI Nonblocking Workspace Transport Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` (recommended) or `superpowers:executing-plans` task-by-task. Follow RED -> GREEN -> REFACTOR and the two review stages below.

**Goal:** Close TUI-014 by moving every chat-workspace driver call off the terminal thread while preserving at-most-once mutation, draft, selection, refresh, degradation, and terminal-restoration contracts.

**Architecture:** Keep `WorkspaceState` and rendering single-threaded. Add vendor-neutral request/completion transport types to `orchestrator-tui`, implement a capacity-one named worker actor in `orchestrator-cli`, and poll correlated completions without blocking. Use a read-only loading snapshot, one pending operation, completion-time refresh cadence, conditional composer commits, and fail-closed error classification.

**Tech Stack:** Rust 2024/1.95, standard-library channels, Crossterm 0.29, Ratatui 0.29, current-thread Tokio IPC bridge inside the CLI worker, deterministic virtual clocks/manual transports, Cargo workspace gates, GitHub Actions, PowerShell, and WSL PTY smoke tests.

**Approved design:** `docs/superpowers/specs/2026-08-10-tui-nonblocking-transport-design.md`

## Global Constraints

- Work only in `.worktrees/tui-nonblocking-transport` on branch `codex/tui-nonblocking-transport`, based on `origin/main` commit `19513625973df6d57c59b70ce0b0bc670fe00c53`.
- Do not delete this or any other worktree.
- Keep `orchestrator-tui` vendor-neutral: no Tokio, daemon, SQLite, provider, or CLI wire types.
- Keep `orchestrator-domain` vendor-neutral and I/O-free.
- Do not change persisted schemas, append-only audit semantics, redaction, approvals, command authority, or writable-worker worktree rules.
- Never add automatic mutation retries. Admission and completion IDs are exact and single-use.
- Tests and CI use deterministic fakes only. Never invoke real Codex, Claude, Gemini, or Agy inference from tests or CI.
- Do not use sleep or elapsed-time thresholds as positive correctness evidence. Channel/virtual-clock ordering must prove nonblocking behavior.
- Keep TUI-017, TUI-019, TUI-020, TUI-025, and daemon-side `AllRunning` fan-out outside this implementation.
- Use `apply_patch` for source/document edits and Rust `Command` with separated executable/arguments.
- Required final gates: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets --all-features -- -D warnings`; `cargo test --workspace --all-features`.
- Green isolated baseline: `orchestrator-tui` 252 passed/1 ignored plus 2 doctests; `colay` binary 109 passed.

## File Structure

- Create `crates/orchestrator-tui/src/chat/transport.rs`: driver/transport contracts, IDs, requests, completions.
- Modify `crates/orchestrator-tui/src/chat/mod.rs`: export contracts and runtime entry points.
- Modify `crates/orchestrator-tui/src/chat/state.rs`: explicit selection effects and exact checkpoints.
- Modify `crates/orchestrator-tui/src/chat/runtime.rs`: loading state, pending-operation machine, completion polling, refresh coalescing, fail-closed handling.
- Create `crates/orchestrator-cli/src/workspace_transport.rs`: capacity-one named worker and gated tests.
- Modify `crates/orchestrator-cli/src/main.rs`, `chat_tui.rs`, and `app.rs`: register, execute, and retain the actor.
- Modify `docs/qa/tui-error-tracker.md` and `docs/qa/tui-windows-wsl-verification-2026-08-08.md`: exact evidence.
- Modify `docs/qa/wsl-nightly-error-tracker.md` only for a newly observed WSL-specific defect.

### Task 1: Vendor-Neutral Transport Contract

**Files:** create `crates/orchestrator-tui/src/chat/transport.rs`; modify `runtime.rs` and `mod.rs`.

- [ ] **Step 1: Add RED contract tests**

Require every request/completion kind to preserve owned typed payloads, exact operation-ID extraction, and ID/kind matching without string parsing. Confirm the API contains no vendor type.

- [ ] **Step 2: Verify RED**

Run `cargo test --locked -p orchestrator-tui transport --all-features`.

Expected: compile failure because the transport types do not exist.

- [ ] **Step 3: Implement the minimal contract**

Move `DriverError` and `WorkspaceDriver` without behavior change. Add `WorkspaceOperationId`, owned `WorkspaceRequest`, typed `WorkspaceCompletion`, and `WorkspaceTransport`. Document `submit` and `try_completion` as nonblocking and non-retrying.

- [ ] **Step 4: Verify GREEN**

Run `cargo test --locked -p orchestrator-tui transport --all-features`, the full `orchestrator-tui` suite, and fmt check.

- [ ] **Step 5: Commit**

```powershell
git add crates/orchestrator-tui/src/chat/transport.rs crates/orchestrator-tui/src/chat/runtime.rs crates/orchestrator-tui/src/chat/mod.rs
git commit -m "refactor(tui): define workspace transport contract"
```

### Task 2: Explicit Selection and Composer Commit Semantics

**Files:** modify `crates/orchestrator-tui/src/chat/state.rs` and `runtime.rs`.

- [ ] **Step 1: Add RED state tests**

Add:

- `task_navigation_emits_an_exact_selection_persistence_effect`;
- `tasks_command_keeps_its_draft_until_selection_persistence_succeeds`;
- `selection_restore_never_overwrites_newer_composer_or_target_edits`; and
- `composer_clear_requires_the_exact_buffer_cursor_and_target_checkpoint`.

Cover task-pane Up/Down, task-switcher Enter, empty task list, `/tasks`, changed grapheme cursor, changed text, and changed target.

- [ ] **Step 2: Verify RED**

Run the two first named tests. Expected: assertions fail because selection is inferred by runtime and `/tasks` clears before persistence.

- [ ] **Step 3: Implement prepared selection/checkpoints**

Add `PreparedSelection` carrying exact selected task and `clear_composer_on_success`. Make task-pane movement and task-switcher commit emit it. Do not clear `/tasks` in the reducer. Add crate-private methods to capture exact composer buffer/cursor/target, clear only on exact match, and restore only prior task ID/index.

- [ ] **Step 4: Verify GREEN**

Run `cargo test --locked -p orchestrator-tui chat::state --all-features`, the full TUI suite, and fmt check.

- [ ] **Step 5: Commit**

```powershell
git add crates/orchestrator-tui/src/chat/state.rs crates/orchestrator-tui/src/chat/runtime.rs
git commit -m "refactor(tui): prepare durable selection effects"
```

### Task 3: Deterministic Runtime Effect Harness

**Files:** modify `crates/orchestrator-tui/src/chat/runtime.rs` tests.

- [ ] **Step 1: Add RED harness tests**

Require a manual completion to be absent before its virtual deadline and present exactly at it. Require an immediate adapter to preserve ID/kind/result. Make `ScheduledEvents::poll` advance virtual time with no queued input; never sleep.

- [ ] **Step 2: Verify RED**

Run `cargo test --locked -p orchestrator-tui manual_transport --all-features`. Expected: compile failure because the seam does not exist.

- [ ] **Step 3: Implement only test seams**

Keep production code free of test clocks. The core runtime accepts `WorkspaceTransport`; existing driver tests use an immediate adapter so the old safety suite stays deterministic.

- [ ] **Step 4: Verify GREEN and commit**

Run the manual transport filters and full TUI suite, then commit as `test(tui): add deterministic transport scheduler`.

### Task 4: Nonblocking Initial and Periodic Refresh

**Files:** modify `crates/orchestrator-tui/src/chat/runtime.rs`.

- [ ] **Step 1: Add RED behavior tests**

Add:

- `pending_initial_refresh_renders_resizes_and_quits_without_waiting`;
- `pending_periodic_refresh_keeps_focus_resize_and_redraw_live`;
- `refresh_ticks_are_single_flight_and_restart_from_completion_time`;
- `initial_refresh_error_is_escaped_after_terminal_progress`; and
- `invalid_periodic_completion_degrades_the_last_valid_snapshot`.

The first two assert a resized frame flush before the delayed virtual completion and exit at an earlier virtual time. The cadence test asserts starts at 200 ms and 200 ms after completion with no intermediate requests.

- [ ] **Step 2: Verify RED**

Run the `pending_initial_refresh` and `pending_periodic_refresh` filters. Expected: the current synchronous runtime cannot complete either scenario.

- [ ] **Step 3: Implement refresh states**

Start initial refresh without waiting, render a static valid loading projection, and do not reconcile the placeholder into retained state. Drain correlated completions at loop boundaries. Start one due periodic refresh only while idle, coalesce ticks, and update `last_refresh` at completion.

While refresh is pending, retain the normal 50 ms poll instead of repeatedly polling an expired deadline at zero duration. Preserve validate -> authority fingerprint -> terminal sanitize -> reconcile and recoverable degradation behavior.

- [ ] **Step 4: Verify GREEN**

Run pending/refresh/draw filters, the full TUI suite, and fmt check.

- [ ] **Step 5: Commit**

Commit as `feat(tui): refresh workspace without blocking input`.

### Task 5: Nonblocking Dispatch and Post-Accept Refresh

**Files:** modify `crates/orchestrator-tui/src/chat/runtime.rs`.

- [ ] **Step 1: Add RED behavior tests**

Add:

- `pending_dispatch_keeps_edit_resize_navigation_and_quit_live`;
- `repeat_enter_during_pending_dispatch_is_admitted_once`;
- `late_dispatch_acceptance_preserves_newer_composer_edits`;
- `unchanged_composer_clears_only_after_acceptance`;
- `accepted_dispatch_keeps_mutations_blocked_through_post_refresh`;
- `post_accept_refresh_failure_degrades_before_another_submit`;
- `rejected_dispatch_allows_an_explicit_retry`; and
- `dispatch_disconnect_is_sticky_across_valid_refreshes`.

Use virtual ordering, exact `WorkspaceAction` equality, and exact draft contents.

- [ ] **Step 2: Verify RED**

Run the `pending_dispatch` and `late_dispatch_acceptance` filters. Expected: direct dispatch blocks or unconditional clear loses the newer draft.

- [ ] **Step 3: Implement dispatch states**

On admission, capture the prepared action and composer checkpoint and retain the draft. Continue local input but reject additional persistent effects without queueing. Apply only exact ID/kind completion.

Accepted completion conditionally clears the unchanged composer, sets feedback, and immediately submits one authoritative refresh while retaining exclusive authority. Rejected unlocks without degradation. Driver/channel/protocol uncertainty after admission latches sticky mutation uncertainty and never retries.

- [ ] **Step 4: Verify GREEN**

Run dispatch, post-accept, mutation-uncertainty, and full TUI suites.

- [ ] **Step 5: Commit**

Commit as `feat(tui): dispatch without blocking input`.

### Task 6: Nonblocking Selection, Busy Policy, and Exit Safety

**Files:** modify `crates/orchestrator-tui/src/chat/runtime.rs` and `state.rs`.

- [ ] **Step 1: Add RED behavior tests**

Add:

- `pending_selection_keeps_resize_composer_and_quit_live`;
- `selection_success_clears_only_the_unchanged_tasks_command`;
- `selection_failure_restores_task_but_preserves_newer_draft_and_target`;
- `busy_refresh_rejects_mutation_without_losing_the_draft`;
- `busy_operation_blocks_administration_but_not_local_overlays`;
- `worker_disconnect_classifies_read_and_mutation_failures_separately`;
- `wrong_operation_id_or_kind_fails_closed`; and
- `quit_drops_pending_completion_authority_without_waiting`.

- [ ] **Step 2: Verify RED**

Run the `pending_selection` and `quit_drops_pending_completion` filters.

- [ ] **Step 3: Implement selection/exit paths**

Submit explicit prepared selection once. Success conditionally clears the composer; failure restores only prior task ID/index and latches uncertainty after admission. Mailbox rejection before admission restores selection and degrades unavailable/read-only without claiming acceptance ambiguity.

Allow Quit immediately. Never join or wait in the runtime. Block administration until idle, retain local overlays, and escape every new feedback/error through existing boundaries.

- [ ] **Step 4: Verify GREEN**

Run selection, worker-disconnect, quit, full TUI, and TUI Clippy gates.

- [ ] **Step 5: Commit**

Commit as `feat(tui): persist selection without blocking input`.

### Task 7: CLI Named Worker Actor and Production Wiring

**Files:** create `crates/orchestrator-cli/src/workspace_transport.rs`; modify `main.rs`, `chat_tui.rs`, and `app.rs`.

- [ ] **Step 1: Add RED actor tests**

With a channel-gated fake driver add:

- `submission_returns_before_a_gated_driver_completion`;
- `actor_allows_exactly_one_outstanding_request`;
- `actor_preserves_operation_id_kind_and_result`;
- `late_result_after_consumer_drop_is_discarded_cleanly`; and
- `worker_panic_disconnects_without_blocking_the_caller`.

Channels prove positive ordering. A bounded watchdog may only abort a deadlock; elapsed time cannot determine success.

- [ ] **Step 2: Verify RED**

Run `cargo test --locked -p colay --bin colay workspace_transport --all-features`. Expected: module/type compile failure.

- [ ] **Step 3: Implement the actor**

Use named thread + `sync_channel(1)` ingress + typed result egress. Generate checked monotonic IDs, retain one outstanding ID/kind, use caller-side `try_send`/`try_recv`, execute FIFO, and never retry. A late send after receiver drop returns and exits cleanly.

Remove `chat_tui::request_ipc` child-thread spawn/join. The production driver now blocks only on the actor thread. Keep daemon IPC timeouts and wire payloads unchanged.

- [ ] **Step 4: Wire one actor across sessions**

Construct after async driver connection and before terminal entry. Pass it to every workspace session, retain it during legacy administration, and drop it only after terminal restoration on Quit/error.

- [ ] **Step 5: Verify GREEN**

Run actor, chat TUI, app TUI, full `colay` binary, full TUI, and focused Clippy gates.

- [ ] **Step 6: Commit**

```powershell
git add crates/orchestrator-cli/src/workspace_transport.rs crates/orchestrator-cli/src/main.rs crates/orchestrator-cli/src/chat_tui.rs crates/orchestrator-cli/src/app.rs
git commit -m "feat(cli): run TUI workspace IPC on a persistent actor"
```

### Task 8: Independent Reviews and Full Local Gates

**Files:** all changed source/test files.

- [ ] **Step 1: Run specification review**

Use a read-only reviewer to compare every design requirement and planned test with the diff. Fix all Critical/Important findings test-first and record code evidence for any rejected suggestion.

- [ ] **Step 2: Run code-quality review**

Use a fresh read-only reviewer after specification fixes. Inspect actor lifecycle, correlation, error classification, checkpoints, terminal exit, busy-loop risk, and test determinism.

- [ ] **Step 3: Run required clean-tree gates**

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
git diff --check
git status --short
```

All commands must exit 0. Only intentionally uncommitted QA evidence may remain before its evidence commit.

- [ ] **Step 4: Commit review fixes**

Use narrowly scoped messages. Retain useful RED/GREEN history through review.

### Task 9: Windows and WSL Source QA

**Files:** modify `.github/workflows/ci.yml`,
`crates/orchestrator-tui/src/lib.rs`,
`scripts/qa/test_tui_pty_scenario_runner.py`,
`scripts/qa/test-windows-conpty-scenario-harness.ps1`,
`docs/qa/tui-error-tracker.md`, and
`docs/qa/tui-windows-wsl-verification-2026-08-08.md`.

- [ ] **Step 1: Run Windows focused PTY/manual scenarios**

Build the exact branch binary and exercise fake delayed initial projection, periodic projection, dispatch/post-refresh, selection, Resize, Paste/edit, dirty-draft Quit, and actor disconnect. Capture exact commit, binary version/hash, OS/Rust versions, commands, exits, and residue checks. Do not invoke a real provider.

- [ ] **Step 2: Run WSL source-binary PTY scenarios**

Use an isolated WSL QA root and a real PTY. Repeat the delayed fake scenarios and verify raw mode, alternate screen, bracketed paste, socket/process cleanup, and zero worktree/lease/task residue.

- [ ] **Step 3: Keep a real product smoke in CI**

Build the `colay` binary with `test-fixtures` on Linux and Windows, then pass its
absolute path to the platform PTY harness. Block the initial refresh with the
deterministic transport fixture and prove that the loading screen renders, the
process remains responsive to `Ctrl+C`, terminal modes restore, and no product
process or state residue remains. Preserve each harness's standalone self-tests
and keep every automated path fake-only.

- [ ] **Step 4: Update tracker truthfully**

Keep TUI-014 `deferred` until both platforms and full gates pass. Then set only
TUI-014 to source-qualified `fixed`, add exact evidence, and retain TUI-017,
TUI-019, TUI-020, and TUI-025 as deferred. Move TUI-014 to `verified` only after
all Task 10 PR, CI, merge, nightly, and clean-install steps pass.

- [ ] **Step 5: Commit source QA evidence**

```powershell
git add .github/workflows/ci.yml scripts/qa/test_tui_pty_scenario_runner.py scripts/qa/test-windows-conpty-scenario-harness.ps1
git commit -m "test(qa): exercise TUI product transport in CI"
git add crates/orchestrator-tui/src/lib.rs docs/superpowers/plans/2026-08-10-tui-nonblocking-transport.md docs/superpowers/specs/2026-08-10-tui-nonblocking-transport-design.md
git add docs/qa/tui-error-tracker.md docs/qa/tui-windows-wsl-verification-2026-08-08.md
git commit -m "docs(qa): qualify nonblocking TUI transport"
```

### Task 10: PR, CI, Merge, Nightly, and Clean-Install WSL Verification

- [ ] **Step 1: Publish safely**

Fetch `origin/main`, inspect divergence, rebase only when clean/conflict-free, rerun affected gates, push the branch, and open a PR containing design, RED/GREEN evidence, Windows/WSL source evidence, limits, and exact commands.

- [ ] **Step 2: Review PR and CI**

Inspect every GitHub Actions job/log with the CI-fix workflow. Fix repository defects; rerun a flake only with evidence of infrastructure failure. Require all supported Windows/Linux/macOS checks green.

- [ ] **Step 3: Merge only after green**

Use the established merge method. Record PR number, merge SHA, and exact CI run IDs. Do not claim completion from branch-only evidence.

- [ ] **Step 4: Verify nightly publication**

Wait for the exact merge-triggered nightly. Confirm package version, artifact digest, release run, and npm `nightly` convergence to the merge.

- [ ] **Step 5: Run WSL clean-install user QA**

In fresh isolated npm prefix/state/config/runtime roots:

- install the exact nightly;
- confirm `which colay` and `colay --version` resolve to it;
- run fake daemon/provider PTY scenarios for delayed initial, refresh, dispatch, selection, Resize, Paste, and Quit;
- include Codex, Claude, Gemini, and Agy in compatibility/doctor discovery without real inference in automation;
- perform separately authorized actual-provider canaries only as manual evidence, classifying auth/billing limits accurately; and
- verify integrity plus zero live leases/claims/worktrees, owned processes/sockets, and QA workspace files.

- [ ] **Step 6: Record release delta without a docs-release loop**

Put merge/nightly evidence in the PR/final handoff or a deliberately scoped QA record. Distinguish code-bearing source qualification from later docs-only nightly versions.

## Completion Definition

Completion requires implementation, deterministic tests, two independent reviews, required local gates, exact PR CI, merge, nightly publication, and WSL clean-install PTY verification to pass. Only then is TUI-014 `verified`. Provider authentication or billing failure remains an external limitation, never a Colay pass or failure.
