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
Transport design:
`docs/superpowers/specs/2026-08-10-tui-nonblocking-transport-design.md`

| ID | Severity | Status | Defect | Planned evidence |
| --- | --- | --- | --- | --- |
| TUI-001 | high | verified | Default focus prevents immediate typing | reducer startup scenario |
| TUI-002 | high | verified | `/` and `?` intercept Composer text and can replace a draft | literal path/URL/question tests |
| TUI-003 | medium | verified | No caret, navigation, grapheme editing, or safe paste | buffer and cursor snapshots |
| TUI-004 | high | verified | Draft clears before durable dispatch and on unknown command | fail-then-retry runtime test |
| TUI-005 | high | verified | Medium layout permits invisible Inspector focus | width-boundary focus tests |
| TUI-006 | critical | verified | Clipped approval content can still be approved | multi-page review-to-end tests |
| TUI-007 | high | verified | Chat and legacy Cancel dispatch without confirmation | exact-task confirmation tests |
| TUI-008 | critical | verified | Administration can control a task other than the chat selection | selector A / selection B bridge test |
| TUI-009 | critical | verified | Refresh failure leaves an online writable-looking snapshot | online/offline/recovery runtime test |
| TUI-010 | medium | verified | Compact copy confuses height/width and overclaims daemon execution | compact boundary snapshots |
| TUI-011 | medium | verified | Large task/target lists lack usable selection and viewport | 100-task selection test |
| TUI-012 | medium | verified | `Ctrl+Space` advertises Pause/Resume but always pauses | typed primary-control test |
| TUI-013 | medium | verified | History and Full Log labels promise data that is not loaded | truthful loaded-window copy snapshots |
| TUI-014 | high | fixed | Synchronous IPC can freeze input/render for up to 10 seconds | persistent transport actor plus Windows/WSL initial, periodic, dispatch, and selection PTY scenarios |
| TUI-015 | medium | verified | Idle runtime redraws at 20 FPS and ignores Resize/Paste | counting backend and scripted events |
| TUI-016 | medium | verified | Terminal control/bidi handling lacks an explicit visible application contract | OSC/CSI/C0/C1/bidi snapshots |
| TUI-017 | medium | deferred | Cold TUI startup can outrun command-consumer readiness | daemon readiness follow-up |
| TUI-018 | high | verified | Raw-mode `Ctrl+C` is inconsistent and legacy drops modifiers | full-key modifier tests |
| TUI-019 | medium | deferred | Legacy admin remains actionable in severely clipped layouts | legacy component/responsive follow-up |
| TUI-020 | medium | deferred | Provider turns lack pending/running progress | projection follow-up |
| TUI-021 | high | verified | Blocked integration details are unreachable from the review surface | non-approvable card snapshot |
| TUI-022 | medium | verified | Feedback severity is discarded and can hide read-only state | non-color feedback snapshot |
| TUI-023 | medium | verified | Task-switcher movement persists before Enter and Esc cannot revert | preview/commit/rollback tests |
| TUI-024 | medium | verified | Selection persistence error leaves UI and durable selection divergent | runtime rollback test |
| TUI-025 | high | deferred | Durable messages before the loaded cursor cannot be paged into the TUI | indexed pagination follow-up |
| TUI-026 | high | verified | `TooSmall` mode can accept paste into a hidden draft | state/runtime hidden-paste tests |
| TUI-027 | critical | verified | Raw-control and literal-text review documents can sanitize to the same approval fingerprint | plan/integration raw-fingerprint collision tests |
| TUI-028 | high | verified | Inline Inspector and writable recovery can retain stale local selection authority | wide/narrow rendering and authoritative `Some`/`None` recovery tests |
| TUI-029 | high | verified | Modified picker commit keys can turn a preview into selection/target authority | modified target/task picker tests |
| TUI-030 | high | verified | Concurrent `global_doctor` fixtures can exhaust capacity or let singleton work starve an atomic pair | bounded-capacity and pair-priority harness tests |
| TUI-031 | high | verified | Ignored or no-op paste can leave dirty-draft quit confirmation armed | paste/quit-latch state, runtime, and final WSL PTY tests |
| TUI-032 | high | verified | Quit confirmation can be disarmed while its imperative warning remains visible | stored-feedback, redraw, task-pane PTY, and final Windows workspace tests |
| TUI-033 | high | verified | Fixed-viewport runtime re-queries the host terminal size and fails with `WouldBlock` in non-TTY CI | size-failing backend plus fixed Crossterm runtime tests |
| TUI-034 | medium | verified | Refresh/event tests use wall-clock sleeps, so scheduler overshoot changes state-transition order | exact virtual-clock and repeated runtime-suite tests |
| TUI-035 | medium | verified | `/tasks` can leave its command draft after a successful commit or clear it when no task was committed | success, same-selection, read-only, empty, disappeared-preview, shortcut, and rollback tests |
| TUI-036 | medium | verified | Returning to administration reuses the TUI startup configuration instead of reloading current provider/profile settings | two-entry config reload and call-signature contract tests |
| TUI-037 | high | verified | Refresh, reconciliation, or resize can replace the quit warning while leaving a destructive dirty-draft latch armed | refresh, reconciliation, and resize two-press runtime tests |
| TUI-038 | medium | verified | Command palette advertises unavailable controls and omits the live `/admin` command | parser/render parity at 60, 80, and 110 columns |
| TUI-039 | high | verified | Read-only, compact, or compact-Cancel rendering can hide the destructive meaning of the next `Ctrl+C` | 60-column read-only, 38x3 Cancel, and below-threshold no-arm tests |
| TUI-040 | medium | verified | Ratatui can show the cursor before bracketed paste and the alternate screen are restored | normal, error, panic, and PTY semantic-state restoration ordering |
| TUI-041 | high | verified | Reapplying sticky mutation uncertainty can continuously replace the visible dirty-draft quit warning | failed-admission and successful-refresh race tests plus mutation-disconnect PTY |
| TUI-042 | high | verified | Repeated recoverable read degradation can continuously replace the visible dirty-draft quit warning | repeated read-failure runtime regression plus read-disconnect PTY |
| TUI-043 | medium | verified | Separately versioned Ratatui/Crossterm output paths can interleave terminal cleanup writes, while Windows ConPTY canonicalizes even an atomic mode batch | exact source batch/flush test, minimal ConPTY calibration, and semantic state at LeaveAlternateScreen |

