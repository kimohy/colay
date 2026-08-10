# TUI Windows and WSL Verification - 2026-08-08

## 2026-08-10 nonblocking transport source qualification

Status: source-qualified (`fixed`, not yet `verified`) for executable source commit
`02b740e1a12d58967d235b51be1097a14a16483f` and tree
`6100cec72548bff05a61b893aa41bfd1c6118ab8`. The final descendant changes only
the terminal-contract comment, documentation, and CI QA harnesses; it does not
change executable behavior. PR CI, merge, nightly publication, and
installed-package qualification are later boundaries and are not claimed by
this source record.

The exact 8,898,560-byte source archive SHA-256 is
`3fe5e61da404a54baac3ca7e19007f47c1243288ee690f0cd9a986680d604f95`.
Automated tests and both PTY campaigns used only deterministic fake transports;
no real Codex, Claude, Gemini, or Agy inference was invoked.

Retained evidence roots are
`D:\colay-qa\tui-02b740e\windows-qa` on Windows,
`/home/kimohy/colay-qa/tui-02b740e/wsl-qa/evidence` for the WSL product
scenarios, and `/home/kimohy/colay-qa/tui-02b740e/ci-equivalent` for the Linux
CI-equivalent harness run. TDD and final Linux CI product-smoke logs are under
`/home/kimohy/colay-qa/tui-product-smoke-02b740e-tdd/logs`.

### Exact platform results

| Platform | Binary SHA-256 | Result | Durable evidence SHA-256 |
| --- | --- | --- | --- |
| Windows ConPTY | `51719edac8d7d29e9c16e7d8e063c36d9e1eb24dc2b1257ee0a6273297b1e35f` | 7/7 functional, VT-screen, semantic cleanup, marker/audit/release, at-most-once, and dual-`Ctrl+C`; owned residue 0 | summary `778e91778fee186345ac60323707bc32c098f39c594843cdb1abc6352b052751`; deep audit `558c238cc31079792ee437ef539534a1c09b198effb14b3c276971319720e8d2` |
| Ubuntu 24.04 WSL PTY | `2085203776e7113763a641e41940e08960bd72671a9577f21dc08c305b494e71` | 7/7 strict raw-stream and functional scenarios; termios restored; process/socket/database/session residue 0 | summary `64101e4d2e3274c44d761932b99eceacd67420076b577756b5a75415cc1f1777`; deep audit `0f376ae039cdf50654c0987264a500cf2e8e39cdcf898240953ae95103ded4dd`; terminal-state audit `0e590e30ee856bbb8e25e0532731cd5adbef73bebb78bf81796a807bd16130dc` |

Linux emitted the exact contiguous
Hide+DisablePaste+LeaveAlternateScreen batch in all seven captures. Windows
ConPTY emitted a canonicalized order in six captures and another state-equivalent
variant in one, but every Leave observed cursor hidden and paste disabled, no
Show occurred between cleanup Hide and Leave, and the final cursor event was
Show.

That Windows difference was calibrated independently with a 347-byte child
source that performs one `write_all` of the exact 22-byte
Hide+DisablePaste+LeaveAlternateScreen batch followed by one flush. ConPTY
serialized the batch as DisablePaste+Hide+LeaveAlternateScreen. Source,
executable, capture, and calibration-evidence SHA-256 values are respectively
`08ae0b486b3caa38fc9e22377472b78c97f2f88586d4d6d2e837c08b90954650`,
`6c008a2bede809be67e880a2543baa0ad62972b9ef492d8eb6ae18deda8b16a8`,
`d0e6c6e34746a99c1c64b2c150e46c5e210a40823248cbb00314114ee6266fdb`,
and `5abb44bdbe74ad40483e6443d8bf03cb624c319fbd58060390bb7a7a9abee22f`.
The acceptance contract therefore requires source-level atomicity plus semantic
terminal state instead of assuming that ConPTY is a byte-transparent pipe.

### Repository gates

| Command/check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | exit 0 in 60.2 seconds |
| `cargo test --workspace --all-features` | exit 0 in 904.8 seconds; TUI 313 passed, 1 intentional manual benchmark ignored, and 5 doctests passed |
| `python scripts/generate_codex_matrix.py --check` | exit 0 |
| `python -m unittest discover -s scripts -p "test_*.py" -v` | 11 passed |
| Linux `python scripts/qa/test_tui_pty_scenario_runner.py -v` | With `COLAY_TUI_PRODUCT_BINARY` bound to fixture SHA-256 `2085203776e7113763a641e41940e08960bd72671a9577f21dc08c305b494e71`, 34 passed and 0 skipped; the independent rerun took 55.253 seconds. The no-variable developer path passed 33 with the product test explicitly skipped. Final env-backed log SHA-256 `a8bf0714aa286b1fd8224a4bf6e2b0ab61c021bd232bde208c61d226ea5aa308` |
| `scripts/qa/test-windows-conpty-scenario-harness.ps1` | Both no-argument self-test and `-ProductBinary` smoke exited 0. The product run used fixture SHA-256 `33e5cd7b2dbb283935e5c624ca362fbd48b23a4f7f8812a3c1b66489690a1a64`, observed five ordered harness events, restored enter/disable/leave/final-show state as `1/1/1/1`, and left zero process, home, or workspace residue |
| `.github/workflows/ci.yml` product-smoke wiring | Linux and Windows jobs build `colay` with `test-fixtures` and pass its absolute path to their PTY/ConPTY harness. Local exact-path runs pass; GitHub PR CI execution is intentionally not claimed yet |
| Default-feature production release smoke | `colay 0.1.0-source.02b740e-production`; version/root help/TUI help passed, did not create the isolated `COLAY_HOME`, and contained no TUI fixture markers; 18,419,712-byte binary SHA-256 `0edcf75b9283b77a05816a87578fc60e9630011cebb58773cf5803838d1f2365` |

Independent review found that the first Windows product-smoke oracle returned a
constant final-Show count and could accept duplicate Show sequences after
LeaveAlternateScreen. A negative self-test reproduced the false positive before
the correction. The final oracle counts Shows after Leave, requires exactly one,
and returns the observed value; both product and no-argument harness runs pass.

PR #28's first push and pull-request runs, `31384328149` and `31384386309`,
retained the successful Ubuntu product PTY and macOS gates but failed Windows
before the product subrun. The .NET Framework self-test child was launched with
a deliberately cleared environment and exited before its first output token on
the hosted runner. A local four-arm bootstrap matrix against the managed child
exited nonzero with neither variable and with `WINDIR` alone, while
`SystemRoot` alone and both variables exited 0. The correction therefore passes
only validated `SystemRoot` through the same explicit allowlist used by the
scenario variables. Evidence proves the exact two self-test environment names
and records both zero and intentional nonzero child exit codes for future
early-exit diagnostics. The first local standalone and actual-product ConPTY
reruns passed after that correction. Replacement push and pull-request runs
`31386201302` and `31386205040` then reached the input phase but failed with
observed child exit `66`, the exact `Console.ReadLine` Unicode mismatch branch.
The harness writes UTF-8 Korean input while the managed child had inherited the
hosted runner's input code page. The candidate now selects the .NET Framework
Unicode console-input path before its first read and validates the complete
expected `INPUT_OK=<sha256>` token, so the client no longer depends on a
host-default code page while the ConPTY wire remains UTF-8.

The subsequent local soak exposed a separate `CREATE_RELEASE_FILE` race through
child exit `70` and an exact sharing-violation diagnostic for `release.signal`.
The producer had atomically moved the file while retaining a writable handle,
allowing a normal reader to lose the Windows share-access race. The candidate now
flushes and closes that writer, anchors identity with an attribute-only handle,
then holds a read-only handle that denies write sharing across the move, validates
the exact length and bytes, and synchronously proves an ordinary read-only opener
sees the same identity. Child diagnostics are reported without replacing the
original harness exception. The protected-publication C# candidate passed 8/8
sequential standalone runs in 148.595 seconds with zero new process or
temporary-directory residue. After diagnostic finalization, the current
PowerShell path passed another full self-test. The same C# candidate
actual-product run exited 0, used product SHA-256
`33e5cd7b2dbb283935e5c624ca362fbd48b23a4f7f8812a3c1b66489690a1a64`,
restored terminal state as `1/1/1/1`, and left zero home/workspace residue.
Neither the four failed hosted runs nor these local passes are relabeled as green
PR CI; a replacement hosted Windows run remains required.

An independent source review reported no blocker or high finding. TUI-014 is
source-qualified and remains `fixed` until PR CI, merge, nightly publication,
and installed-package qualification pass. The campaign-discovered TUI-040..043
are source-verified. TUI-017, TUI-019, TUI-020, and TUI-025 remain deferred to
their named follow-ups.

## Historical 2026-08-08 interaction-safety qualification

