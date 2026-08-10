#!/usr/bin/env python3
"""Self-tests for the strict Linux/WSL PTY scenario runner."""

from __future__ import annotations

import base64
import hashlib
import importlib.util
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock


HERE = Path(__file__).resolve().parent
RUNNER = HERE / "tui_pty_scenario_runner.py"
CHILD = HERE / "tui_pty_test_child.py"


def terminal_requirements(required: bool = False) -> dict[str, bool]:
    return {
        "raw_mode_observed": required,
        "alternate_screen_entered": required,
        "alternate_screen_left": required,
        "bracketed_paste_enabled": required,
        "bracketed_paste_disabled": required,
        "cursor_hidden": required,
        "cursor_shown": required,
        "restoration_ordered": required,
        "termios_restored": required,
    }


def base_scenario(
    root: Path,
    *,
    executable: str = "/usr/bin/true",
    args: list[str] | None = None,
    actions: list[dict[str, object]] | None = None,
    environment: dict[str, str] | None = None,
) -> dict[str, object]:
    child_environment = environment or {}
    return {
        "schema_version": "colay.tui-pty-scenario.v1",
        "name": "strict-regression",
        "executable": executable,
        "args": args or [],
        "cwd": str(root),
        "environment": child_environment,
        "environment_allowlist": sorted(child_environment),
        "path_allowlist": [str(root)],
        "terminal": {"columns": 80, "rows": 24},
        "default_timeout_ms": 1_000,
        "overall_timeout_ms": 5_000,
        "max_output_bytes": 1_048_576,
        "actions": actions or [{"type": "wait_exit", "exit_code": 0}],
        "required_terminal_evidence": terminal_requirements(),
    }


def process_is_running(process_id: int) -> bool:
    try:
        state = Path(f"/proc/{process_id}/stat").read_text(encoding="utf-8").split()[2]
    except (FileNotFoundError, ProcessLookupError):
        return False
    return state != "Z"