## Design decisions

- Preserve the existing reducer/effect/driver/render architecture.
- Clear a Composer draft only after durable action acceptance.
- Derive focus order from the visible layout.
- Require the visual end of exact approval content before enabling `y`.
- Capture task IDs in every destructive or administration transition.
- Treat any unclassified refresh/dispatch transport failure as local offline and
  read-only until a valid refresh succeeds.
- Ignore paste while the layout is `TooSmall`; preserve the hidden draft and
  dispatch nothing.
- Compute a private review digest over raw authority and document bytes before
  presentation sanitation. Do not retain raw controls in the presentation
  snapshot; the digest only invalidates visually colliding review readiness.
- On writable recovery, restore selection from the authoritative Inspector,
  including `None`, clear the local index, and never persist a stale preview.
- Require unmodified picker commit presses before changing selection or target
  authority.
- Treat every paste event as intervening input for dirty-draft quit confirmation,
  even when layout, focus, overlay, or the byte limit makes the paste a no-op.
- Keep the dirty-draft quit latch and its warning in sync: accepted intervening
  keys and paste clear only that exact warning and preserve unrelated feedback.
- Use Ratatui's authoritative current viewport instead of re-querying the host
  terminal after construction, including for fixed and in-memory backends.
- Drive scheduled refresh tests with exact virtual time; production event sources
  continue to use monotonic wall time at poll and refresh completion boundaries.