Status: `verified` for TUI code tree
`b44280ac299849ee898eab0793e4f64f3e1446a1` and its fully qualified
code-bearing nightly. Exact 34da Windows and WSL review-follow-up qualification
is complete; TUI-035..039 are `verified`. PR #26 merged as
`ccedd4629b0b2b9f3087d16f86afe926a3e9e9f8`, and its exact package
`0.1.1-nightly.20260809.ccedd46` passed the isolated WSL qualification below.
An evidence-only follow-up merge can move the npm `nightly` tag without changing
that TUI code tree; its release delta must be smoke-tested in the PR hand-off
rather than recursively editing this historical record and generating another
nightly.

Qualified TUI code HEAD:
`34da123d56488bffa4b9872a2b014f49a27e1368` with tree
`b44280ac299849ee898eab0793e4f64f3e1446a1`; parent
`649ac36334d45d4269d43b1bbc71839550edfeb5`
(`codex/tui-interaction-safety`). Commit `797a60b` remains the source correction
for TUI-033/TUI-034; `34da123` adds the review and adjacent-scenario corrections
for TUI-035..039. Documentation is intentionally recorded in a separate evidence
commit so every platform result remains bound to the exact code tree above.
The campaign date is 2026-08-08 UTC; the Windows host recorded the runs on
2026-08-09 in Korea Standard Time.

## Safety and evidence boundary

- Every authoritative current/final test process must set
  `COLAY_TEST_FAKE_PROVIDERS_ONLY=1`. The historical 8a Windows credential check found
  `CODEX_API_KEY`, `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `CLAUDE_API_KEY`,
  `GEMINI_API_KEY`, `GOOGLE_API_KEY`, `AGY_API_KEY`, and
  `ANTIGRAVITY_API_KEY` absent.
- This is an all-provider fake-only boundary: tests use repository fakes and
  `orchestrator-test-support`, and no configured Codex, Claude, Gemini, or Agy
  path may fall through to real inference.
- The historical 8a Windows gates reused the shared Cargo target at
  `D:\colay-qa\tui-task9-fb4a50cca9b53e98336257596f7e3ef604d2948e\target`.
  Their retained raw-log root is
  `C:\Users\kimoh\AppData\Local\Temp\colay-final-8a146ab-1786241059594`.
  Historical focused evidence remains under the D: campaign root's `evidence`
  child; its `fb4a50c`-derived parent name identifies historical provenance and
  must not be read as the current candidate SHA.
- In the historical bb75 campaign, the pre-existing global binary at
  `C:\Users\kimoh\.cargo\bin\colay.exe` was not
  invoked or modified. Its SHA-256 before and after the focused Windows runs was
  `0CC7C1AF2646E82EABB4A32DC2C3A214DF095725074A9320B867046DBF3775DD`.
  The final-candidate post-run record is
  `evidence/windows/global-colay-after-final-bb75ee1.json`, SHA-256
  `1DED5AC272191B7B926BDE43AB49123CE3939D05B3F8151F05C7F9692A24A860`.
- Historical `fb4a50c`, `bb75ee1`, and `5498754` artifacts are retained for
  provenance but are not current acceptance evidence and are not counted twice.
- The historical 8a Windows run left no QA/provider process or temporary-fixture residue.
  The fake-only guard was active and provider credential variables were absent.

## Deployed nightly qualification at ccedd46

[PR #26](https://github.com/kimohy/colay/pull/26) merged reviewed head
`de238d225b0c0b68be05ba5eb0cfc3d6b0c056df` as exact commit
`ccedd4629b0b2b9f3087d16f86afe926a3e9e9f8` on 2026-08-09. Its duplicate push
and pull-request CI runs `31307259862` and `31307262791` passed all six Ubuntu,
macOS, and Windows jobs; both Windows jobs completed in under 14 minutes. The two
review threads were resolved before merge.

[Release run 31307865301](https://github.com/kimohy/colay/actions/runs/31307865301)
then passed classification, all three native builds, immutable validation, the
Linux/macOS/Windows smoke matrix, provenance attestation, and npm publication.
The normal nightly policy skipped `publish-github`. Retained artifact
`9036626512` is `release-0.1.1-nightly.20260809.ccedd46`, 42,175,296 bytes, with
Actions artifact digest
`sha256:f6ab4016038845d8fe01565f7bb1f48f5b0155e161a4dd0de30cff56395580be`.
At release-run completion, the npm `nightly` tag and the root, Linux, Windows,
and Darwin packages all resolved to that exact version.

### Isolated WSL package and fake-provider baseline

Ubuntu 24.04 under WSL clean-installed the exact npm package with Node 22.23.1
and npm 10.9.8 into the retained root
`/home/kimohy/.cache/colay-tui-nightly-31307865301`. The user's NVM-global Colay
and `$HOME/.colay` were not modified. Both the wrapper and selected Linux native
binary reported the exact nightly. Their SHA-256 values were respectively
`c9d7731a1decfb4661a40a54b5ae4c4d2d32ee61a6f39f90c3c29c93f52cfed2`
and `6e37793421708726778a7cc8398da0a15d97b926e728bfea64b6594e4d0a944f`.
`npm audit signatures --include-attestations` reported no invalid or missing
signatures.

The exact merge source archive SHA-256 was
`9a2d0a5f3ba9daa3c0d49a17a5bc1ab7bba6f43a2205d1151b31172cb72da8fa`.
From that source, only `orchestrator-test-support`'s fake provider was built and
used for the automated baseline. Migration, compatibility, doctor, daemon
start/status/restart, and 32 concurrent daemon-status calls all succeeded with
zero SQLite lock failures. Codex, Claude, Gemini, and Agy each completed one
plan-only fake turn in a distinct empty non-Git workspace with exactly one fake
invocation. The final database had schema 17, migrations 1 through 17,
`integrity_check=ok`, zero foreign-key violations, and zero task, worktree,
lease, or claim rows. All four workspace directories remained empty, and no
live daemon, socket, or QA process remained.

### Deployed TUI PTY scenarios

Six real PTY sessions exercised the installed wrapper with provider executables
hidden from `PATH` and the fake-only boundary active. All sessions entered raw
mode, alternate screen, and bracketed paste, then restored terminal flags and
cursor state on exit.

- `110x30 -> 80x7 -> 59x30 -> 110x30` preserved the exact Unicode draft. The
  first dirty-draft `Ctrl+C` rendered `[WARN] Ctrl+C again: discard draft`.
  Ignored paste in Tasks cleared both the warning and quit latch without
  inserting the sentinel; the next `Ctrl+C` re-armed instead of exiting.
- At `37x3`, three `Ctrl+C` presses kept the process alive and never created an
  unrenderable destructive warning; `q` remained the explicit exit. At `38x3`,
  the complete warning was visible and the second press exited.
- The command palette exposed `/admin` and omitted unavailable `/retry` and
  `/checkpoint`. Empty `/tasks` Enter and Esc preserved the exact command draft.
  A clean re-entry exited on the first `Ctrl+C`.

The authoritative metadata is retained at
`pty-run3/evidence/pty-meta.json` under the isolated QA root. Combined captures
were 33,130 bytes and the six sessions completed in 15,027 ms. Post-PTY database,
daemon, socket, process, and workspace audits were clean.

### Bounded actual-provider canaries

Actual-provider calls were manual deployed-nightly canaries only; no test or CI
invoked a real provider. Each provider received a fresh `COLAY_HOME`, one enabled
provider, an empty non-Git workspace, no inherited API-key variables, no
fallback, one attempt, a 180-second bound, and no retry or writable operation.
Compatibility and doctor ran first and made zero inference requests.

| Provider | Native version | One-attempt result | Classification |
| --- | --- | --- | --- |
| Codex | 0.146.0 | exit 0; exact canonical token in 22,718 ms | product path passed |
| Claude | 2.1.220 | exit 1; one durable terminal attempt in 5,588 ms | external quota/billing constraint |
| Gemini | 0.53.1 | exit 1; one durable terminal attempt in 13,457 ms | external non-interactive authentication constraint |
| Agy/Antigravity | 1.1.11 | exit 0; exact canonical token in 20,646 ms | product path passed |

Every canary preserved the same schema, migration, integrity, foreign-key,
workspace, writable-table, lease, daemon, socket, and process invariants. Claude
and Gemini account readiness is not classified as a Colay defect. The recurring
19-to-32-second WSL cold-start delay and `Failed to start the systemd user
session` warning reproduced before trivial host commands and remains external
`WSL-040`, not product latency.

Earlier fake and PTY runner iterations are retained because fail-closed harness
assertions rejected incomplete marker metadata and an incorrect 3-row rendering
expectation. Final corrected runner scopes were fresh; no failed scope was
reused, no real-provider request occurred before the fake baseline passed, and
the runner defects are not reported as product passes or failures.

## Review follow-up at 34da123

GitHub review identified two state-lifecycle defects: `/tasks` did not clear its
command after a committed selection, and administration reused a startup
`ConfigRuntime`. Adjacent scenario review then found three related presentation
contracts: async feedback or resize could hide an armed dirty-draft quit latch;
the palette advertised unavailable controls while omitting `/admin`; and
read-only/compact/Cancel rendering could truncate or overwrite the destructive
meaning of the next `Ctrl+C`.

The correction preserves the exact Composer buffer and cursor across failed
selection persistence, clears `/tasks` only after a resolvable local commit,
reloads layered config inside every legacy administration entry, and keeps the
quit latch coupled to a visible 34-column warning:
`[WARN] Ctrl+C again: discard draft`. Compact mode arms that latch only at 38x3
or larger so the complete warning also fits through the Cancel overlay's
horizontal inset. Smaller geometry never dispatches Quit from repeated
`Ctrl+C`; `q` exits directly, while `Esc` closes an active Cancel confirmation
before a following `Esc` exits. The TUI palette now renders and parses its 11
live commands, including `/admin`, while the public typed Retry/Checkpoint
intents and defensive driver rejection remain unchanged.

### Named correction evidence

| Tracker ID | Corrected scenario | Deterministic evidence |
| --- | --- | --- |
| TUI-035 | `/tasks` clears only after a valid commit and restores exact draft/cursor on persistence failure | `tasks_command_clears_only_after_switcher_commit`; `tasks_command_clears_after_selection_persistence_succeeds`; `tasks_command_clears_when_committing_the_already_selected_task`; `read_only_tasks_command_commits_local_navigation_without_persistence`; `tasks_command_restores_exact_draft_when_selection_persistence_fails`; empty/disappeared-preview and `Ctrl+P` draft tests |
| TUI-036 | Every administration entry observes current layered provider/profile configuration | `tui_administration_runtime_reloads_config_before_each_entry`; `legacy_tui_entry_cannot_accept_a_startup_config_snapshot` |
| TUI-037 | Feedback replacement, reconciliation, and resize cannot retain hidden quit authority | `refresh_feedback_replacement_requires_a_new_two_press_quit_sequence`; `reconciliation_feedback_disarms_a_hidden_dirty_draft_quit_latch`; `resize_requires_a_fresh_visible_dirty_draft_quit_confirmation` |
| TUI-038 | Parser, state, and palette expose the same live commands | `command_palette_parses_every_approved_command`; `command_palette_shows_every_live_command_and_no_unavailable_control` |
| TUI-039 | The full destructive warning is visible in read-only, compact, and compact-Cancel modes; unrenderable geometry never arms | `read_only_footer_keeps_the_dirty_draft_quit_instruction_visible`; `compact_cancel_keeps_dirty_draft_quit_warning_visible`; `ctrl_c_never_arms_when_the_confirmation_cannot_be_rendered` |

All new behavior was first reproduced by a failing regression. A final
independent review of the complete diff reported Critical 0, Important 0, and
Minor 0 after the 38x3 exact-copy assertion was added.

### Windows exact-source gates

Every command used `COLAY_TEST_FAKE_PROVIDERS_ONLY=1` after removing Codex,
Claude, Gemini, Agy, and generic provider credential variables plus
`COLAY_CONFIG`.

| Command/check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | exit 0 |
| `cargo test --workspace --all-features --quiet` | exit 0; no failed harness; TUI 252 passed, 1 intentional benchmark ignored, 2 doctests passed; CLI 109, `global_doctor` 36, and `global_plan_first` 10 passed |
| Combined required Cargo gate command | exit 0 in 773.6 seconds |
| Focused TUI/CLI and Clippy rechecks | TUI 252+2 and CLI 109 passed; warning-denied focused Clippy passed |
| `npm test` | 67 passed, 0 failed in 25.31 seconds |
| `git diff --check` and post-test `git status --short` | clean |

### WSL exact-source gates

`git archive` of `34da123` produced an 8,202,240-byte tar with SHA-256
`908ca4f0afb8e44b86b92bc0a02eb2ac2779c90c647bfc44411c15945549c137`.
Windows and WSL agreed on that digest. It extracted as 386 files to the
WSL-native path `/home/kimohy/.cache/colay-tui-34da123.Qc8SuolT`.

The environment was Ubuntu 24.04.3 LTS on kernel
`6.18.33.2-microsoft-standard-WSL2`, Rust/Cargo 1.95.0, and Git 2.43.0. PATH was
restricted to the installed Rust 1.95 toolchain plus `/usr/bin:/bin`; Codex,
Claude, Gemini, and Agy were absent. The fake-only guard was set and all provider
credential variables plus `COLAY_CONFIG` were removed.

| Command/check | Result | Labeled recheck duration |
| --- | --- | ---: |
| `cargo fmt --all -- --check` | exit 0 | 20.03 s |
| `cargo test --locked -p orchestrator-tui --all-features` | 252 passed, 0 failed, 1 intentional benchmark ignored; 2 doctests passed | 17.02 s |
| `cargo test --locked -p colay --bin colay --all-features` | 102 passed, 0 failed | 25.41 s |
| `chat_tui_reconnect`, one test thread | 3 passed, 0 failed | 9.01 s |
| `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | exit 0 | 1.82 s |

