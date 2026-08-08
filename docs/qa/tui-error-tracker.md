# TUI Error and Usability Tracker

This is the durable working memo for Colay terminal UI defects. It is updated as
reproduction, implementation, review, Windows verification, and WSL verification
advance. It records product defects separately from external provider/account state.

Audit baseline: `origin/main`
`3b0f0d9c1b2b22f23750600edfd8517c8e3524d5` on 2026-08-08.

Status values:

- `confirmed`: reproduced in code or a deterministic test is missing;
- `scoped`: accepted into the current implementation design;
- `in progress`: a failing regression test or implementation exists;
- `fixed`: focused verification passes in the feature worktree;
- `verified`: required Windows/WSL and repository gates pass;
- `deferred`: intentionally assigned to a named follow-up;
- `external`: not a Colay product defect.

## Current milestone

Design: `docs/superpowers/specs/2026-08-08-tui-interaction-safety-design.md`

| ID | Severity | Status | Defect | Planned evidence |
| --- | --- | --- | --- | --- |
| TUI-001 | high | scoped | Default focus prevents immediate typing | reducer startup scenario |
| TUI-002 | high | scoped | `/` and `?` intercept Composer text and can replace a draft | literal path/URL/question tests |
| TUI-003 | medium | scoped | No caret, navigation, grapheme editing, or safe paste | buffer and cursor snapshots |
| TUI-004 | high | scoped | Draft clears before durable dispatch and on unknown command | fail-then-retry runtime test |
| TUI-005 | high | scoped | Medium layout permits invisible Inspector focus | width-boundary focus tests |
| TUI-006 | critical | scoped | Clipped approval content can still be approved | multi-page review-to-end tests |
| TUI-007 | high | scoped | Chat and legacy Cancel dispatch without confirmation | exact-task confirmation tests |
| TUI-008 | critical | scoped | Administration can control a task other than the chat selection | selector A / selection B bridge test |
| TUI-009 | critical | scoped | Refresh failure leaves an online writable-looking snapshot | online/offline/recovery runtime test |
| TUI-010 | medium | scoped | Compact copy confuses height/width and overclaims daemon execution | compact boundary snapshots |
| TUI-011 | medium | scoped | Large task/target lists lack usable selection and viewport | 100-task selection test |
| TUI-012 | medium | scoped | `Ctrl+Space` advertises Pause/Resume but always pauses | typed primary-control test |
| TUI-013 | medium | scoped | History and Full Log labels promise data that is not loaded | truthful loaded-window copy snapshots |
| TUI-014 | high | deferred | Synchronous IPC can freeze input/render for up to 10 seconds | persistent transport follow-up |
| TUI-015 | medium | scoped | Idle runtime redraws at 20 FPS and ignores Resize/Paste | counting backend and scripted events |
| TUI-016 | medium | scoped | Terminal control/bidi handling lacks an explicit visible application contract | OSC/CSI/C0/C1/bidi snapshots |
| TUI-017 | medium | deferred | Cold TUI startup can outrun command-consumer readiness | daemon readiness follow-up |
| TUI-018 | high | scoped | Raw-mode `Ctrl+C` is inconsistent and legacy drops modifiers | full-key modifier tests |
| TUI-019 | medium | deferred | Legacy admin remains actionable in severely clipped layouts | legacy component/responsive follow-up |
| TUI-020 | medium | deferred | Provider turns lack pending/running progress | projection follow-up |
| TUI-021 | high | scoped | Blocked integration details are unreachable from the review surface | non-approvable card snapshot |
| TUI-022 | medium | scoped | Feedback severity is discarded and can hide read-only state | non-color feedback snapshot |
| TUI-023 | medium | scoped | Task-switcher movement persists before Enter and Esc cannot revert | preview/commit/rollback tests |
| TUI-024 | medium | scoped | Selection persistence error leaves UI and durable selection divergent | runtime rollback test |
| TUI-025 | high | deferred | Durable messages before the loaded cursor cannot be paged into the TUI | indexed pagination follow-up |

## Design decisions

- Preserve the existing reducer/effect/driver/render architecture.
- Clear a Composer draft only after durable action acceptance.
- Derive focus order from the visible layout.
- Require the visual end of exact approval content before enabling `y`.
- Capture task IDs in every destructive or administration transition.
- Treat any unclassified refresh/dispatch transport failure as local offline and
  read-only until a valid refresh succeeds.
- Keep provider behavior identical; no provider-specific TUI policy is introduced.
- Use deterministic fake/test transports only in automated tests.
- Split asynchronous IPC, real pagination, atomic broadcast, and legacy consolidation
  into follow-up changes rather than weakening this milestone's reviewability.

## Audit evidence

- `cargo test -p orchestrator-tui` on the baseline: 42 passed, 0 failed.
- Wide/Medium/Narrow/TooSmall layout code and reducer behavior were inspected against
  the authoritative tree.
- The production driver ignores the refresh cursor and performs blocking IPC on the
  render thread; these are recorded as TUI-025 and TUI-014 rather than misrepresented
  as fixed here.
- Ratatui 0.29 currently filters terminal control characters before Crossterm output,
  but the application has no visible-escape contract; TUI-016 records that remaining
  integrity/usability gap without claiming confirmed OSC execution.
- No real Codex, Claude, Gemini, or Agy inference was invoked during this audit.

## Update log

- 2026-08-08: Created the focused TUI tracker from architecture, terminal-resilience,
  and user-scenario audits. Selected the safety-first interaction design and separated
  transport/pagination/legacy follow-ups.