- Treat `/tasks` as a local navigation command: clear it only after a resolvable
  selection is committed, preserve unrelated `Ctrl+P` drafts, and restore the
  exact Composer buffer and cursor if selection persistence is uncertain.
- Reload layered configuration at every administration entry. The legacy TUI
  entry point cannot accept a startup `ConfigRuntime` snapshot.
- Keep dirty-draft quit authority coupled to visible copy. Feedback replacement,
  reconciliation, paste, accepted keys, and resize disarm the old authority.
  Render `[WARN] Ctrl+C again: discard draft` ahead of lower-priority copy; in
  compact mode it arms only at 38x3 or larger, where the full warning also fits
  inside the Cancel overlay. At smaller geometry `q` exits directly; `Esc`
  closes an active Cancel confirmation before a following `Esc` exits.
- Render and parse only live palette commands, including `/admin`. Retain the
  public typed Retry/Checkpoint intents and defensive driver rejection for API
  compatibility without advertising dead TUI controls.
- Bound `global_doctor` fake fixtures and prioritize a waiting
  atomic pair over later singleton admissions.
- Keep provider behavior identical; no provider-specific TUI policy is introduced.
- Use deterministic fake/test transports only in automated tests, with the
  fake-only boundary covering every configured provider.
- Construct the Ratatui terminal before its mode guard. Own cleanup cursor state
  in that guard and emit ANSI Hide, DisablePaste, and LeaveAlternateScreen in
  one stdout lock and one flushed `write_all` call, followed by raw-mode
  restoration and ANSI Show. This keeps normal, error, panic, and Drop fallback
  ordering independent of Ratatui's separately versioned Crossterm backend.
  Windows ConPTY can serialize that exact atomic input as
  DisablePaste, Hide, LeaveAlternateScreen; Windows acceptance therefore pairs
  the source-level atomicity test with the semantic requirement that paste is
  disabled and the cursor is hidden at LeaveAlternateScreen, no Show occurs
  between cleanup Hide and Leave, and the final cursor event is Show.
- Apply sticky mutation uncertainty once, reapply its read-only snapshot after
  valid refreshes, and preserve an already-visible dirty-draft quit warning and
  its second-press authority across both sticky mutation and repeated
  recoverable read degradation.
- Run workspace refresh, dispatch, and selection persistence through one
  persistent capacity-one actor with unique operation IDs and exact completion
  matching. Never retry an uncertain mutation or execute provider work on the
  terminal thread.
- Keep real pagination, atomic broadcast, and legacy consolidation in named
  follow-ups rather than weakening this milestone's reviewability.

## Audit evidence

- `cargo test -p orchestrator-tui` on the baseline: 42 passed, 0 failed.
- Wide/Medium/Narrow/TooSmall layout code and reducer behavior were inspected against
  the authoritative tree.
- The audited baseline ignored the refresh cursor and performed blocking IPC on the
  render thread. The current TUI-014 candidate moves workspace I/O to a persistent
  nonblocking transport actor; indexed historical pagination remains TUI-025.
- Exact-source candidate `d98e908a10e5` passed all seven functional transport
  scenarios on Windows ConPTY and WSL PTY, then exposed two additional lifecycle
  defects instead of being accepted: terminal restoration was out of order on both
  platforms, and WSL mutation-disconnect evidence could starve the dirty-draft quit
  warning. Candidate `845dc80aa2f0` fixed those paths and repeated recoverable-read
  starvation; its WSL strict suite passed 7 of 7 with summary SHA-256
  `038ab032703ec72d6e04eda46b9a04411d2d7571c9edb847ef786fb5328e6bab`.
  Windows passed all seven functional contracts but only 2 of 7 strict cleanup
  checks: five raw streams contained DisablePaste before the cleanup Hide.
  Candidate `4e3f66377915` moved Hide/Show onto the control stdout and passed WSL
  7 of 7, but an initial byte-order gate rejected Windows because it observed
  DisablePaste before Hide. The retained Windows diagnostic summary SHA-256 is
  `d3679c9f10c90ca352faa7dae779279b083e61aec8a9e2cdf9c0ef56315dfea4`.
  Candidate `02b740e1a12d` batches Hide+DisablePaste+LeaveAlternateScreen under one
  stdout lock and one write. Its 8,898,560-byte source archive SHA-256 is
  `3fe5e61da404a54baac3ca7e19007f47c1243288ee690f0cd9a986680d604f95`.