The initial uncached sequential campaign also exited 0 in 216.1 seconds. WSL
again emitted its pre-existing systemd user-session warning; each command itself
started and returned the recorded code. Final inspection found zero sockets and
no residual Colay/provider process (the only path match was the inspection shell
itself, followed by an exact process-name count of zero). The source directory
contained 386 source files after the campaign. No real
provider was invoked, and the user's global nightly installation was untouched.

## Cross-platform CI follow-up at 797a60b

PR #26 first ran the same `89ed2eb` source through both push run `31300614532`
and pull-request run `31300636402`. Both Windows jobs passed. Both Ubuntu jobs
failed `raw_accepted_and_rejected_feedback_never_reaches_test_or_crossterm_backends`
with OS error 11 `WouldBlock`; both macOS jobs failed the same test with OS error
35 plus five scheduler-sensitive refresh scenarios. All failures were in the
fake-only `Test without provider credentials` step after formatting and Clippy
had passed. No provider credential or provider process was involved.

Root-cause analysis separated two defects:

- `run_loop_with_state` called `Backend::size()` after Ratatui had already
  established a fixed viewport. `CrosstermBackend<Vec<u8>>` therefore queried a
  non-TTY host terminal and returned `WouldBlock`.
- `ScheduledEvents` used real sleeps. Under macOS runner load, an intended 50 ms
  poll could overshoot 200 ms and consume queued refresh results before the
  declared event boundary.

Commit `797a60b` uses Ratatui's current frame area at startup and after resize,
including Fullscreen, Fixed, and Inline viewports. Production events still use
monotonic `Instant` at poll and refresh-completion boundaries. Scheduled tests
advance an exact virtual clock. Portable regressions force `Backend::size()` to
return `WouldBlock`, retain the real Crossterm byte path, and verify that an
Inline height-5 resize cannot make hidden paste writable.

### Windows exact-source gates

All commands used `COLAY_TEST_FAKE_PROVIDERS_ONLY=1` with provider credential
variables and `COLAY_CONFIG` removed.

| Command/check | Result | Duration |
| --- | --- | ---: |
| `cargo fmt --all -- --check` | exit 0 | 2,606 ms |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | exit 0 | 13,609 ms |
| `npm test` | 67 passed, 0 failed | 27,936 ms |
| `cargo test --workspace --all-features --quiet` | exit 0; no failed harness; TUI 237 passed, 1 intentional ignore, 2 doctests | 830,746 ms |
| 20 repeated `chat::runtime::tests` suites | 20/20; each suite 45 passed, 0 failed | 22,642 ms |

Named full-workspace results include `global_doctor` 36/36 in 109.45 seconds
and `global_plan_first` 10/10 in 70.96 seconds. Unlike the historical 141a
attempt, this exact-source full run required no retry.

### WSL exact-source gates

`git archive` of `797a60b` was extracted to
`/home/kimohy/.cache/colay-tui-ci-797a60bc9de4.wDpxqKci`. Windows and WSL agreed
on archive SHA-256
`55bb42ae147f2a6b241716814d23e0872c1ae5f19111c014a17eb146be4c006f`;
the extracted source contained 386 files. The environment was Ubuntu 24.04 on
kernel `6.18.33.2-microsoft-standard-WSL2`, Rust/Cargo 1.95.0, and Git 2.43.0.

The test PATH was restricted to the existing Rust 1.95 toolchain plus
`/usr/bin:/bin`; Codex, Claude, Gemini, and Agy were absent from that PATH.
`COLAY_TEST_FAKE_PROVIDERS_ONLY=1` was set and all provider credential variables
plus `COLAY_CONFIG` were removed.