def wait_until(predicate: object, timeout: float = 5.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(0.01)
    return bool(predicate())


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux PTY test")
class TuiPtyScenarioRunnerTests(unittest.TestCase):
    def run_payload(
        self,
        root: Path,
        payload: bytes,
        *,
        evidence_name: str = "evidence",
        timeout: float = 10,
    ) -> tuple[subprocess.CompletedProcess[str], Path]:
        scenario_path = root / f"{evidence_name}.json"
        evidence = root / evidence_name
        scenario_path.write_bytes(payload)
        completed = subprocess.run(
            [
                sys.executable,
                str(RUNNER),
                "--scenario",
                str(scenario_path),
                "--evidence-dir",
                str(evidence),
            ],
            check=False,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        return completed, evidence

    def test_rejects_wait_screen_without_a_positive_observation(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-strict-") as temporary:
            root = Path(temporary).resolve()
            scenario_path = root / "scenario.json"
            evidence = root / "evidence"
            scenario_path.write_text(
                json.dumps(
                    {
                        "schema_version": "colay.tui-pty-scenario.v1",
                        "name": "absent-only-is-vacuous",
                        "executable": "/usr/bin/true",
                        "args": [],
                        "cwd": str(root),
                        "environment": {},
                        "environment_allowlist": [],
                        "path_allowlist": [str(root)],
                        "terminal": {"columns": 80, "rows": 24},
                        "default_timeout_ms": 1_000,
                        "overall_timeout_ms": 5_000,
                        "max_output_bytes": 1_048_576,
                        "actions": [
                            {
                                "type": "wait_screen",
                                "absent": ["never emitted"],
                                "fresh": True,
                            },
                            {"type": "wait_exit", "exit_code": 0},
                        ],
                        "required_terminal_evidence": {
                            "raw_mode_observed": False,
                            "alternate_screen_entered": False,
                            "alternate_screen_left": False,
                            "bracketed_paste_enabled": False,
                            "bracketed_paste_disabled": False,
                            "cursor_hidden": False,
                            "cursor_shown": False,
                            "restoration_ordered": False,
                            "termios_restored": False,
                        },
                    }
                ),
                encoding="utf-8",
            )

            completed = subprocess.run(
                [
                    sys.executable,
                    str(RUNNER),
                    "--scenario",
                    str(scenario_path),
                    "--evidence-dir",
                    str(evidence),
                ],
                check=False,
                capture_output=True,
                text=True,
                timeout=10,
            )

            self.assertEqual(completed.returncode, 1)
            self.assertIn("needs at least one positive contains value", completed.stderr)
            self.assertFalse(evidence.exists())

    def test_rejects_ambiguous_or_non_utf8_json(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-json-") as temporary:
            root = Path(temporary).resolve()
            canonical = json.dumps(base_scenario(root), separators=(",", ":"))
            cases = {
                "duplicate": (
                    canonical.replace(
                        '"name":"strict-regression"',
                        '"name":"first","name":"strict-regression"',
                        1,
                    ).encode(),
                    "duplicate object key",
                ),
                "constant": (
                    canonical.replace(
                        '"default_timeout_ms":1000', '"default_timeout_ms":NaN'
                    ).encode(),
                    "non-standard JSON constant",
                ),
                "surrogate": (
                    canonical.replace('"name":"strict-regression"', '"name":"bad\\ud800"').encode(),
                    "lone surrogate",
                ),
                "utf8": (canonical.encode() + b"\xff", "valid UTF-8 JSON"),
            }
            for index, (name, (payload, expected)) in enumerate(cases.items()):
                with self.subTest(name=name):
                    completed, evidence = self.run_payload(
                        root,
                        payload,
                        evidence_name=f"evidence-{index}",
                    )
                    self.assertEqual(completed.returncode, 1)
                    self.assertIn(expected, completed.stderr)
                    self.assertFalse(evidence.exists())

    def test_requires_hard_output_and_overall_bounds(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-bounds-") as temporary:
            root = Path(temporary).resolve()
            for index, field in enumerate(("max_output_bytes", "overall_timeout_ms")):
                with self.subTest(field=field):
                    scenario = base_scenario(root)
                    del scenario[field]
                    completed, evidence = self.run_payload(
                        root,
                        json.dumps(scenario).encode(),
                        evidence_name=f"evidence-{index}",
                    )
                    self.assertEqual(completed.returncode, 1)
                    self.assertIn(f"scenario is missing fields: {field}", completed.stderr)
                    self.assertFalse(evidence.exists())

    def test_redacts_argument_values_and_enforces_output_limit(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-limits-") as temporary:
            root = Path(temporary).resolve()
            secret = "argv-secret-must-not-appear"
            redacted = base_scenario(root, args=[secret])
            completed, evidence = self.run_payload(
                root,
                json.dumps(redacted).encode(),
                evidence_name="redacted-evidence",
            )
            self.assertEqual(completed.returncode, 0, completed.stderr)
            metadata_bytes = (evidence / "meta.json").read_bytes()
            self.assertNotIn(secret.encode(), metadata_bytes)
            metadata = json.loads(metadata_bytes)
            self.assertEqual(metadata["command"]["argument_count"], 1)
            self.assertNotIn("args", metadata["command"])

            limited = base_scenario(
                root,
                executable="/usr/bin/yes",
                actions=[
                    {
                        "type": "wait_screen",
                        "contains": ["y"],
                        "fresh": True,
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            limited["max_output_bytes"] = 4_096
            limited["overall_timeout_ms"] = 2_000
            completed, evidence = self.run_payload(
                root,
                json.dumps(limited).encode(),
                evidence_name="limited-evidence",
            )
            self.assertEqual(completed.returncode, 1)
            self.assertIn("max_output_bytes exceeded", completed.stderr)
            self.assertLessEqual((evidence / "raw.bin").stat().st_size, 4_096)
            metadata = json.loads((evidence / "meta.json").read_text(encoding="utf-8"))
            self.assertTrue(metadata["limits"]["output_limit_exceeded"])

    def test_fresh_wait_rejects_a_stale_screen_revision(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-fresh-") as temporary:
            root = Path(temporary).resolve()
            ready = root / "ready.marker"
            release = root / "release.marker"
            environment = {
                "LANG": "C.UTF-8",
                "LC_ALL": "C.UTF-8",
                "PATH": "/usr/bin:/bin",
                "QA_READY_PATH": str(ready),
                "QA_RELEASE_PATH": str(release),
                "TERM": "xterm-256color",
            }
            scenario = base_scenario(
                root,
                executable=str(Path(sys.executable).resolve()),
                args=[str(CHILD)],
                environment=environment,
                actions=[
                    {"type": "wait_path", "path": str(ready), "condition": "nonempty"},
                    {"type": "wait_screen", "contains": ["READY"], "fresh": True},
                    {
                        "type": "wait_screen",
                        "contains": ["READY"],
                        "fresh": True,
                        "timeout_ms": 150,
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            completed, evidence = self.run_payload(
                root,
                json.dumps(scenario).encode(),
                timeout=10,
            )
            self.assertEqual(completed.returncode, 1)
            self.assertIn("wait_screen: timed out", completed.stderr)
            metadata = json.loads((evidence / "meta.json").read_text(encoding="utf-8"))
            first, stale = metadata["actions"][1:3]
            self.assertGreater(first["screen_revision_matched"], first["screen_revision_floor"])
            self.assertEqual(stale["screen_revision_floor"], first["screen_revision_matched"])

    def test_rejects_bracketed_paste_control_injection_before_launch(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-paste-input-") as temporary:
            root = Path(temporary).resolve()
            scenario = base_scenario(
                root,
                actions=[
                    {
                        "type": "bracketed_paste",
                        "text": "safe\x1b[201~\x1b[?1049l",
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            completed, evidence = self.run_payload(root, json.dumps(scenario).encode())
            self.assertEqual(completed.returncode, 1)
            self.assertIn("unsafe terminal control", completed.stderr)
            self.assertFalse(evidence.exists())

    def test_requires_enabled_bracketed_paste_mode_before_writing(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-paste-mode-") as temporary:
            root = Path(temporary).resolve()
            environment = {
                "PATH": "/usr/bin:/bin",
                "QA_MODE": "no-paste-mode",
                "TERM": "xterm-256color",
            }
            scenario = base_scenario(
                root,
                executable=str(Path(sys.executable).resolve()),
                args=[str(CHILD)],
                environment=environment,
                actions=[
                    {"type": "wait_screen", "contains": ["READY"], "fresh": True},
                    {"type": "bracketed_paste", "text": "safe paste"},
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            completed, evidence = self.run_payload(root, json.dumps(scenario).encode())
            self.assertEqual(completed.returncode, 1)
            self.assertIn("bracketed paste mode is not enabled", completed.stderr)
            self.assertTrue(evidence.is_dir())

    def test_raw_mode_requires_icanon_and_echo_to_be_cleared(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-raw-flags-") as temporary:
            root = Path(temporary).resolve()
            environment = {
                "PATH": "/usr/bin:/bin",
                "QA_MODE": "changed-not-raw",
                "TERM": "xterm-256color",
            }
            scenario = base_scenario(
                root,
                executable=str(Path(sys.executable).resolve()),
                args=[str(CHILD)],
                environment=environment,
                actions=[
                    {"type": "wait_screen", "contains": ["READY"], "fresh": True},
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            scenario["required_terminal_evidence"]["raw_mode_observed"] = True
            completed, evidence = self.run_payload(root, json.dumps(scenario).encode())
            self.assertEqual(completed.returncode, 1)
            self.assertIn("raw_mode_observed", completed.stderr)
            terminal = json.loads(
                (evidence / "meta.json").read_text(encoding="utf-8")
            )["terminal_evidence"]
            self.assertTrue(terminal["raw_flags"]["icanon"])
            self.assertTrue(terminal["raw_flags"]["echo"])

    def test_rejects_terminal_reopen_or_rehide_after_restoration(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-transitions-") as temporary:
            root = Path(temporary).resolve()
            environment = {
                "PATH": "/usr/bin:/bin",
                "QA_MODE": "bad-transitions",
                "TERM": "xterm-256color",
            }
            scenario = base_scenario(
                root,
                executable=str(Path(sys.executable).resolve()),
                args=[str(CHILD)],
                environment=environment,
                actions=[{"type": "wait_exit", "exit_code": 0}],
            )
            scenario["required_terminal_evidence"] = terminal_requirements(True)
            completed, evidence = self.run_payload(root, json.dumps(scenario).encode())
            self.assertEqual(completed.returncode, 1)
            self.assertIn("restoration_ordered", completed.stderr)
            terminal = json.loads(
                (evidence / "meta.json").read_text(encoding="utf-8")
            )["terminal_evidence"]
            self.assertFalse(terminal["restoration_ordered"])
            self.assertTrue(terminal["final_state"]["alternate_screen"])
            self.assertFalse(terminal["final_state"]["cursor_visible"])
            self.assertGreaterEqual(len(terminal["transitions"]), 8)

    def test_screen_model_handles_graphemes_wide_overwrite_and_1049_restore(self) -> None:
        spec = importlib.util.spec_from_file_location("tui_pty_runner_under_test", RUNNER)
        self.assertIsNotNone(spec)
        self.assertIsNotNone(spec.loader)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)

        screen = module.TerminalScreen(20, 3)
        screen.feed("PRIMARY".encode())
        screen.feed(b"\x1b[?1049h\x1b[H" + "ALT".encode())
        self.assertEqual(screen.snapshot(), "ALT\n")
        screen.feed(b"\x1b[?1049l")
        self.assertEqual(screen.snapshot(), "PRIMARY\n")

        grapheme = module.TerminalScreen(20, 2)
        grapheme.feed("👩‍💻👍🏽".encode())
        self.assertEqual(grapheme.column, 4)
        self.assertEqual(grapheme.snapshot(), "👩‍💻👍🏽\n")

        overwrite = module.TerminalScreen(6, 1)
        overwrite.feed("🙂".encode())
        overwrite.feed(b"\x1b[2Gx")
        self.assertEqual(overwrite.snapshot(), " x\n")

    def test_pinned_allowlist_root_survives_path_replacement(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-pinned-root-") as temporary:
            root = Path(temporary).resolve()
            allowed = root / "allowed"
            original = root / "allowed-original"
            allowed.mkdir()
            requested_release = allowed / "release.marker"
            pinned_release = original / "release.marker"
            environment = {
                "PATH": "/usr/bin:/bin",
                "QA_ALLOWED_ROOT": str(allowed),
                "QA_ALTERNATE_RELEASE_PATH": str(requested_release),
                "QA_MODE": "swap-root",
                "QA_ORIGINAL_ROOT": str(original),
                "QA_RELEASE_PATH": str(pinned_release),
                "TERM": "xterm-256color",
            }
            scenario = base_scenario(
                root,
                executable=str(Path(sys.executable).resolve()),
                args=[str(CHILD)],
                environment=environment,
                actions=[
                    {"type": "wait_screen", "contains": ["READY"], "fresh": True},
                    {"type": "write_utf8", "text": "SWAP"},
                    {"type": "wait_screen", "contains": ["SWAPPED"], "fresh": True},
                    {
                        "type": "create_release",
                        "path": str(requested_release),
                        "content_utf8": "pinned\n",
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            scenario["path_allowlist"] = [str(allowed)]
            completed, _ = self.run_payload(root, json.dumps(scenario).encode())
            self.assertEqual(completed.returncode, 0, completed.stderr)
            self.assertEqual(pinned_release.read_text(encoding="utf-8"), "pinned\n")
            self.assertFalse(requested_release.exists())

    def test_rejects_symlink_component_swapped_into_release_parent(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-symlink-race-") as temporary:
            root = Path(temporary).resolve()
            allowed = root / "allowed"
            safe = allowed / "safe"
            original = allowed / "safe-original"
            outside = root / "outside"
            safe.mkdir(parents=True)
            outside.mkdir()
            requested_release = safe / "release.marker"
            environment = {
                "PATH": "/usr/bin:/bin",
                "QA_ALTERNATE_RELEASE_PATH": str(outside / "release.marker"),
                "QA_MODE": "swap-parent",
                "QA_ORIGINAL_ROOT": str(original),
                "QA_OUTSIDE_PARENT": str(outside),
                "QA_RELEASE_PATH": str(original / "release.marker"),
                "QA_SAFE_PARENT": str(safe),
                "TERM": "xterm-256color",
            }
            scenario = base_scenario(
                root,
                executable=str(Path(sys.executable).resolve()),
                args=[str(CHILD)],
                environment=environment,
                actions=[
                    {"type": "wait_screen", "contains": ["READY"], "fresh": True},
                    {"type": "write_utf8", "text": "SWAP"},
                    {"type": "wait_screen", "contains": ["SWAPPED"], "fresh": True},
                    {
                        "type": "create_release",
                        "path": str(requested_release),
                        "content_utf8": "forbidden\n",
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            scenario["path_allowlist"] = [str(allowed)]
            completed, _ = self.run_payload(root, json.dumps(scenario).encode())
            self.assertEqual(completed.returncode, 1)
            self.assertIn("symbolic-link path component", completed.stderr)
            self.assertFalse((outside / "release.marker").exists())
            self.assertFalse((original / "release.marker").exists())

    def test_release_publication_is_atomic_no_replace_and_leaves_no_temp(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-publish-") as temporary:
            root = Path(temporary).resolve()
            release = root / "release.marker"
            scenario = base_scenario(
                root,
                actions=[
                    {
                        "type": "create_release",
                        "path": str(release),
                        "content_utf8": "first\n",
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            completed, _ = self.run_payload(
                root,
                json.dumps(scenario).encode(),
                evidence_name="first-evidence",
            )
            self.assertEqual(completed.returncode, 0, completed.stderr)
            self.assertEqual(release.read_text(encoding="utf-8"), "first\n")
            self.assertEqual(list(root.glob(".colay-pty-release-*")), [])

            replacement = base_scenario(
                root,
                actions=[
                    {
                        "type": "create_release",
                        "path": str(release),
                        "content_utf8": "second\n",
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            completed, _ = self.run_payload(
                root,
                json.dumps(replacement).encode(),
                evidence_name="second-evidence",
            )
            self.assertEqual(completed.returncode, 1)
            self.assertIn("already exists", completed.stderr)
            self.assertEqual(release.read_text(encoding="utf-8"), "first\n")
            self.assertEqual(list(root.glob(".colay-pty-release-*")), [])

    def test_transactional_init_closes_pty_fds_on_setup_failure(self) -> None:
        spec = importlib.util.spec_from_file_location("tui_pty_init_under_test", RUNNER)
        self.assertIsNotNone(spec)
        self.assertIsNotNone(spec.loader)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-init-") as temporary:
            root = Path(temporary).resolve()
            scenario = base_scenario(root)
            before = {entry.name for entry in Path("/proc/self/fd").iterdir()}
            leaked: set[str] = set()
            try:
                with mock.patch.object(
                    module.termios,
                    "tcgetattr",
                    side_effect=module.termios.error("injected tcgetattr failure"),
                ):
                    with self.assertRaises(module.termios.error):
                        module.PtySession(scenario, module.ScenarioClock(1_000))
                after = {entry.name for entry in Path("/proc/self/fd").iterdir()}
                leaked = after - before
                self.assertEqual(after, before)
            finally:
                for descriptor in leaked:
                    try:
                        os.close(int(descriptor))
                    except OSError:
                        pass

    def test_failure_cleanup_kills_and_reaps_an_uncooperative_child(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-cleanup-") as temporary:
            root = Path(temporary).resolve()
            observation = root / "process.json"
            environment = {
                "PATH": "/usr/bin:/bin",
                "QA_MODE": "hang-ignore-term",
                "QA_OBSERVATION_PATH": str(observation),
                "TERM": "xterm-256color",
            }
            scenario = base_scenario(
                root,
                executable=str(Path(sys.executable).resolve()),
                args=[str(CHILD)],
                environment=environment,
                actions=[
                    {"type": "wait_screen", "contains": ["READY"], "fresh": True},
                    {
                        "type": "wait_screen",
                        "contains": ["NEVER"],
                        "fresh": True,
                        "timeout_ms": 100,
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            completed, evidence = self.run_payload(root, json.dumps(scenario).encode())
            self.assertEqual(completed.returncode, 1)
            process_id = json.loads(observation.read_text(encoding="utf-8"))["pid"]
            self.assertTrue(wait_until(lambda: not process_is_running(process_id)))
            cleanup = json.loads(
                (evidence / "meta.json").read_text(encoding="utf-8")
            )["cleanup"]
            self.assertTrue(cleanup["term_sent"])
            self.assertTrue(cleanup["kill_sent"])
            self.assertTrue(cleanup["reaped"])
            self.assertTrue(cleanup["fds_closed"])

    def test_sigterm_and_sigint_cleanup_child_process_group(self) -> None:
        for signum in (signal.SIGTERM, signal.SIGINT):
            with self.subTest(signal=signal.Signals(signum).name):
                with tempfile.TemporaryDirectory(
                    prefix="colay-tui-pty-signal-"
                ) as temporary:
                    root = Path(temporary).resolve()
                    observation = root / "process.json"
                    evidence = root / "evidence"
                    scenario_path = root / "scenario.json"
                    environment = {
                        "PATH": "/usr/bin:/bin",
                        "QA_MODE": "hang-ignore-term",
                        "QA_OBSERVATION_PATH": str(observation),
                        "TERM": "xterm-256color",
                    }
                    scenario = base_scenario(
                        root,
                        executable=str(Path(sys.executable).resolve()),
                        args=[str(CHILD)],
                        environment=environment,
                        actions=[
                            {
                                "type": "wait_screen",
                                "contains": ["READY"],
                                "fresh": True,
                            },
                            {
                                "type": "wait_screen",
                                "contains": ["NEVER"],
                                "fresh": True,
                                "timeout_ms": 5_000,
                            },
                            {"type": "wait_exit", "exit_code": 0},
                        ],
                    )
                    scenario["overall_timeout_ms"] = 10_000
                    scenario_path.write_text(json.dumps(scenario), encoding="utf-8")
                    runner = subprocess.Popen(
                        [
                            sys.executable,
                            str(RUNNER),
                            "--scenario",
                            str(scenario_path),
                            "--evidence-dir",
                            str(evidence),
                        ],
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        text=True,
                    )
                    observation_data: dict[str, int] = {}
                    try:
                        self.assertTrue(wait_until(observation.is_file))
                        observation_data = json.loads(
                            observation.read_text(encoding="utf-8")
                        )
                        runner.send_signal(signum)
                        _, stderr = runner.communicate(timeout=5)
                        self.assertEqual(runner.returncode, 128 + signum, stderr)
                        self.assertTrue(
                            wait_until(
                                lambda: not process_is_running(observation_data["pid"])
                            )
                        )
                        metadata = json.loads(
                            (evidence / "meta.json").read_text(encoding="utf-8")
                        )
                        self.assertEqual(
                            metadata["interrupted_signal"], signal.Signals(signum).name
                        )
                        self.assertTrue(metadata["cleanup"]["reaped"])
                        self.assertTrue(metadata["cleanup"]["fds_closed"])
                    finally:
                        if runner.poll() is None:
                            runner.kill()
                            runner.wait(timeout=2)
                        if observation_data and process_is_running(observation_data["pid"]):
                            try:
                                os.killpg(observation_data["process_group"], signal.SIGKILL)
                            except ProcessLookupError:
                                pass

    def test_parent_death_signal_kills_child_after_runner_sigkill(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-pdeath-") as temporary:
            root = Path(temporary).resolve()
            observation = root / "process.json"
            evidence = root / "evidence"
            scenario_path = root / "scenario.json"
            environment = {
                "PATH": "/usr/bin:/bin",
                "QA_MODE": "hang-ignore-term",
                "QA_OBSERVATION_PATH": str(observation),
                "TERM": "xterm-256color",
            }
            scenario = base_scenario(
                root,
                executable=str(Path(sys.executable).resolve()),
                args=[str(CHILD)],
                environment=environment,
                actions=[
                    {"type": "wait_screen", "contains": ["READY"], "fresh": True},
                    {
                        "type": "wait_screen",
                        "contains": ["NEVER"],
                        "fresh": True,
                        "timeout_ms": 5_000,
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            scenario_path.write_text(json.dumps(scenario), encoding="utf-8")
            runner = subprocess.Popen(
                [
                    sys.executable,
                    str(RUNNER),
                    "--scenario",
                    str(scenario_path),
                    "--evidence-dir",
                    str(evidence),
                ],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            observation_data: dict[str, int] = {}
            try:
                self.assertTrue(wait_until(observation.is_file))
                observation_data = json.loads(observation.read_text(encoding="utf-8"))
                self.assertEqual(observation_data["parent_death_signal"], signal.SIGKILL)
                os.kill(runner.pid, signal.SIGKILL)
                runner.wait(timeout=2)
                self.assertTrue(
                    wait_until(
                        lambda: not process_is_running(observation_data["pid"]),
                        timeout=3,
                    )
                )
            finally:
                if runner.poll() is None:
                    runner.kill()
                    runner.wait(timeout=2)
                if observation_data and process_is_running(observation_data["pid"]):
                    try:
                        os.killpg(observation_data["process_group"], signal.SIGKILL)
                    except ProcessLookupError:
                        pass

    def test_large_write_pumps_output_and_retries_eagain_until_complete(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-duplex-") as temporary:
            root = Path(temporary).resolve()
            payload = bytes(range(256)) * 2_048
            exit_marker = root / "exit.marker"
            environment = {
                "PATH": "/usr/bin:/bin",
                "QA_EXIT_PATH": str(exit_marker),
                "QA_EXPECTED_INPUT_BYTES": str(len(payload)),
                "QA_EXPECTED_INPUT_SHA256": hashlib.sha256(payload).hexdigest(),
                "QA_MODE": "duplex",
                "TERM": "xterm-256color",
            }
            scenario = base_scenario(
                root,
                executable=str(Path(sys.executable).resolve()),
                args=[str(CHILD)],
                environment=environment,
                actions=[
                    {"type": "wait_screen", "contains": ["READY"], "fresh": True},
                    {
                        "type": "write_base64",
                        "data": base64.b64encode(payload).decode(),
                        "timeout_ms": 6_000,
                    },
                    {
                        "type": "wait_screen",
                        "contains": ["DUPLEX_OK"],
                        "fresh": True,
                        "timeout_ms": 6_000,
                    },
                    {
                        "type": "create_release",
                        "path": str(exit_marker),
                        "content_utf8": "exit\n",
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            scenario["overall_timeout_ms"] = 12_000
            scenario["max_output_bytes"] = 2_097_152
            completed, evidence = self.run_payload(
                root,
                json.dumps(scenario).encode(),
                timeout=20,
            )
            self.assertEqual(completed.returncode, 0, completed.stderr)
            metadata = json.loads((evidence / "meta.json").read_text(encoding="utf-8"))
            write_action = metadata["actions"][1]
            self.assertEqual(write_action["bytes_written"], len(payload))
            self.assertGreater(write_action["write_attempts"], 1)
            self.assertGreater(write_action["output_chunks_pumped"], 0)

    def test_overall_timeout_bounds_a_hanging_child(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-overall-") as temporary:
            root = Path(temporary).resolve()
            observation = root / "process.json"
            environment = {
                "PATH": "/usr/bin:/bin",
                "QA_MODE": "hang",
                "QA_OBSERVATION_PATH": str(observation),
                "TERM": "xterm-256color",
            }
            scenario = base_scenario(
                root,
                executable=str(Path(sys.executable).resolve()),
                args=[str(CHILD)],
                environment=environment,
                actions=[
                    {"type": "wait_screen", "contains": ["READY"], "fresh": True},
                    {
                        "type": "wait_screen",
                        "contains": ["NEVER"],
                        "fresh": True,
                        "timeout_ms": 5_000,
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            scenario["overall_timeout_ms"] = 300
            started = time.monotonic()
            completed, evidence = self.run_payload(root, json.dumps(scenario).encode())
            elapsed = time.monotonic() - started
            self.assertEqual(completed.returncode, 1)
            self.assertIn("overall_timeout_ms exceeded", completed.stderr)
            self.assertLess(elapsed, 2.0)
            metadata = json.loads((evidence / "meta.json").read_text(encoding="utf-8"))
            self.assertLess(metadata["duration_ns"], 2_000_000_000)

    def test_real_pty_tty_resize_one_clock_and_raw_partition_contract(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-self-test-") as temporary:
            root = Path(temporary).resolve()
            ready = root / "ready.marker"
            release = root / "release.marker"
            exit_marker = root / "exit.marker"
            evidence = root / "evidence"
            scenario_path = root / "scenario.json"
            child_environment = {
                "LANG": "C.UTF-8",
                "LC_ALL": "C.UTF-8",
                "PATH": "/usr/bin:/bin",
                "QA_READY_PATH": str(ready),
                "QA_RELEASE_PATH": str(release),
                "QA_EXIT_PATH": str(exit_marker),
                "TERM": "xterm-256color",
            }
            action_types = [
                "wait_path",
                "wait_screen",
                "assert_alive",
                "write_utf8",
                "write_base64",
                "bracketed_paste",
                "resize",
                "wait_screen",
                "create_release",
                "wait_path",
                "wait_screen",
                "create_release",
                "wait_exit",
            ]
            scenario = {
                "schema_version": "colay.tui-pty-scenario.v1",
                "name": "stdlib-self-test",
                "executable": str(Path(sys.executable).resolve()),
                "args": [str(CHILD)],
                "cwd": str(root),
                "environment": child_environment,
                "environment_allowlist": sorted(child_environment),
                "path_allowlist": [str(root)],
                "terminal": {"columns": 80, "rows": 24},
                "default_timeout_ms": 5_000,
                "overall_timeout_ms": 15_000,
                "max_output_bytes": 1_048_576,
                "actions": [
                    {
                        "type": "wait_path",
                        "path": str(ready),
                        "condition": "nonempty",
                    },
                    {
                        "type": "wait_screen",
                        "contains": ["READY"],
                        "absent": ["TIMEOUT"],
                        "fresh": True,
                        "save_as": "ready.txt",
                    },
                    {"type": "assert_alive"},
                    {"type": "write_utf8", "text": "utf8-한글🙂"},
                    {
                        "type": "write_base64",
                        "data": base64.b64encode(b"\x00\x01BASE64").decode(),
                    },
                    {"type": "bracketed_paste", "text": "paste-줄🙂"},
                    {"type": "resize", "columns": 91, "rows": 33},
                    {
                        "type": "wait_screen",
                        "contains": [
                            "TTY_OK",
                            "FG_PGRP_OK",
                            "UTF8_OK",
                            "BASE64_OK",
                            "PASTE_OK",
                            "SIZE=91x33",
                            "SIGWINCH_OK",
                        ],
                        "fresh": True,
                        "save_as": "interaction.txt",
                    },
                    {
                        "type": "create_release",
                        "path": str(release),
                        "content_utf8": "release\n",
                    },
                    {
                        "type": "wait_path",
                        "path": str(release),
                        "condition": "nonempty",
                    },
                    {
                        "type": "wait_screen",
                        "contains": ["RELEASED"],
                        "fresh": True,
                        "save_as": "released.txt",
                    },
                    {
                        "type": "create_release",
                        "path": str(exit_marker),
                        "content_utf8": "exit\n",
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
                "required_terminal_evidence": {
                    "raw_mode_observed": True,
                    "alternate_screen_entered": True,
                    "alternate_screen_left": True,
                    "bracketed_paste_enabled": True,
                    "bracketed_paste_disabled": True,
                    "cursor_hidden": True,
                    "cursor_shown": True,
                    "restoration_ordered": True,
                    "termios_restored": True,
                },
            }
            scenario_path.write_text(
                json.dumps(scenario, ensure_ascii=False), encoding="utf-8"
            )
            environment = os.environ.copy()
            environment["COLAY_PTY_SELF_TEST_LEAK"] = "must-not-reach-child"

            completed = subprocess.run(
                [
                    sys.executable,
                    str(RUNNER),
                    "--scenario",
                    str(scenario_path),
                    "--evidence-dir",
                    str(evidence),
                ],
                check=False,
                capture_output=True,
                text=True,
                env=environment,
                timeout=20,
            )

            self.assertEqual(completed.returncode, 0, completed.stderr)
            metadata = json.loads((evidence / "meta.json").read_text(encoding="utf-8"))
            self.assertEqual(json.loads(completed.stdout), metadata)
            self.assertEqual(metadata["status"], "passed")
            self.assertEqual(metadata["command"]["executable"], scenario["executable"])
            self.assertEqual(metadata["command"]["argument_count"], 1)
            self.assertNotIn("args", metadata["command"])
            self.assertEqual(metadata["command"]["cwd"], str(root))
            self.assertEqual(
                metadata["command"]["environment_keys"], sorted(child_environment)
            )
            self.assertNotIn("environment", metadata["command"])
            self.assertEqual(
                [action["type"] for action in metadata["actions"]], action_types
            )
            self.assertTrue(all(action["status"] == "passed" for action in metadata["actions"]))
            for action in metadata["actions"]:
                self.assertIn("raw_start", action)
                self.assertIn("raw_end", action)
                self.assertLessEqual(action["raw_start"], action["raw_end"])
                self.assertGreaterEqual(action["raw_start"], 0)

            raw = (evidence / "raw.bin").read_bytes()
            self.assertEqual(metadata["actions"][0]["raw_start"], 0)
            for before, after in zip(metadata["actions"], metadata["actions"][1:]):
                self.assertEqual(before["raw_end"], after["raw_start"])
            self.assertEqual(metadata["actions"][-1]["raw_end"], len(raw))
            self.assertEqual(metadata["artifacts"]["raw"]["bytes"], len(raw))
            self.assertEqual(
                metadata["artifacts"]["raw"]["sha256"],
                hashlib.sha256(raw).hexdigest(),
            )
            self.assertIn(b"\x1b[?1049h", raw)
            self.assertIn(b"\x1b[?1049l", raw)
            self.assertIn(b"\x1b[?2004h", raw)
            self.assertIn(b"\x1b[?2004l", raw)
            self.assertIn(b"\x1b[?25h", raw)

            chunks = [
                json.loads(line)
                for line in (evidence / "raw-chunks.jsonl")
                .read_text(encoding="utf-8")
                .splitlines()
            ]
            self.assertGreater(len(chunks), 1)
            self.assertEqual(chunks[0]["raw_start"], 0)
            self.assertEqual(chunks[-1]["raw_end"], len(raw))
            self.assertEqual(
                sum(chunk["raw_end"] - chunk["raw_start"] for chunk in chunks),
                len(raw),
            )
            for before, after in zip(chunks, chunks[1:]):
                self.assertEqual(before["raw_end"], after["raw_start"])
                self.assertLessEqual(before["offset_ns"], after["offset_ns"])
            for chunk in chunks:
                payload = raw[chunk["raw_start"] : chunk["raw_end"]]
                self.assertEqual(hashlib.sha256(payload).hexdigest(), chunk["sha256"])
                owners = [
                    action
                    for action in metadata["actions"]
                    if action["raw_start"] <= chunk["raw_start"]
                    and chunk["raw_end"] <= action["raw_end"]
                ]
                self.assertEqual(len(owners), 1)
                self.assertLessEqual(owners[0]["started_offset_ns"], chunk["offset_ns"])
                self.assertLessEqual(chunk["offset_ns"], owners[0]["finished_offset_ns"])

            terminal = metadata["terminal_evidence"]
            self.assertTrue(terminal["raw_mode_observed"])
            self.assertTrue(terminal["alternate_screen_entered"])
            self.assertTrue(terminal["alternate_screen_left"])
            self.assertTrue(terminal["bracketed_paste_enabled"])
            self.assertTrue(terminal["bracketed_paste_disabled"])
            self.assertTrue(terminal["cursor_hidden"])
            self.assertTrue(terminal["cursor_shown"])
            self.assertTrue(terminal["restoration_ordered"])
            self.assertTrue(terminal["termios_restored"])
            self.assertEqual(
                [
                    (transition["feature"], transition["state"])
                    for transition in terminal["transitions"]
                ],
                [
                    ("alternate_screen", "entered"),
                    ("bracketed_paste", "enabled"),
                    ("cursor", "hidden"),
                    ("bracketed_paste", "disabled"),
                    ("alternate_screen", "left"),
                    ("cursor", "shown"),
                ],
            )
            self.assertEqual(
                terminal["final_state"],
                {
                    "alternate_screen": False,
                    "bracketed_paste": False,
                    "cursor_visible": True,
                },
            )
            self.assertEqual(terminal["termios_before"], terminal["termios_after"])
            self.assertNotEqual(terminal["termios_before"], terminal["termios_raw"])
            protocol_offsets = terminal["protocol_offsets"]
            self.assertLess(
                protocol_offsets["bracketed_paste_enabled"],
                protocol_offsets["bracketed_paste_disabled"],
            )
            self.assertLess(
                protocol_offsets["bracketed_paste_disabled"],
                protocol_offsets["alternate_screen_left"],
            )
            self.assertLess(
                protocol_offsets["alternate_screen_left"],
                protocol_offsets["cursor_shown"],
            )
            self.assertTrue(metadata["started_at_utc"].endswith("+00:00"))
            self.assertTrue(metadata["finished_at_utc"].endswith("+00:00"))
            self.assertGreater(metadata["duration_ns"], 0)
            self.assertEqual(metadata["exit_code"], 0)
            self.assertTrue((evidence / "screens" / "ready.txt").is_file())
            self.assertTrue((evidence / "screens" / "interaction.txt").is_file())
            self.assertTrue((evidence / "screens" / "released.txt").is_file())


if __name__ == "__main__":
    unittest.main()