- A 347-byte minimal Windows child independently wrote the exact 22-byte
  Hide+DisablePaste+LeaveAlternateScreen batch with one `write_all` and one
  flush. ConPTY serialized it as DisablePaste+Hide+LeaveAlternateScreen, exactly
  matching the Colay observation. The child source, executable, capture, and
  calibration evidence SHA-256 values are respectively
  `08ae0b486b3caa38fc9e22377472b78c97f2f88586d4d6d2e837c08b90954650`,
  `6c008a2bede809be67e880a2543baa0ad62972b9ef492d8eb6ae18deda8b16a8`,
  `d0e6c6e34746a99c1c64b2c150e46c5e210a40823248cbb00314114ee6266fdb`,
  and `5abb44bdbe74ad40483e6443d8bf03cb624c319fbd58060390bb7a7a9abee22f`.
  This corrected the QA oracle rather than weakening the product invariant.
- Exact-source Windows ConPTY qualification at `02b740e1a12d` passed all seven
  functional, VT-screen, semantic cleanup, marker/audit/release, at-most-once,
  and dual-`Ctrl+C` scenarios. Every Leave observed paste disabled and cursor
  hidden, no Show appeared between cleanup Hide and Leave, the final cursor
  event was Show, and owned residue was zero. Its binary SHA-256 is
  `51719edac8d7d29e9c16e7d8e063c36d9e1eb24dc2b1257ee0a6273297b1e35f`;
  summary and deep-audit SHA-256 values are
  `778e91778fee186345ac60323707bc32c098f39c594843cdb1abc6352b052751`
  and `558c238cc31079792ee437ef539534a1c09b198effb14b3c276971319720e8d2`.
- The same archived source passed all seven strict WSL PTY scenarios. Every raw
  stream contained an exact contiguous Hide+DisablePaste+LeaveAlternateScreen
  batch, Leave state was hidden/paste-off/alternate-off, the final Show restored
  cursor visibility, termios was restored, and process/socket/database/session
  residue was zero. Its binary SHA-256 is
  `2085203776e7113763a641e41940e08960bd72671a9577f21dc08c305b494e71`;
  summary, deep-audit, and terminal-state-audit SHA-256 values are
  `64101e4d2e3274c44d761932b99eceacd67420076b577756b5a75415cc1f1777`,
  `0f376ae039cdf50654c0987264a500cf2e8e39cdcf898240953ae95103ded4dd`,
  and `0e590e30ee856bbb8e25e0532731cd5adbef73bebb78bf81796a807bd16130dc`.
- At `02b740e1a12d`, the TUI suite passes 313 tests with one intentional manual
  benchmark ignored, all five doctests pass, warning-denied all-target/all-feature
  TUI Clippy passes, and an independent review reports no blocker or high finding.
  On the final comment/documentation descendant, formatting, warning-denied
  full-workspace Clippy, and the full all-feature workspace suite all exit 0;
  the full suite completed in 904.8 seconds. The Windows ConPTY harness passes
  both its self-test and a blocked-initial-refresh smoke against the actual
  test-fixture `colay.exe`; the Linux PTY harness passes 34 of 34 tests when the
  actual test-fixture `colay` is supplied and preserves its 33-pass/1-skip
  developer path when it is not. Both product smokes prove that the loading UI
  remains rendered and responsive to `Ctrl+C` while refresh is blocked, restore
  terminal state, leave no product process or state residue, and remain fake-only.
  CI now builds that deterministic product fixture and supplies it to the Linux
  and Windows harnesses; execution in GitHub PR CI remains a Task 10 boundary.
  The compatibility-matrix check and 11 release-script tests also exit 0. A
  default-feature production release binary passed version/root-help/TUI-help
  smoke without creating its isolated `COLAY_HOME`.