| Command/check | Result | Duration |
| --- | --- | ---: |
| `cargo fmt --all -- --check` | exit 0 | 3.08 s |
| `cargo test --locked -p orchestrator-tui --all-features` | 237 passed, 0 failed, 1 intentional ignore; 2 doctests passed | 29.00 s |
| `cargo test --locked -p colay --bin colay --all-features` | 100 passed, 0 failed | 133.27 s |
| `chat_tui_reconnect`, one test thread | 3 passed, 0 failed | 16.93 s |
| `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | exit 0 | 36.01 s |

The WSL launcher emitted its pre-existing systemd user-session warning when
starting some root-owned relay processes, but every command process started,
completed, and returned the recorded exit code. No result invokes or qualifies
a real provider; deployed-nightly provider canaries remain a post-merge step.

## Historical final Windows evidence at 141a68b

The authoritative log root is
`C:\Users\kimoh\AppData\Local\Temp\colay-final-141a68b4-1786257056370`.
Every current result below applies to exact HEAD
`141a68b4a891370b0ad879bd26b6b781e8af0ec1`.

The fake-only boundary was active, and `CODEX_API_KEY`, `OPENAI_API_KEY`,
`ANTHROPIC_API_KEY`, `CLAUDE_API_KEY`, `GEMINI_API_KEY`, `GOOGLE_API_KEY`,
`AGY_API_KEY`, and `ANTIGRAVITY_API_KEY` were clear. Final process counts were 0.
The campaign retained 148 `.tmp*` directories without deleting them; no owning
workers remained.

### Authoritative Windows gates

| Command | Result | Duration | Raw evidence |
| --- | --- | ---: | --- |
| `cargo fmt --all -- --check` | exit 0; 0 bytes, 0 lines | 2,751 ms | `01-cargo-fmt.raw.log`; SHA-256 `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | exit 0; 433 bytes, 3 lines | 7,983 ms | `02-cargo-clippy.raw.log`; SHA-256 `a72f1f5c0c208172ede77a613d2a537002a92911a44250ce8faae706a7016f26` |
| `npm test` | 67 passed, 0 failed, 0 ignored; 5,029 bytes, 81 lines | 24,581 ms | `03-npm-test.raw.log`; SHA-256 `58bd8670fa7c2c87b36c2951f20146435b037145747ed79555e27111f8271667` |
| `cargo test --workspace --all-features` authoritative retry | exit 0; 110,310 bytes, 1,551 physical lines | 711,330 ms | `04c-cargo-test-workspace-retry.raw.log`; SHA-256 `8d50f304a4daafda506d96389c5094bd07a2c7e2de3c285e21a1677a87b5aa93` |

The authoritative Cargo retry contains 60 top-level summaries totaling 1,160
passed, 0 failed, and 1 intentional ignored test. Parsing all 63 summaries yields
1,163 passed because exactly 3 nested child-harness summaries are also present;
they are not counted again in the top-level acceptance total. Named current
results include TUI 234 passed, 0 failed, 1 ignored plus 2 doctests;
`global_doctor` 36 passed, 0 failed in 91.29 seconds; and
`global_plan_first` 10 passed, 0 failed in 76.89 seconds. Unlike the composed WSL
delta record, this Windows full retry executed and passed `global_doctor` at 141a.

### Non-authoritative first Cargo attempt

The first `cargo test --workspace --all-features` attempt is retained as
diagnostic evidence. It exited 101 after 443,047 ms; the 26,677-byte, 392-line
`04-cargo-test-workspace.raw.log` SHA-256 is
`4f65eed60e030b8c40ed0b87df61eea3fb004ae10026f54bdc1fb1cdfadad9ca`.
`global_plan_first` reported 9 passed and 1 failed because `Command::new` could
not start Git: Windows returned OS error 5 before the process started.

The resolved executable was `C:\Program Files\Git\cmd\git.exe`, 46,480 bytes,
SHA-256 `81ef35ae005ca9318018d18e3327578ce939fb99feaad6b2d7c8ab15f3de8db5`.
ACL and alternate-data-stream checks were normal, direct `git version` exited 0
in 52 ms, and matching Windows event count was 0. The exact test binary's list
diagnostic exited 0 in 50 ms and listed 10 tests; its log SHA-256 is
`f2ab66d7519e053458fb6b076a77ef08c0e9d45cd59576cd6aab5726962c909d`.
The focused formerly failed test exited 0 in 5,486 ms with 1 passed and 9
filtered; its log SHA-256 is
`a41d018cf06879ed42d898e8e4b26c5342af9cc7c42fe6dc44b023464449ce77`.

The evidence classifies the first attempt as a transient, one-off Git
`CreateProcess` denial rather than a code assertion failure. Exactly one full
retry was run, and that retry is the authoritative result above.

## Historical Windows evidence at 8a146ab - superseded

The focused checks and required retry below are the authoritative Windows
evidence for exact HEAD
`8a146ab9f7d345339063e9d324f405e05c07f934`:

| Check | Final result |
| --- | --- |
| `cargo test --locked -p orchestrator-tui --all-features` | 228 unit tests and 2 doctests passed |
| CLI bridge, all features | 107 tests passed |
| `global_doctor`, all features | 36 tests passed in 96.75 seconds |
| focused doctor fixture gate | 2 of 2 fairness/capacity tests passed |
| focused `global_doctor` Clippy | passed with warnings denied |

The two focused harness tests are
`doctor_fixture_gate_admits_two_lifecycles_and_reuses_released_capacity` and
`doctor_fixture_gate_reserves_capacity_for_a_waiting_pair`. They verify bounded
fixture capacity, reuse after release, and that a registered atomic pair cannot
be starved by a later singleton. The harness remains fake-only and never invokes
a provider.

### Historical named correction evidence at 8a146ab

| Tracker ID | Current behavior | Passing named evidence |
| --- | --- | --- |
| TUI-026 | `TooSmall` paste preserves the hidden draft, reports dimensions, and dispatches nothing | `too_small_paste_preserves_the_hidden_draft_and_reports_missing_dimensions`; `too_small_runtime_paste_preserves_the_hidden_draft_without_dispatch` |
| TUI-027 | Plan and integration review readiness changes when raw inputs differ even if their sanitized display collides | `raw_plan_review_sanitizer_collision_resets_readiness`; `raw_integration_review_sanitizer_collision_resets_readiness` |
| TUI-028 | Wide/narrow Inspector rendering rejects stale details; writable recovery restores authoritative Inspector `Some(task)` or `None` and clears the local index without persistence | `wide_inline_inspector_never_renders_details_for_a_previous_selection`; `narrow_read_only_inline_inspector_never_renders_previous_selection_details`; `writable_recovery_restores_authoritative_inspector_selection_without_persisting`; `writable_recovery_without_an_inspector_restores_authoritative_no_selection` |
| TUI-029 | Modified Enter, digit, `o`, or `a` presses cannot commit picker preview/authority | `modified_picker_commits_leave_preview_and_authority_unchanged`; `modified_task_switcher_enter_keeps_preview_without_committing_selection` |
| TUI-030 | Doctor fixtures are capacity-bounded and give a waiting atomic pair priority over later singletons | `doctor_fixture_gate_admits_two_lifecycles_and_reuses_released_capacity`; `doctor_fixture_gate_reserves_capacity_for_a_waiting_pair` |

The review digest used for TUI-027 is private and computed from the raw authority
and raw document before terminal-text sanitation. Raw terminal controls are not
retained in the presentation snapshot. The digest is used only to invalidate a
review latch when raw content changes; approval remains bound to the displayed
authority and fails closed. TUI-028 recovery is also fail-closed: mutation stays
disabled until a valid writable refresh supplies the authoritative Inspector
selection or authoritative absence.

The 8a Windows evidence above and 8a WSL evidence later in this document are
retained as superseded history. They qualify neither the later 141a candidate
nor current commit `797a60b`, and make no deployed-nightly claim.

## Historical WSL delta qualification at 141a68b

This campaign composes the full 3b parent qualification with exact 141a delta
evidence. It does not relabel parent-only checks as executions against 141a.
The separate authoritative 141a Windows record above completed that historical
cross-platform qualification.

### Source identity and delta boundary

The qualifying root is
`/home/kimohy/.cache/colay-delta-wsl.141a68b4a891.yXQRQ0Kb`. The 7,905,280-byte
source archive SHA-256 is
`b101a4ea417787ffd7f46d749498a2c0308fa459cf47bf5959ed8c24ba7176da`;
listing validation accounted for 385 of 385 entries, tree comparison reported 0
differences, and the source contained 0 CRLF line endings.

The exact parent-to-current delta contains only:

- `crates/orchestrator-tui/src/chat/runtime.rs`
- `crates/orchestrator-tui/src/chat/state.rs`

The delta patch SHA-256 is
`24c02b447422b3fbbf5d79c26a8a3fa68b61ee8648e0f0383cd9211d5209dea8`.
The unchanged-subtree proof SHA-256 is
`289e5b8157686ed8012c9c726c529e29ea8fd2a3fcf84766aaa44efd1d3eaeb6`.
The `global_doctor` blob is unchanged between parent and current at Git blob
`34610908912065b689fe7ed37f53b96a8ee5b495`. The 3b result of 36 passed and 0
failed, SHA-256
`f6467cf9c0b15521c07a4b8799b53a540ac0f279be978f30478f528ff5c6af64`,
is inherited unchanged-scope evidence only: `global_doctor` was not executed or
relabeled as a 141a result.

### Environment and guard boundary

The environment matched the 3b parent campaign: Ubuntu 24.04.3, kernel
`Linux 6.18.33.2-microsoft-standard-WSL2 #1 SMP PREEMPT_DYNAMIC Thu Jun 18 21:54:43 UTC 2026 x86_64`,
Git 2.43.0, Rust/Cargo 1.95.0, and toolchain
`1.95.0-x86_64-unknown-linux-gnu`.

- `COLAY_TEST_FAKE_PROVIDERS_ONLY=1`; `COLAY_CONFIG` was unset.
- `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `CLAUDE_API_KEY`, `GEMINI_API_KEY`,
  `GOOGLE_API_KEY`, `AGY_API_KEY`, and `CODEX_API_KEY` were unset.
- The restricted path contained no `codex`, `claude`, `gemini`, or `agy`.

### Executed 141a gates

| Command/check | Result | Duration | SHA-256 |
| --- | --- | ---: | --- |
| `cargo fmt --all -- --check` | exit 0 | 21,313 ms | `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` |
| `cargo test --locked -p orchestrator-tui --all-features` | 234 passed, 0 failed, 1 ignored; 2 doctests passed | 57,419 ms | `68b9fc728c08c306aaed39348e2c024096217f44942eed8aebf38481f6605138` |
| `cargo test --locked -p colay --bin colay --all-features` | 100 passed, 0 failed | 96,078 ms | `e15d965701082b7415c36fff19fa53131735bfdf919f621c0b08d2a3724565bf` |
| `chat_tui_reconnect`, all features | 3 passed, 0 failed | 51,060 ms | `6ab308e007b060153f345b7ebe3e2a6adc6d7539cac266c93e40860c96e046b5` |
| `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | exit 0 | 73,300 ms | `e4a0bbe504e4458d2656095fe740a6015491b5fa83f669a4f6699dfb7b6462ef` |

Four owned unit-test temporary databases passed integrity, foreign-key, lease,
and usage checks and were moved, not deleted, into evidence quarantine. Their
audit SHA-256 is
`0ea5bb9a0e52da9a6b3f29f85ae673d4d34d93efdf0765d6e5797d43c41b316f`.

### Isolated install and TUI-032 PTY

The isolated install command was:

```text
cargo install --locked --path crates/orchestrator-cli --features test-fixtures --root /home/kimohy/.cache/colay-delta-wsl.141a68b4a891.yXQRQ0Kb/install --force
```

It exited 0 in 170,350 ms; install-log SHA-256 is
`8021173813405f7cf5e584d0d68bdeca51791c59044111c41be5ab26a0b73baf`.
The installed binary is 22,299,480 bytes with SHA-256
`46dc978563e32d6bdf8a83cbb0d34d3ae3475e315066532202ef0f5b38ef1b43`.

- The daemon was online as PID 551, then stopped.
- The interaction exited 0 in 4,076 ms; its 17,913-byte capture SHA-256 is
  `2200cb0da629396532a28967079e9dbcf0cf856920d8fa6ebfcb17ef1c5d1e65`.
  Clean re-entry exited 0 in 1,104 ms; its 2,427-byte capture SHA-256 is
  `0be88241a5b13330dc279c8f7fe5ab3d5ffdba4c0baa492b5badfd69a50f1f93`.
- The exact resize path remained
  `110x30 -> 80x7 -> 59x30 -> 110x30 -> 59x7 -> 110x30`; the captured canonical
  compact copy remained `terminal 59x7; required 60x8`.
- Starting with the exact Composer draft `/tmp/a?b q 한글🙂hello world`, exactly
  one `Tab` moved focus to Tasks. `Ctrl+C` displayed `WARN`. A real Tasks-pane
  paste of sentinel `HIDDEN_SHOULD_NOT_APPEAR` was ignored: the draft stayed
  exact, the sentinel was absent, the stale warning cleared, and the UI redrew.
  The next `Ctrl+C` kept the TUI alive with a new warning; the following
  `Ctrl+C` exited. The Enter count was 0.
- Clean re-entry exited on its first `Ctrl+C`; termios and terminal state were
  restored. PTY metadata SHA-256 is
  `21cc000b8e99809c636c98baea4fa78de991424eb80c9a261f47cd1591d9e45d`.

### Transparency, cleanup, and manifest

- A pre-run focus assumption was corrected before PTY execution. The correction
  record SHA-256 is
  `0a4bf655b7b52af44ed86a027de2fd4540f3e33c66c26f770abdea9f71989480`.
- The artifact verifier first expected a generic small-terminal phrase. Only its
  parser was corrected to the captured canonical text; product behavior was not
  rerun or changed.
- Database-audit SHA-256 is
  `3fd5f0006c9b45b568fff6c300a6dda019bec585da49742bc7643a3eead15823`.
  Cleanup-audit SHA-256 is
  `c1e4fb3774b316cf8b5331e775ebb113b4892c97de648f93319d421ddc540dab`.
  The global snapshot remained unchanged with SHA-256
  `d78caaca077ce76a0e4df1a4dc6f18659c71d5ac80837dda0721a4956f4ad7a1`.
  Final process, socket, active-temporary-database, and lease counts were 0; the
  daemon was stopped and four quarantined databases were retained.
- The final verifier passed 214 of 214 checks with SHA-256
  `afd8c5dfb263c212713ca4a414016ec145bc09e6b4c51a3e11751539c13bd64e`.
  `00-FINAL` is 1,621 bytes with SHA-256
  `ae34f6e654160eec26f747299b5b993cd2aea2e9f563e364bf96f77a54d68dcf`.
  The 112-entry, 10,874-byte manifest SHA-256 is
  `dd4ef4bd83ecc48a37bf4f71bd6c08462eabb73bfe33ef3cf298803d77b1e938`.

This completes WSL delta qualification for 141a. Together with the authoritative
current Windows gates above, it completes current-source cross-platform
qualification without making a deployed-nightly claim.

## Historical full WSL parent qualification at 3b03067 - superseded as current

The qualifying root is
`/home/kimohy/.cache/colay-final-wsl.3b0306750443.0Ecs2elx`. The campaign
verified exact commit `3b030675044331bc62d8c34b8bd83cbfe3a43755` and tree
`2488c373707245f8129cfa6b3a248f1bda38b662`.

### Source identity and environment

- The source archive SHA-256 is
  `1ba7ceec93639f5d8af4930bc8a97ee415754dc7ed94bf6d8e8b61118eacf01f`.
  Archive listing validation accounted for 385 of 385 entries, extracted-tree
  comparison reported 0 differences, and the source contained 0 CRLF line
  endings.
- Filesystem probes reported ext4.

| Field | Value |
| --- | --- |
| Distribution | Ubuntu 24.04.3 |
| Kernel | `Linux 6.18.33.2-microsoft-standard-WSL2 #1 SMP PREEMPT_DYNAMIC Thu Jun 18 21:54:43 UTC 2026 x86_64` |
| Git | `git 2.43.0` |
| Rust | `rustc 1.95.0 (59807616e)` |
| Cargo | `cargo 1.95.0 (f2d3ce0bd)` |
| Toolchain | `1.95.0-x86_64-unknown-linux-gnu` |

### Fake-only and credential boundary

- `COLAY_TEST_FAKE_PROVIDERS_ONLY=1`; `COLAY_CONFIG` was unset.
- `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `CLAUDE_API_KEY`, `GEMINI_API_KEY`,
  `GOOGLE_API_KEY`, `AGY_API_KEY`, and `CODEX_API_KEY` were unset.
- The restricted executable path contained no `codex`, `claude`, `gemini`, or
  `agy`. Tests used fake fixtures only; cleanup found 0 provider processes.

### WSL gates

All commands below exited 0:

| Command/check | Result | Duration | SHA-256 |
| --- | --- | ---: | --- |
| `cargo fmt --all -- --check` | exit 0 | 21,929 ms | `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` |
| `cargo test --locked -p orchestrator-tui --all-features` | 229 passed, 0 failed, 1 ignored; 2 doctests passed | 34,818 ms | `574625507e4dd23df4a69216d3452f05860aa4c62971fc9fec7cec4eb918f06d` |
| `cargo test --locked -p colay --bin colay --all-features` | 100 passed, 0 failed | 94,211 ms | `18b0c4db66b83e495675a8de6bb4d9db43f386e986c47c121d0f428541a854fb` |
| `chat_tui_reconnect`, all features | 3 passed, 0 failed | 51,322 ms | `a021fabc22681f90e515cd9a80ba930f999e80f98f19f7dc9e972b72a5ec59f1` |
| `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | exit 0 | 40,513 ms | `9b7a763fca628b9b3c76412830f2b18c58ced655d4a287655e5c3a044a8b48b0` |
| uncontended `global_doctor` | 36 passed, 0 failed; harness 1,149.42 s | 1,188,665 ms | `f6467cf9c0b15521c07a4b8799b53a540ac0f279be978f30478f528ff5c6af64` |