- Independent CI product-smoke review found one low-severity false-positive path
  in the Windows oracle: it reported a constant final-Show count and could accept
  duplicate Show sequences after LeaveAlternateScreen. A deterministic negative
  self-test first reproduced that acceptance; the oracle now counts Shows after
  Leave, requires exactly one, and reports the observed count. Both the product
  smoke and standalone ConPTY self-test pass after the correction.
- The baseline relied on Ratatui filtering without an application-visible escape
  contract. TUI-016 is now verified by application-boundary control/bidi snapshots
  and TestBackend/Crossterm byte checks without claiming confirmed OSC execution.
- No real Codex, Claude, Gemini, or Agy inference was invoked during this audit.
- The fake-only guard applies to every configured provider, not only the provider
  named by a scenario; automated evidence must never fall through to a real CLI.
- Historical Windows gates at exact HEAD `8a146ab` passed: fmt, warning-denied full
  workspace Clippy, and the required full-workspace test retry (60 top-level
  sections, 1,154 passed, 0 failed, 1 intentional ignored). The first full-test
  attempt is retained as non-authoritative diagnostics: Windows OS error 5
  occurred before executable startup, while direct listing, the focused 1-of-1
  test, and the uncontended full retry all passed.
- Historical WSL source qualification at exact commit
  `8a146ab9f7d345339063e9d324f405e05c07f934` and tree
  `8fd59f5ac83c7aeb63ed56d743f055b8168a35ab`
  passed the focused TUI/CLI/reconnect suites, warning-denied workspace Clippy,
  uncontended 36-test `global_doctor`, isolated install, real bracketed-paste PTY,
  database/process cleanup, and the 75-of-75 final verifier. Commit `3b03067`
  superseded that source candidate with the TUI-031 correction.
- Historical full WSL parent qualification at exact commit
  `3b030675044331bc62d8c34b8bd83cbfe3a43755` and tree
  `2488c373707245f8129cfa6b3a248f1bda38b662` passed 229 TUI tests plus 2
  doctests, the CLI/reconnect suites, warning-denied workspace Clippy,
  uncontended 36-test `global_doctor`, isolated install, the TUI-031 real-paste
  PTY scenario, database/process cleanup, and the 95-of-95 verifier.
- Current 141a WSL delta qualification at exact commit
  `141a68b4a891370b0ad879bd26b6b781e8af0ec1` and tree
  `65f9e4ed2c14a2c179333b4a1858d143a1ea1872` passed 234 TUI tests plus 2
  doctests, the CLI/reconnect suites, warning-denied workspace Clippy, isolated
  install, the Tasks-pane TUI-032 paste/warning PTY, cleanup, and the 214-of-214
  verifier. The exact delta touches only TUI runtime/state; the unchanged 3b
  `global_doctor` result is inherited scope evidence and was not rerun or
  relabeled as a WSL 141a execution. Final 141a Windows gates then passed fmt,
  warning-denied workspace Clippy, 67 npm tests, and the authoritative full Cargo
  retry with 1,160 top-level passes, 0 failures, and 1 intentional ignore. That
  Windows retry executed `global_doctor` at 36 of 36 and `global_plan_first` at
  10 of 10. No result makes a deployed-nightly claim.
- PR #26 CI at source/docs HEAD `89ed2eb` reproduced TUI-033 and TUI-034 twice:
  both Ubuntu jobs failed the fixed-Crossterm runtime test with OS error 11
  `WouldBlock`, while both macOS jobs failed it with OS error 35 and five
  scheduler-sensitive refresh scenarios. Both Windows jobs passed. The failures
  occurred in the fake-only `Test without provider credentials` step; formatting
  and warning-denied Clippy passed on all three platforms.