The restricted fake-only boundary remained active, and no provider executable
was available on the restricted path.

### Isolated install and PTY

The isolated install command was:

```text
cargo install --locked --path crates/orchestrator-cli --features test-fixtures --root /home/kimohy/.cache/colay-final-wsl.3b0306750443.0Ecs2elx/install --force
```

It exited 0 in 171,462 ms. The install log SHA-256 is
`915602535dc65a3b248d765c7de0b7279cd21d4858f1033302c3f8bf07b9db3a`.
The installed binary is 22,292,568 bytes with SHA-256
`2342509997ebe2171edbad6907236f77344ad92db93a87ed42cfd6ed2c4bb6c0`.

The installed `colay tui` ran in `pty-repo` with isolated `HOME`/`COLAY_HOME`
at `pty-home` and `TMPDIR` at `pty-tmp`. This is the final TUI-031 source-level
PTY evidence:

- The daemon was online as PID 547 for the PTY scenario, then stopped; daemon
  stderr was empty.
- The interaction exited 0 in 3,819 ms; its 13,964-byte capture SHA-256 is
  `a1d1cac7d8a1f97d0332af89893f06c4caa7a6c450862c8942dd99531d11afb4`.
  Clean re-entry exited 0 in 1,106 ms; its 2,427-byte capture SHA-256 is
  `0be88241a5b13330dc279c8f7fe5ab3d5ffdba4c0baa492b5badfd69a50f1f93`.
- The exact resize path was
  `110x30 -> 80x7 -> 59x30 -> 110x30 -> 59x7 -> 110x30`. The canonical compact
  copy was `terminal 59x7; required 60x8`.
- The exact draft was `/tmp/a?b q 한글🙂hello world`; the real bracketed-paste
  sentinel was `HIDDEN_SHOULD_NOT_APPEAR`, and the Enter count was 0.
- The initial dirty-draft `Ctrl+C` kept the TUI alive and warned. In `TooSmall`,
  the bracketed paste remained absent and the draft stayed exact. After restoring
  the terminal, the pre-`Ctrl+C` capture contained `INFO` and no `WARN`, proving
  the ignored paste disarmed the prior quit confirmation. The first post-paste
  `Ctrl+C` kept the TUI alive and showed `WARN`; the second exited. On clean
  re-entry, the first `Ctrl+C` exited.
- Raw mode and termios were restored, bracketed paste was disabled, the alternate
  screen was left, and the cursor was shown. PTY metadata SHA-256 is
  `7cf2acb1552ae9f19513822e9df6c469ab62cc46cc9703b0bc9e772b56937d3f`.

### Transparency and cleanup

- A rejected root ending in `gW3ZIKLm` used an archive directory-filter harness
  that stopped before extraction, Cargo, tests, install, daemon, provider, or PTY
  activity. That root was sealed and is not qualification evidence.
- In the qualifying root, the first database auditor skipped hidden temporary
  paths because of its glob. It stopped before moving any database and retained
  the failed JSON report with recorded SHA-256 prefix `b6ad4...`. The corrected
  `os.walk` audit passed.
- Four owned unit-test temporary databases passed integrity and foreign-key
  checks with no leases or usage. They were moved, not deleted, into evidence
  quarantine. The temporary-database audit SHA-256 is
  `b319c88022e7e6fa0b862f6b3bf24d9e871c72929013332eed63476f5e57c81f`.
- The final verifier passed 95 of 95 checks with SHA-256
  `e1c790845d03da8786d83cb4b95e80bd0105209f7b0b9cfc46ef4876d5871853`.
- The daemon was stopped. Database integrity passed; foreign-key, writable,
  provider, and lease counts were 0. The draft and sentinel were absent, and only
  the expected shell rows remained. Database-audit SHA-256 is
  `b67a25e692663f3330ba73c7dfc4110e5bd4bf794e731197b1d737d0bea5743f`.
- The global snapshot remained unchanged with SHA-256
  `d78caaca077ce76a0e4df1a4dc6f18659c71d5ac80837dda0721a4956f4ad7a1`.
  Cleanup-audit SHA-256 is
  `2e421ca2e1f983e20977a69e27a3476b8138b9d530c1c93f1e7761ea857dc6fa`.
  Final process, socket, active-temporary-database, and lease counts were 0; four
  quarantined databases were retained.
- `evidence-manifest.sha256` contains 124 entries and is 12,048 bytes with
  SHA-256 `03d6f0ede67ae792304f405d6d76374a318ed118ad8b87851ffe7ff912ea625f`.
  The `00-FINAL` SHA-256 is
  `d734c53b948e3d163968d032021f6496a6ad5e07acacd80c7324c9cc04dbfc48`.

## Historical WSL source qualification at 8a146ab - superseded

The prior source campaign remains valid only for exact commit
`8a146ab9f7d345339063e9d324f405e05c07f934` and tree
`8fd59f5ac83c7aeb63ed56d743f055b8168a35ab`; commit `3b03067` superseded it
with TUI-031. Its retained root is
`/home/kimohy/.cache/colay-final-wsl.8a146ab9f7d3.xbwo0cm0`, with artifacts in
the `evidence` child. The source archive SHA-256 was
`b5eb3bdfcb3aac71497022bd68a19179a53bc1fd7b63fd7805c9255dc3d48406`;
listing was 385 of 385, tree difference and CRLF counts were 0.

| Historical 8a check | Result | Duration | SHA-256 |
| --- | --- | ---: | --- |
| fmt | exit 0; 0 bytes | 21,525 ms | `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` |
| TUI all features | 228 passed, 0 failed, 1 ignored; 2 doctests passed | 35,439 ms | `a72f2a755d6ecb9b29b2aed1c917afd25f950bb5746508cd6ee53967c0be4e1f` |
| colay bin all features | 100 passed, 0 failed | 100,915 ms | `358092923d54039483047dcfc9f6f9fe6c692a51e5560e9ed49eef8baebeafd8` |
| reconnect all features | 3 passed, 0 failed | 16,604 ms | `331537bfbacc728b90ed797ac96ea718d7a3f7370a6ea736efdfb3f7637f206d` |
| workspace Clippy | exit 0 | 37,017 ms | `f8a34669d86021b7f3215c6b7905ac1f1777e95d512bcf7c9b3be5a8e1f75b4f` |
| uncontended `global_doctor` | 36 passed, 0 failed; harness 1,164.79 s | 1,209,737 ms | `079ba6bce1841158eda7cf70df830e30d54cc13e329759ee7ea671b24962f4f6` |

The isolated install exited 0 in 175,554 ms; install-log SHA-256 was
`97f37b0d2d8a013d6b73eb6ff5e418a8407b48b5862a0dcfd73148b80870e97c`.
Its 22,293,032-byte binary SHA-256 was
`fb867d659eb7925db760f8efdda5e4666a6ae9f7de8ea62580d03887f84f7d45`.
The PTY interaction and clean re-entry exited 0 with capture SHA-256 values
`c1791fcbb62241b47ae88509d3866b2ad6fa82d0a69ae16ae36b94ac2992f60c`
and `0be88241a5b13330dc279c8f7fe5ab3d5ffdba4c0baa492b5badfd69a50f1f93`;
PTY metadata SHA-256 was
`8ad8a628aaab493d924037bfe621e3afdc973f64a8c8f88710de05392fa1189f`.

The 75-of-75 verifier SHA-256 was
`28fd4e75007affd583c0ebc8c453b598f0c805d2dcd6ff5bef5a3e7162e3e694`;
database-audit SHA-256 was
`c12585a6158cef07293292750c2fdd8c1f98234f50b2489807a328eabf436a97`;
temporary-database quarantine audit SHA-256 was
`2c73bb05a5ff463b58d22651dcff03f3afd3279ffae150923269bf28be86d198`.
Its 122-entry, 11,957-byte manifest SHA-256 was
`c782b91d289787d80bcfd803bb3307695f630d2ca987ab39bbd5ad7216e5aa99`,
and `00-FINAL` SHA-256 was
`03cb7da9f202d7a5dab2bca03c76e38423f714dc782518f8e90fadbf2667e535`.
These values are retained for provenance and are not current 3b evidence.

## Historical candidate correction provenance - superseded

The first Windows-focused candidate,
`fb4a50cca9b53e98336257596f7e3ef604d2948e`, passed the same three focused
commands. The subsequent WSL build exposed three Linux-only unused-code warnings in
fixture-only test imports/helpers in `crates/orchestrator-cli/src/app.rs`, so that
candidate was not eligible for final verification. Commit
`bb75ee1f9d8789b3bbe9430a64ef5b9bb3adb5fe`
(`test(cli): gate fixture-only helpers`) added precise
`cfg(feature = "test-fixtures")` gates. It changes test compilation only, not the
Windows runtime, TUI behavior, or provider behavior. The three Windows-focused
commands below were rerun after that correction; WSL warning-denied GREEN evidence
is recorded in the historical WSL section.

Later full-workspace contention showed that this evidence did not qualify the
branch. Commit `5498754` bounded concurrent `global_doctor` fixture lifecycles,
but its capacity-only gate is historical and superseded by `8a146ab`, which
records pair and singleton waiters and reserves admission for a waiting atomic
pair. Neither correction is provider behavior; both affect fake test-fixture
coordination only.

## Historical Windows environment at bb75ee1 - superseded

| Field | Value |
| --- | --- |
| OS | Microsoft Windows 11 Home 10.0.26100, build 26100, AMD64 |
| PowerShell | 5.1.26100.8894 |
| Rust | `rustc 1.95.0 (59807616e 2026-04-14)` |
| Cargo | `cargo 1.95.0 (f2d3ce0bd 2026-03-21)` |
| Clippy | `clippy 0.1.95 (59807616e1 2026-04-14)` |
| rustfmt | `rustfmt 1.9.0-stable (59807616e1 2026-04-14)` |
| Git | `git version 2.54.0.windows.1` |
| Environment record | `evidence/windows/environment.final-bb75ee1.json`, SHA-256 `C4D7C83F4D0E182ADC0E8D217DE23BF7BF6B4C057A34DEAC9AEB7ADE657C1F4C` |

## Historical focused Windows commands at bb75ee1 - superseded

All three required commands exited 0. Durations are wall-clock durations recorded
by the PowerShell evidence wrapper, not Cargo's per-test timing.

| Command | Result | Duration | Authoritative evidence |
| --- | --- | ---: | --- |
| `cargo test --locked -p orchestrator-tui --all-features` | 218 unit tests passed, 0 failed, 1 ignored; 2 doctests passed, 0 failed | 9.560 s | `final-bb75ee1-orchestrator-tui.log`, SHA-256 `57DDE4C8585CB934E69E2D122A72E70A61A3BFA2C2AEEACB882B7FEE78EF3D7B`; timing file SHA-256 `D69CD393CA937B69AA90988B8911AC5719F3190A3C5929F564FD77273FC16D21` |
| `cargo test --locked -p colay --bin colay` | 104 passed, 0 failed, 0 ignored | 122.009 s | `final-bb75ee1-colay-bin.log`, SHA-256 `FF67FCAAE444336A165D5ECCFEB244E57CD1985F9BC27A8B8EBC93C3852D7C0A`; timing file SHA-256 `97F0B2AA4108E665B71951A021ECB2C7D33173368B87744F13CF578FBB9F4F6E` |
| `cargo test --locked -p colay --features test-fixtures --test chat_tui_reconnect -- --test-threads=1` | 3 passed, 0 failed, 0 ignored | 43.803 s | `final-bb75ee1-chat-tui-reconnect.log`, SHA-256 `8F9AD24980B657FF26F3D285A41EE3A7D6DEF4734474044BFC40BC7A68EF9762`; timing file SHA-256 `F8DCB2E5FDB9E7CE76016451C6E24F82EFA402703BB26E83E38822703FA30B24` |

The single ignored item is
`chat::model::tests::sanitizer_microbenchmark`, which is explicitly marked as a
manual allocation-aware microbenchmark. It is not a correctness test or a release
gate. The authoritative aggregate is 327 passed, 0 failed, and 1 manual benchmark
ignored.

## Historical named Windows scenario evidence at bb75ee1 - superseded

| Tracker IDs | Required scenario | Passing named evidence |
| --- | --- | --- |
| TUI-001 | Startup accepts typing immediately | `composer_is_the_default_focus`; `ordinary_composer_text_is_not_a_global_shortcut` |
| TUI-002 | Paths, URLs, `/`, and `?` remain Composer text | `ordinary_composer_text_is_not_a_global_shortcut`; `url_and_q_are_literal_composer_input` |
| TUI-003 | Grapheme-safe cursor/edit/paste behavior | `edits_unicode_on_grapheme_boundaries`; `composer_cursor_supports_navigation_and_editing`; `focused_composer_places_unicode_aware_cursor_at_every_supported_size`; `paste_event_uses_the_editor_path_and_never_submits` |
| TUI-004 | Draft clears only after durable acceptance | `composer_clears_only_after_durable_dispatch_acceptance`; `rejected_dispatch_stays_online_and_can_be_retried_immediately`; `unknown_command_and_read_only_submission_preserve_the_draft` |
| TUI-005 | Medium Inspector is visible and selection-correct | `medium_layout_uses_inspector_overlay`; `medium_task_enter_renders_the_real_inspector_overlay`; `medium_inspector_never_renders_details_for_a_previous_selection` |
| TUI-006 | Long approval review and resize/reflow relock | `long_plan_requires_review_to_end_at_every_supported_modal_size`; `resize_width_height_and_reflow_relock_a_reviewed_plan`; `reconciled_a_b_a_resize_persistently_invalidates_review_without_query_mutation`; `resize_events_reconcile_the_review_latch_across_a_b_a` |
| TUI-007, TUI-018 | Exact-task Cancel and modifier-safe confirmation | `cancel_confirmation_captures_exact_task_across_reorder_and_selection_change`; `cancel_requires_the_full_captured_identity_and_action_to_be_visible`; `legacy_cancel_requires_bare_c_then_unmodified_press_y_for_the_displayed_task`; `ctrl_c_requires_confirmation_before_discarding_a_draft`; `ctrl_c_repeat_does_not_confirm_quit` |
| TUI-008 | Administration remains bound to selected task B, not original selector A | `administration_commands_capture_the_selected_task_and_distinct_intent`; `administration_exit_preserves_exact_selected_task_and_intent`; binary test `legacy_dashboard_request_uses_chat_selection_instead_of_original_selector` |
| TUI-009 | Refresh failure degrades read-only and valid refresh recovers | `refresh_transport_or_validation_uncertainty_blocks_a_queued_submit_then_recovers`; `valid_refresh_clears_recoverable_guard_feedback_after_a_blocked_action`; `post_accept_refresh_transport_or_validation_failure_degrades_before_another_submit` |
| TUI-010 | Compact 80x7 and 59x30 boundaries remain truthful and safe | `compact_mode_reports_exact_dimension_and_connectivity_limits`; `compact_minimum_height_prioritizes_execution_controls_and_exit`; `narrow_and_compact_modes_degrade_safely` |
| TUI-011 | Task/target selection reaches item 100 and keeps it visible | `task_switcher_keeps_task_one_hundred_visible`; `target_picker_keeps_task_one_hundred_marked_and_visible`; `target_picker_reaches_task_one_hundred_with_end_and_enter` |
| TUI-012 | `Ctrl+Space` follows the typed primary action | `task_primary_control_is_typed_and_backward_compatible`; `ctrl_space_uses_the_selected_tasks_typed_primary_control`; binary test `primary_control_projection_uses_paused_flag_and_terminal_state` |
| TUI-013 | History and log labels describe only loaded data | `conversation_history_copy_distinguishes_loaded_clipping_from_durable_history`; `loaded_log_names_and_explains_its_honest_history_window`; `conversation_notices_distinguish_cap_visual_and_durable_history` |
| TUI-015 | Idle, ignored, Resize, and Paste events draw only when needed | `ignored_events_do_not_schedule_draws`; `identical_refreshes_do_not_draw_but_a_changed_snapshot_draws_once`; `legacy_idle_and_ignored_events_do_not_draw`; `legacy_state_change_and_resize_each_draw_once`; `paste_event_uses_the_editor_path_and_never_submits` |
| TUI-016 | Controls and bidi-sensitive display text are visibly sanitized | `sanitizes_every_display_field_without_mutating_source_or_exact_authority`; `sanitized_workspace_reaches_test_and_crossterm_backends_without_attacker_bytes`; `legacy_draw_boundary_sanitizes_test_and_crossterm_bytes_without_mutating_source` |
| TUI-021 | Blocked integration is inspectable but never approvable | `blocked_integration_shows_sources_blockers_and_only_available_resolution`; `blocked_integration_is_reviewable_but_never_approvable` |
| TUI-022 | Severity and read-only state remain visible without color | `feedback_severity_cannot_hide_the_read_only_guard`; `sixty_column_footer_keeps_read_only_and_every_severity_label_visible` |
| TUI-023 | Picker movement previews; Enter commits; Esc/repeat cannot commit | `task_switcher_previews_without_committing_until_enter`; `repeat_cannot_commit_or_close_picker_and_cancel_overlays`; `target_changes_only_after_explicit_target_picker_selection` |
| TUI-024 | Persistence failure restores exact selection and target | `selection_persistence_error_restores_exact_selection_and_target_then_degrades`; `selection_uncertainty_blocks_more_persistence_and_administration_after_refreshes` |