- Exact correction commit `797a60bc9de40c92ebe8c25ae67fd018fd0e4995`
  passed final Windows formatting, warning-denied workspace Clippy, 67 npm tests,
  the full all-feature workspace suite, and 20 repeated runs of all 45 runtime
  tests. The same archived source passed WSL formatting, TUI 237+2, CLI 100,
  reconnect 3, and warning-denied workspace Clippy. The archive SHA-256 was
  `55bb42ae147f2a6b241716814d23e0872c1ae5f19111c014a17eb146be4c006f`.
- Review-follow-up code commit `34da123d56488bffa4b9872a2b014f49a27e1368`
  (tree `b44280ac299849ee898eab0793e4f64f3e1446a1`) fixes TUI-035..039.
  Final Windows formatting, warning-denied workspace Clippy, and the full
  all-feature workspace suite exited 0 in one 773.6-second command; named results
  include TUI 252 passed plus 2 doctests with 1 intentional benchmark ignored,
  CLI 109 passed, `global_doctor` 36 passed, and `global_plan_first` 10 passed.
  npm passed 67 of 67. The exact 8,202,240-byte archive SHA-256
  `908ca4f0afb8e44b86b92bc0a02eb2ac2779c90c647bfc44411c15945549c137`
  extracted as 386 files to a WSL-native path. Ubuntu 24.04.3 / WSL2 then passed
  formatting, TUI 252 plus 2 doctests, Linux CLI 102, reconnect 3, and
  warning-denied workspace Clippy with no provider executable on the restricted
  PATH, no provider credentials, no residual product process, and no socket.
- PR #26 merged reviewed head `de238d225b0c0b68be05ba5eb0cfc3d6b0c056df`
  as `ccedd4629b0b2b9f3087d16f86afe926a3e9e9f8` after all six duplicate
  Ubuntu/macOS/Windows push and pull-request jobs passed and both review threads
  were resolved. Release run `31307865301` published exact package
  `0.1.1-nightly.20260809.ccedd46`; all build, validation, three-platform smoke,
  attestation, and npm jobs passed.
- The exact deployed package clean-installed into an isolated Ubuntu 24.04 WSL
  root without changing the user's global Colay or `$HOME/.colay`. Fake-only
  migration/compatibility/doctor/daemon checks, 32 concurrent status calls, four
  provider plan-only turns, and six installed-wrapper PTY scenarios passed. The
  final schema was 17 with migrations 1 through 17, integrity `ok`, zero foreign
  key violations, and no writable-task, worktree, lease, or claim rows. All four
  workspace directories remained empty, and no live daemon, socket, or QA
  process remained.
- Manual deployed-nightly canaries used a fresh state root per provider, one
  enabled provider, zero retries, no fallback, no API-key environment variables,
  and no writable operation. Codex 0.146.0 and Agy/Antigravity 1.1.11 returned
  the exact success token. Claude 2.1.220 reached a durable external
  quota/billing constraint, and Gemini 0.53.1 reached a durable external
  non-interactive authentication constraint; neither is a Colay defect. Tests
  and CI remained fake-only.

## Update log

- 2026-08-08: Created the focused TUI tracker from architecture, terminal-resilience,
  and user-scenario audits. Selected the safety-first interaction design and separated
  transport/pagination/legacy follow-ups.
- 2026-08-08 UTC / 2026-08-09 KST: Focused Windows verification at final code
  candidate `bb75ee1f9d8789b3bbe9430a64ef5b9bb3adb5fe` passed 327 tests with 0
  failures and one explicitly manual benchmark ignored. The earlier `fb4a50c`
  evidence is retained but superseded after WSL exposed Linux-only fixture-helper
  warnings. This entire candidate is now historical and superseded by `8a146ab`.
- 2026-08-09: Review corrections at `654b48a` added TUI-026..029. The
  `global_doctor` harness was bounded at `5498754` and then superseded by
  pair-priority fairness at `8a146ab`. The now-historical Windows evidence at `8a146ab`
  includes TUI 228+2, CLI bridge 107, `global_doctor` 36 in 96.75 seconds,
  both focused fairness tests, focused Clippy, and all three required Cargo gates.
  The authoritative full-workspace retry passed 1,154 tests with no failures.
  WSL source verification passed at that same historical commit with manifest
  SHA-256 `c782b91d289787d80bcfd803bb3307695f630d2ca987ab39bbd5ad7216e5aa99`.
  The then-named non-deferred items were `verified` at that exact candidate;
  deferred items remain assigned to their named follow-ups. See
  `docs/qa/tui-windows-wsl-verification-2026-08-08.md`.
- 2026-08-09: Independent final review found TUI-031: an ignored or no-op paste
  did not break the advertised consecutive-`Ctrl+C` sequence. Four reducer
  scenarios failed before the correction and five reducer/runtime scenarios
  passed afterward at `3b03067`. Final WSL exact-source requalification then
  passed the real `TooSmall` paste-disarm sequence: pre-paste quit warning,
  ignored paste with the exact draft preserved, restored `INFO` without `WARN`,
  and a newly required first/second `Ctrl+C` sequence. TUI-031 is now `verified`.
  That historical 3b manifest SHA-256 is
  `03d6f0ede67ae792304f405d6d76374a318ed118ad8b87851ffe7ff912ea625f`.
- 2026-08-09: A fresh final review found TUI-032: the TUI correctly disarmed the
  quit latch but could leave the imperative "press Ctrl+C again" warning visible.
  Stored-feedback and ignored-key redraw tests failed before the correction and
  the full TUI suite passed 234 tests afterward at `141a68b`. Exact-source WSL
  delta qualification then passed the Tasks-pane paste scenario: the stale
  warning cleared and redrew after ignored paste, and the next `Ctrl+C` armed a
  new warning before the following press exited. Its manifest SHA-256 is
  `dd4ef4bd83ecc48a37bf4f71bd6c08462eabb73bfe33ef3cf298803d77b1e938`.
  Final 141a Windows/repository gates then passed. The authoritative full Cargo
  retry SHA-256 is
  `8d50f304a4daafda506d96389c5094bd07a2c7e2de3c285e21a1677a87b5aa93`;
  the first attempt's pre-start Git OS error 5 is retained as non-authoritative
  diagnostics. TUI-032 is now `verified`.
- 2026-08-09: The first PR #26 CI run found TUI-033 and TUI-034. Root-cause
  analysis traced TUI-033 to `run_loop_with_state` calling `Backend::size()`
  after Ratatui had already established a fixed viewport, and TUI-034 to
  `ScheduledEvents` sleeping on the host clock. The focused correction now uses
  the current Ratatui frame area and an exact event-source test clock. Portable
  size-failure and clock regressions pass, the final local TUI suite passes 237
  tests with one intentional ignore, and 20 repeated 45-test runtime suites pass.
  Exact-source Windows and WSL gates plus a final independent 0/0/0 review now
  pass; TUI-033 and TUI-034 are `verified`.
- 2026-08-09: GitHub review and adjacent-scenario auditing found TUI-035..039.
  The corrections make `/tasks` commit-aware and rollback-exact, reload config
  on every administration entry, keep the dirty-draft latch synchronized with
  visible feedback across async refresh and resize, align the palette with live
  commands, and refuse to arm destructive `Ctrl+C` confirmation when its full
  short warning cannot be rendered. Deterministic RED tests reproduced every
  path before the corrections. Exact-source Windows and WSL gates at `34da123`
  and a final independent Critical/Important/Minor 0/0/0 review passed; all five
  items are `verified` for source. PR merge and deployed-nightly qualification
  remain Task 10 step 5 and are not claimed here.