The serial reconnect suite additionally passed
`chat_tui_help_and_durable_reconnect_keep_daemon_alive`,
`chat_tui_readme_documents_navigation_reconnect_and_phase_boundary`, and
`plan_only_docs_match_provider_conversation_promotion_fence`.

## Historical WSL verification at bb75ee1 - superseded

The historical retained root is
`/home/kimohy/.cache/colay-tui-task9.bb75ee1f9d87.8fe53c10`; its evidence directory
is the `evidence` child. The manifest SHA-256 is
`c56951ea227a648e07fb77dcd6d93416e60054c2b0ea05376574fa18b7ceed0a`;
the manifest and recorded digest are `evidence/evidence-manifest.sha256` and
`evidence/evidence-manifest.digest`.
The source archive SHA-256 is
`d781a99d2f18b295885cb9c36dbf2fa331cfac331d64e21bd3f03925406e1e3c`,
its exact Git object is
`bb75ee1f9d8789b3bbe9430a64ef5b9bb3adb5fe`, and it contains zero CRLF line
endings.

### Environment and isolation

| Field | Value |
| --- | --- |
| Distribution | Ubuntu 24.04.3 LTS |
| Kernel | `6.18.33.2-microsoft-standard-WSL2` |
| Rust | `rustc 1.95.0 (59807616e 2026-04-14)` |
| Cargo | `cargo 1.95.0 (f2d3ce0bd 2026-03-21)` |
| Toolchain | `1.95.0-x86_64-unknown-linux-gnu` |
| Provider guard | `COLAY_TEST_FAKE_PROVIDERS_ONLY=1` |
| Credential/config boundary | `COLAY_CONFIG` and OpenAI, Anthropic, Claude, Gemini, Google, Agy, and Codex credential variables unset |
| Executable search path | isolated Cargo cache, `/usr/bin`, `/bin`; `codex`, `claude`, `gemini`, and `agy` absent |
| Global Colay | absent before and after; no wrapper, package, or binary hash applied |

### Focused commands and warning closure

| Command/check | Result | Duration | Raw evidence file and SHA-256 |
| --- | --- | ---: | --- |
| `cargo test --locked -p orchestrator-tui --all-features` | 218 unit tests and 2 doctests passed; 1 manual benchmark ignored | 59.815 s | `evidence/01-orchestrator-tui-test.raw.log`, `1D8CDDF84E37A0A2AE4BB499D9E2E59179676C7227E8E7EB0BAB07432C278E55` |
| `cargo test --locked -p colay --bin colay` | 97 passed, 0 failed; 0 warning lines | 98.099 s | `evidence/02-colay-bin-test.raw.log`, `D7D1F4137C71D6BB3C2585CD49CC0D010FF5DDCCB8B6D5AB533827A990257218` |
| `cargo test --locked -p colay --features test-fixtures --test chat_tui_reconnect -- --test-threads=1` | 3 passed, 0 failed | 94.122 s | `evidence/03-chat-tui-reconnect.raw.log`, `E654DC884E3174B4ACF881EF60970D193CA06021644232FFF45C776BE5AA61E1` |
| `cargo clippy --locked -p colay --bin colay --all-features -- -D warnings` | exit 0, 0 warnings | 35.268 s | `evidence/04-colay-clippy.raw.log`, `D6797D6925B89C4CA1009C612428CAFB8128C455F2BADC7786B8ECE97B49166D` |
| `cargo clippy --locked -p orchestrator-tui --all-targets --all-features -- -D warnings` | exit 0, 0 warnings | 47.051 s | `evidence/05-tui-clippy.raw.log`, `226373B29392DC2F76A5EC0FF4D0D925A9D52D7B6BE5E536AFCE010556FEB52A` |

The warning-denied RED at `fb4a50c` named exactly three Linux default-bin
diagnostics: the fixture-only `Arc` import, `provider_adapter`/`run_worker` imports,
and `attempt_completion` helper. At `bb75ee1`, the default-bin test emitted zero
warning lines and both focused Clippy checks passed. Separate correction checks also
passed the no-default, normal, and all-features CLI test sets at 104, 104, and 107
tests respectively.

### Install, PTY, persistence, and cleanup

The isolated install command was:

```text
cargo install --locked --path crates/orchestrator-cli --features test-fixtures --bin colay --root /home/kimohy/.cache/colay-tui-task9.bb75ee1f9d87.8fe53c10/install
```

- The install exited 0 in 174.082 seconds. Its log is
  `evidence/06-candidate-install.raw.log`, SHA-256
  `32039ADF1AE33568C97D6C8A3D67A733B29942CA2BD5DFC08B05297A16E795FF`.
  The installed binary SHA-256 was
  `6630B3B59A0560170B3EE767BB42AE7577E88EE05EE11A73B321E6CE64ECC319`.
- The scripted PTY used exact resize sequence
  `110x30 -> 80x7 -> 59x30 -> 110x30`. It preserved the exact dirty draft
  `/tmp/a?b q 한글🙂hello world`; the first `Ctrl+C` kept the process alive, the
  second exited, and a clean re-entry also exited normally.
- PTY metadata is retained as `evidence/08-09-pty.meta.json`. The two captures,
  `evidence/08-pty-first.raw.bin` and `evidence/09-pty-reentry.raw.bin`, were 7,826
  and 2,427 bytes, with SHA-256 values
  `8D4343FAD6377BA8C7C6280A1FA319FC8878B6B5F647A591AB2F74CE41F32708`
  and `0BE88241A5B13330DC279C8F7FE5AB3D5FFDBA4C0BAA492B5BADFD69A50F1F93`
  respectively.
- Database inspection found zero `conversation_messages`, attempts,
  `task_attempts`, and `command_evidence` rows. Only the QA session creation and its
  `session_created` audit event existed, which is consistent with no provider work.
- The daemon remained online throughout the PTY scenarios, then an exact stop/status
  check reported stopped. Residual QA and provider process sets were empty.

## Historical Windows repository gates at 8a146ab - superseded

The three repository-required Cargo commands passed on Windows against exact
HEAD `8a146ab9f7d345339063e9d324f405e05c07f934`:

| Command | Result | Duration | Raw evidence |
| --- | --- | ---: | --- |
| `cargo fmt --all -- --check` | exit 0 | 2,978 ms | `01-cargo-fmt.log`; 0 bytes; SHA-256 `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | exit 0 | 1,005 ms | `02-cargo-clippy.raw.log`; 72 bytes; SHA-256 `45d8f7d972875790a6cec7ca48e9acc17c5af68372da1940633becec3b4cd60a` |
| `cargo test --workspace --all-features` authoritative required retry | exit 0; 60 top-level test sections, 1,154 passed, 0 failed, 1 intentional manual benchmark ignored | 755,749 ms | `03b-cargo-test-workspace-rerun.raw.log`; 109,717 bytes; SHA-256 `dcb27a29c4936aecc2992cdca68754cc1950770937e20215b4bbf60e27c3f1cd` |

The successful full retry includes 228 TUI unit tests plus 2 TUI doctests,
36 `global_doctor` tests, and the formerly blocked
`parallel_task_execution` target at 1 of 1 passing.

### Non-authoritative initial full-test attempt

The initial `cargo test --workspace --all-features` attempt is retained rather
than hidden. It exited 101 after 516,389 ms. Its non-authoritative diagnostic log
is `03-cargo-test-workspace.raw.log`, 27,623 bytes, SHA-256
`3d864b54b5f6bf9633b22270138be293e024a86973658274b15f7e390a3d758b`.
Windows returned OS error 5 before the affected test executable started, so this
was not a Rust test assertion failure. ACL, alternate data stream, and Windows
event checks were normal; the same binary's direct `--list` exited 0, its focused
test passed 1 of 1, and the exact binary passed in the uncontended authoritative
full retry. With no residual process or fixture state, the attempt is classified
as transient Windows launch/scanner/lock interference, not a code assertion. The
evidence does not identify which of those transient mechanisms held the
executable. The `03b` retry, not this `03` diagnostic attempt, is authoritative.

This Windows evidence qualifies only historical commit `8a146ab`; it is not
relabeled as 141a or 797a evidence. The full 3b WSL campaign and composed 141a
delta remain historical. The exact 797a Windows and WSL records above supply the
current source qualification. TUI-034 and all other named non-deferred items are
`verified`; TUI-014, TUI-017, TUI-019, TUI-020, and TUI-025 remain `deferred` to
their named follow-ups. A separately deployed nightly package is outside this
source-level qualification.