- 2026-08-09: The preceding source-only boundary was closed without relabeling
  its historical evidence. PR #26 merged as `ccedd462`, its exact nightly
  `0.1.1-nightly.20260809.ccedd46` passed release publication, isolated WSL
  install, package/signature checks, fake-provider state and concurrency checks,
  and all six installed TUI PTY scenarios. One bounded manual canary per actual
  provider then confirmed successful Codex and Agy paths while preserving Claude
  quota/billing and Gemini authentication as external account readiness. Task 10
  step 5 and Task 11 step 5 are complete for that exact deployed nightly.
- 2026-08-10: TUI-014 moved from deferred to source-qualified (`fixed`) through a persistent
  capacity-one workspace transport actor and seven exact-source scenarios on both
  Windows ConPTY and WSL PTY. The campaign also found and fixed TUI-040..043:
  terminal restoration ordering, sticky mutation/read warning starvation, and
  cross-version output cleanup interleaving. A minimal child proved that Windows
  ConPTY canonicalizes even one exact cleanup write, so the final oracle combines
  an exact source batch with terminal state at LeaveAlternateScreen. Windows and
  WSL each passed 7 of 7 with zero owned residue; formatting, warning-denied
  workspace Clippy, and the 904.8-second all-feature workspace test suite passed.
  Local CI-path qualification also passes an actual fixture-product smoke on
  Windows ConPTY and Linux PTY, in addition to both harnesses' self-tests. The
  workflow builds and injects that fixture on those two runners; hosted outcomes
  and follow-up defects are recorded below. A default-feature production release
  smoke also passed without creating state. PR CI, merge, nightly, and
  installed-package qualification remain separate subsequent evidence; only after
  all of them pass can TUI-014 move to `verified`.
- 2026-08-10: PR #28's initial push and pull-request CI runs `31384328149`
  and `31384386309` both passed Ubuntu, including the actual-product PTY smoke,
  and macOS, but failed the Windows ConPTY step before its product smoke. The
  harness's .NET Framework self-test child exited before its first token. The
  first portability boundary was a .NET Framework child launched without
  `SystemRoot`. A four-arm local bootstrap matrix produced nonzero loader exits
  with neither variable and with `WINDIR` alone, while `SystemRoot` alone and
  both variables exited 0. The candidate correction therefore allowlists only
  validated `SystemRoot` in addition to the scenario variables, verifies the
  exact evidence names, and records the observed child exit code on this failure
  class. Both zero and intentional nonzero child exits have regression coverage.
  Replacement push and pull-request runs `31386201302` and `31386205040` then
  advanced through bootstrap but failed with child exit `66`, the exact Unicode
  input mismatch branch. The harness writes UTF-8 Korean input while the managed
  child had inherited the runner's input code page. The candidate now selects the
  .NET Framework Unicode console-input path before the first read and requires the
  exact expected input SHA-256 token, avoiding host-default code pages while
  retaining the UTF-8 ConPTY wire contract.
- 2026-08-10: The local post-correction soak exposed another independent harness
  defect instead of treating an intermittent pass as acceptance. The child exited
  `70` because `CREATE_RELEASE_FILE` moved `release.signal` while its writable
  handle was still open, so an ordinary reader could lose a Windows share-access
  race. The candidate now flushes and closes the writer, anchors identity with an
  attribute-only handle, then holds a read-only handle that denies write sharing
  across the atomic move, validates the exact length and bytes, and synchronously
  proves an ordinary read-only opener sees the same file identity. Child
  exception diagnostics are emitted without masking the original failure. The
  protected-publication C# candidate passed 8/8 sequential standalone runs with
  zero new process or temporary-directory residue. After diagnostic finalization,
  the current PowerShell path passed another full self-test. The same C# candidate
  actual-product run exited 0, restored terminal state as `1/1/1/1`, and left zero
  home/workspace residue. A replacement hosted Windows run remains the acceptance
  boundary; none of the four failed hosted runs is relabeled as green.
