#!/usr/bin/env python3
"""Self-tests for the strict Linux/WSL PTY scenario runner."""

from __future__ import annotations

import base64
import errno
import hashlib
import importlib.util
import json
import os
import signal
import subprocess
import sys
import tempfile
import threading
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

            deeply_nested = b"[" * 2_048 + b"0" + b"]" * 2_048
            completed, evidence = self.run_payload(
                root,
                deeply_nested,
                evidence_name="evidence-deep-json",
            )
            self.assertEqual(completed.returncode, 1)
            self.assertIn("JSON nesting is too deep", completed.stderr)
            self.assertNotIn("Traceback", completed.stderr)
            self.assertFalse(evidence.exists())

            oversized_integer = canonical.replace(
                '"default_timeout_ms":1000',
                '"default_timeout_ms":' + "9" * 5_000,
                1,
            ).encode()
            completed, evidence = self.run_payload(
                root,
                oversized_integer,
                evidence_name="evidence-integer-range",
            )
            self.assertEqual(completed.returncode, 1)
            self.assertEqual(
                completed.stderr.strip(),
                "error: scenario JSON number is outside the supported integer range",
            )
            self.assertNotIn("Traceback", completed.stderr)
            self.assertFalse(evidence.exists())

    def test_scenario_input_is_a_pinned_bounded_regular_file(self) -> None:
        spec = importlib.util.spec_from_file_location("tui_pty_input_under_test", RUNNER)
        self.assertIsNotNone(spec)
        self.assertIsNotNone(spec.loader)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)

        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-input-") as temporary:
            root = Path(temporary).resolve()
            valid_path = root / "valid.json"
            valid_path.write_text(json.dumps(base_scenario(root)), encoding="utf-8")
            read_sizes: list[int] = []
            real_read = module.os.read

            def observed_read(descriptor: int, count: int) -> bytes:
                read_sizes.append(count)
                return real_read(descriptor, count)

            with mock.patch.object(module.os, "read", side_effect=observed_read):
                scenario, _ = module.load_scenario(valid_path)
            self.assertEqual(scenario["name"], "strict-regression")
            self.assertTrue(read_sizes)
            self.assertLessEqual(max(read_sizes), module.MAX_SCENARIO_BYTES + 1)

            growing_path = root / "growing.json"
            growing_path.write_text(json.dumps(base_scenario(root)), encoding="utf-8")
            real_fstat = module.os.fstat
            growth_injected = False
            growth_bytes_read = 0

            def grow_after_fstat(descriptor: int) -> os.stat_result:
                nonlocal growth_injected
                status = real_fstat(descriptor)
                if not growth_injected:
                    growth_injected = True
                    with growing_path.open("ab") as stream:
                        stream.write(b" " * (module.MAX_SCENARIO_BYTES + 1))
                return status

            def count_growth_read(descriptor: int, count: int) -> bytes:
                nonlocal growth_bytes_read
                payload = real_read(descriptor, count)
                growth_bytes_read += len(payload)
                return payload

            with mock.patch.object(
                module.os, "fstat", side_effect=grow_after_fstat
            ), mock.patch.object(module.os, "read", side_effect=count_growth_read):
                with self.assertRaisesRegex(
                    module.ScenarioError, "scenario exceeds the 1 MiB limit"
                ):
                    module.load_scenario(growing_path)
            self.assertTrue(growth_injected)
            self.assertEqual(growth_bytes_read, module.MAX_SCENARIO_BYTES + 1)

            oversized = b" " * (module.MAX_SCENARIO_BYTES + 1)
            completed, evidence = self.run_payload(
                root,
                oversized,
                evidence_name="oversized",
            )
            self.assertEqual(completed.returncode, 1)
            self.assertIn("scenario exceeds the 1 MiB limit", completed.stderr)
            self.assertFalse(evidence.exists())

            completed = subprocess.run(
                [
                    sys.executable,
                    str(RUNNER),
                    "--scenario",
                    "/dev/null",
                    "--evidence-dir",
                    str(root / "character-device-evidence"),
                ],
                check=False,
                capture_output=True,
                text=True,
                timeout=5,
            )
            self.assertEqual(completed.returncode, 1)
            self.assertIn("scenario must be a regular file", completed.stderr)

            fifo = root / "scenario.fifo"
            moved_fifo = root / "scenario.opened-fifo"
            fifo_evidence = root / "fifo-evidence"
            os.mkfifo(fifo)
            writer_started = threading.Event()
            writer_errors: list[BaseException] = []
            fifo_payload = json.dumps(base_scenario(root)).encode()

            def replace_and_write_fifo() -> None:
                writer_started.set()
                try:
                    descriptor = os.open(fifo, os.O_WRONLY)
                    try:
                        fifo.rename(moved_fifo)
                        fifo.write_text("replacement", encoding="utf-8")
                        offset = 0
                        while offset < len(fifo_payload):
                            offset += os.write(descriptor, fifo_payload[offset:])
                    finally:
                        os.close(descriptor)
                except (BrokenPipeError, FileNotFoundError) as error:
                    writer_errors.append(error)

            writer = threading.Thread(target=replace_and_write_fifo, daemon=True)
            writer.start()
            self.assertTrue(writer_started.wait(timeout=1))
            time.sleep(0.02)
            try:
                completed = subprocess.run(
                    [
                        sys.executable,
                        str(RUNNER),
                        "--scenario",
                        str(fifo),
                        "--evidence-dir",
                        str(fifo_evidence),
                    ],
                    check=False,
                    capture_output=True,
                    text=True,
                    timeout=5,
                )
            finally:
                if writer.is_alive() and fifo.exists() and fifo.is_fifo():
                    unblock = os.open(fifo, os.O_RDONLY | os.O_NONBLOCK)
                    os.close(unblock)
                writer.join(timeout=2)
            self.assertFalse(writer.is_alive())
            self.assertEqual(completed.returncode, 1, completed.stderr)
            self.assertIn("scenario must be a regular file", completed.stderr)
            self.assertFalse(fifo_evidence.exists())
            self.assertTrue(
                not writer_errors
                or all(isinstance(error, BrokenPipeError) for error in writer_errors)
            )

    def test_overall_timeout_starts_before_scenario_loading(self) -> None:
        spec = importlib.util.spec_from_file_location("tui_pty_clock_under_test", RUNNER)
        self.assertIsNotNone(spec)
        self.assertIsNotNone(spec.loader)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)

        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-clock-") as temporary:
            root = Path(temporary).resolve()
            scenario = base_scenario(root)
            scenario["overall_timeout_ms"] = 1
            scenario_path = root / "scenario.json"
            scenario_path.write_text(json.dumps(scenario), encoding="utf-8")
            real_load_scenario = module.load_scenario

            def delayed_load(path: Path) -> tuple[dict[str, object], str]:
                time.sleep(0.05)
                return real_load_scenario(path)

            with mock.patch.object(module, "load_scenario", side_effect=delayed_load), mock.patch.object(
                module.PtySession,
                "__init__",
                side_effect=AssertionError("child launch must not follow an expired scenario load"),
            ):
                with self.assertRaisesRegex(module.ScenarioError, "overall_timeout_ms exceeded"):
                    module.run_scenario(scenario_path, root / "evidence")
            self.assertFalse((root / "evidence").exists())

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

    def test_raw_mode_requires_cfmakeraw_equivalent_state(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-partial-raw-") as temporary:
            root = Path(temporary).resolve()
            environment = {
                "PATH": "/usr/bin:/bin",
                "QA_MODE": "partial-raw",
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
            self.assertFalse(terminal["raw_mode_observed"])
            self.assertTrue(terminal["raw_flags"]["oflag"]["opost"])
            self.assertEqual(terminal["raw_flags"]["control_chars"]["vmin"], 1)
            self.assertEqual(terminal["raw_flags"]["control_chars"]["vtime"], 0)

    def test_cfmakeraw_validator_checks_every_relevant_flag_and_control_character(
        self,
    ) -> None:
        spec = importlib.util.spec_from_file_location("tui_pty_raw_under_test", RUNNER)
        self.assertIsNotNone(spec)
        self.assertIsNotNone(spec.loader)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)

        control_characters: list[object] = [b"\0"] * 32
        control_characters[module.termios.VMIN] = 1
        control_characters[module.termios.VTIME] = 0
        raw = [0, 0, module.termios.CS8, 0, 0, 0, control_characters]
        self.assertTrue(module.is_cfmakeraw_equivalent(module.raw_termios_flags(raw)))

        mutations: list[tuple[str, list[object]]] = []
        for name in (
            "IGNBRK",
            "BRKINT",
            "PARMRK",
            "ISTRIP",
            "INLCR",
            "IGNCR",
            "ICRNL",
            "IXON",
        ):
            changed = [*raw[:6], list(control_characters)]
            changed[0] |= getattr(module.termios, name, 0)
            if changed[0]:
                mutations.append((name, changed))
        changed = [*raw[:6], list(control_characters)]
        changed[1] |= module.termios.OPOST
        mutations.append(("OPOST", changed))
        changed = [*raw[:6], list(control_characters)]
        changed[2] = (changed[2] & ~module.termios.CSIZE) | module.termios.CS7
        mutations.append(("CS7", changed))
        changed = [*raw[:6], list(control_characters)]
        changed[2] |= module.termios.PARENB
        mutations.append(("PARENB", changed))
        for name in ("ECHO", "ECHONL", "ICANON", "ISIG", "IEXTEN"):
            changed = [*raw[:6], list(control_characters)]
            changed[3] |= getattr(module.termios, name, 0)
            if changed[3]:
                mutations.append((name, changed))
        changed = [*raw[:6], list(control_characters)]
        changed[6][module.termios.VMIN] = 0
        mutations.append(("VMIN", changed))
        changed = [*raw[:6], list(control_characters)]
        changed[6][module.termios.VTIME] = 1
        mutations.append(("VTIME", changed))

        for name, changed in mutations:
            with self.subTest(flag=name):
                self.assertFalse(
                    module.is_cfmakeraw_equivalent(module.raw_termios_flags(changed))
                )

    def test_raw_observation_advances_from_partial_to_first_complete_raw(self) -> None:
        spec = importlib.util.spec_from_file_location(
            "tui_pty_raw_observation_under_test", RUNNER
        )
        self.assertIsNotNone(spec)
        self.assertIsNotNone(spec.loader)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)

        control_characters: list[object] = [b"\0"] * 32
        control_characters[module.termios.VMIN] = 1
        control_characters[module.termios.VTIME] = 0
        complete_raw = [
            0,
            0,
            module.termios.CS8,
            0,
            0,
            0,
            list(control_characters),
        ]
        partial_raw = [*complete_raw[:6], list(control_characters)]
        partial_raw[1] |= module.termios.OPOST
        before = [*partial_raw[:6], list(control_characters)]
        before[3] |= module.termios.ECHO | module.termios.ICANON
        later_nonraw = [*complete_raw[:6], list(control_characters)]
        later_nonraw[3] |= module.termios.ECHO

        session = object.__new__(module.PtySession)
        session.slave = 123
        session.termios_before = before
        session.termios_raw = None
        with mock.patch.object(
            module.termios,
            "tcgetattr",
            side_effect=[partial_raw, complete_raw, later_nonraw],
        ):
            session._observe_termios()
            self.assertEqual(session.termios_raw, partial_raw)
            self.assertFalse(
                module.is_cfmakeraw_equivalent(
                    module.raw_termios_flags(session.termios_raw)
                )
            )

            session._observe_termios()
            first_complete_raw = session.termios_raw
            self.assertEqual(first_complete_raw, complete_raw)
            self.assertTrue(
                module.is_cfmakeraw_equivalent(
                    module.raw_termios_flags(first_complete_raw)
                )
            )

            session._observe_termios()
            self.assertIs(session.termios_raw, first_complete_raw)
            self.assertEqual(session.termios_raw, complete_raw)

    def test_real_pty_supports_partial_to_full_raw_transition(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-staged-raw-") as temporary:
            root = Path(temporary).resolve()
            advance = root / "advance-to-full-raw.marker"
            restore = root / "restore-terminal.marker"
            environment = {
                "PATH": "/usr/bin:/bin",
                "QA_MODE": "partial-then-raw",
                "QA_PARTIAL_RAW_ADVANCE_PATH": str(advance),
                "QA_PARTIAL_RAW_RESTORE_PATH": str(restore),
                "TERM": "xterm-256color",
            }
            scenario = base_scenario(
                root,
                executable=str(Path(sys.executable).resolve()),
                args=[str(CHILD)],
                environment=environment,
                actions=[
                    {"type": "wait_screen", "contains": ["PARTIAL"], "fresh": True},
                    {
                        "type": "create_release",
                        "path": str(advance),
                        "content_utf8": "advance",
                    },
                    {"type": "wait_screen", "contains": ["FULL_RAW"], "fresh": True},
                    {
                        "type": "create_release",
                        "path": str(restore),
                        "content_utf8": "restore",
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            scenario["required_terminal_evidence"]["raw_mode_observed"] = True
            completed, evidence = self.run_payload(root, json.dumps(scenario).encode())
            self.assertEqual(completed.returncode, 0, completed.stderr)
            terminal = json.loads(
                (evidence / "meta.json").read_text(encoding="utf-8")
            )["terminal_evidence"]
            self.assertTrue(terminal["raw_mode_observed"])
            self.assertEqual(terminal["raw_flags"]["control_chars"], {"vmin": 1, "vtime": 0})
            self.assertFalse(advance.exists(), "child did not consume the advance marker")
            self.assertFalse(restore.exists(), "child did not consume the restore marker")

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

    def test_huge_csi_repeat_counts_are_bounded_by_terminal_dimensions(self) -> None:
        probe = "\n".join(
            [
                "import importlib.util",
                f"spec = importlib.util.spec_from_file_location('runner', {str(RUNNER)!r})",
                "module = importlib.util.module_from_spec(spec)",
                "spec.loader.exec_module(module)",
                "screen = module.TerminalScreen(80, 24)",
                "screen.feed(b'line-1\\nline-2\\nline-3')",
                "for final in b'ABCDEFLMSP@X':",
                "    screen.feed(b'\\x1b[1000000000' + bytes([final]))",
                "screen.feed(b'\\x1b[1000000000T')",
                "assert len(screen.grid) == 24",
                "assert all(len(row) == 80 for row in screen.grid)",
                "print('bounded')",
            ]
        )
        process = subprocess.Popen(
            [sys.executable, "-c", probe],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            stdout, stderr = process.communicate(timeout=1.5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.communicate(timeout=2)
            self.fail("huge CSI repeat count consumed an unbounded loop")
        self.assertEqual(process.returncode, 0, stderr)
        self.assertEqual(stdout.strip(), "bounded")

    def test_transition_evidence_is_bounded_for_64_mib_adversarial_stream(self) -> None:
        probe = "\n".join(
            [
                "import importlib.util, json, resource, types",
                "limit = 320 * 1024 * 1024",
                "resource.setrlimit(resource.RLIMIT_AS, (limit, limit))",
                f"spec = importlib.util.spec_from_file_location('runner', {str(RUNNER)!r})",
                "module = importlib.util.module_from_spec(spec)",
                "spec.loader.exec_module(module)",
                "tracker = module.TerminalModeTracker()",
                "pair = b'\\x1b[?25l\\x1b[?25h'",
                "remaining = 64 * 1024 * 1024",
                "while remaining:",
                "    size = min(1024 * 1024, remaining)",
                "    payload = (pair * (size // len(pair) + 1))[:size]",
                "    tracker.feed(payload)",
                "    remaining -= size",
                "session = types.SimpleNamespace(",
                "    terminal_modes=tracker, termios_raw=None, termios_before=None, termios_after=None",
                ")",
                "evidence = module.terminal_evidence(session)",
                "encoded = json.dumps(evidence, sort_keys=True).encode()",
                "assert evidence['transitions_total'] > 1_000_000",
                "assert evidence['transitions_dropped'] > 0",
                "assert len(evidence['transitions']) <= 4096",
                "assert len(encoded) < 2 * 1024 * 1024",
                "print(len(encoded))",
            ]
        )
        completed = subprocess.run(
            [sys.executable, "-c", probe],
            check=False,
            capture_output=True,
            text=True,
            timeout=90,
        )
        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertLess(int(completed.stdout.strip()), 2 * 1024 * 1024)

    def test_raw_chunk_evidence_is_capped_without_crossing_action_partitions(self) -> None:
        spec = importlib.util.spec_from_file_location("tui_pty_chunks_under_test", RUNNER)
        self.assertIsNotNone(spec)
        self.assertIsNotNone(spec.loader)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)

        session = object.__new__(module.PtySession)
        session.clock = module.ScenarioClock(5_000)
        session.screen = module.TerminalScreen(10, 2)
        session.terminal_modes = module.TerminalModeTracker()
        session.raw = bytearray()
        session.chunks = []
        session.max_output_bytes = 1_048_576
        session.output_limit_exceeded = False
        session._chunk_hashers = []
        session.chunk_capture_count = 0
        session.chunk_records_coalesced = 0
        session._force_new_chunk = True

        for _ in range(5_000):
            session._record_bounded_chunk(b"x")
        boundary = len(session.raw)
        if hasattr(session, "begin_action_partition"):
            session.begin_action_partition()
        for _ in range(5_000):
            session._record_bounded_chunk(b"y")

        self.assertLessEqual(len(session.chunks), 4_096)
        self.assertGreater(session.chunk_records_coalesced, 0)
        self.assertTrue(any(chunk["raw_start"] == boundary for chunk in session.chunks))
        self.assertEqual(session.chunks[0]["raw_start"], 0)
        self.assertEqual(session.chunks[-1]["raw_end"], len(session.raw))
        for before, after in zip(session.chunks, session.chunks[1:]):
            self.assertEqual(before["raw_end"], after["raw_start"])
        for chunk in session.chunks:
            payload = bytes(session.raw[chunk["raw_start"] : chunk["raw_end"]])
            self.assertEqual(chunk["sha256"], hashlib.sha256(payload).hexdigest())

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

    def test_cleanup_kills_owned_group_after_leader_was_reaped(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-orphan-group-") as temporary:
            root = Path(temporary).resolve()
            observation = root / "process.json"
            environment = {
                "PATH": "/usr/bin:/bin",
                "QA_MODE": "leader-exits-descendant",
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
                        "type": "wait_path",
                        "path": str(observation),
                        "condition": "nonempty",
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
            )
            descendant = 0
            process_group = 0
            try:
                completed, evidence = self.run_payload(
                    root, json.dumps(scenario).encode(), timeout=8
                )
                observation_data = json.loads(observation.read_text(encoding="utf-8"))
                descendant = observation_data["descendant_pid"]
                process_group = observation_data["process_group"]
                self.assertEqual(completed.returncode, 0, completed.stderr)
                self.assertTrue(
                    wait_until(
                        lambda: not Path(f"/proc/{descendant}").exists(), timeout=2
                    ),
                    "owned descendant survived after its reaped leader",
                )
                cleanup = json.loads(
                    (evidence / "meta.json").read_text(encoding="utf-8")
                )["cleanup"]
                self.assertTrue(cleanup["term_sent"])
                self.assertTrue(cleanup["kill_sent"])
                self.assertGreaterEqual(cleanup["group_probe_attempts"], 1)
                self.assertGreaterEqual(cleanup["adopted_descendants_reaped"], 1)
                self.assertTrue(cleanup["group_gone"])
                self.assertTrue(cleanup["reaped"])
            finally:
                if descendant and process_is_running(descendant):
                    try:
                        os.killpg(process_group, signal.SIGKILL)
                    except ProcessLookupError:
                        pass

    def test_init_rollback_cleans_reaped_leader_group_and_falls_back_to_root_pid(self) -> None:
        spec = importlib.util.spec_from_file_location("tui_pty_rollback_under_test", RUNNER)
        self.assertIsNotNone(spec)
        self.assertIsNotNone(spec.loader)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)

        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-rollback-") as temporary:
            root = Path(temporary).resolve()
            for mode, simulate_missing_group in (
                ("leader-exits-descendant", False),
                ("hang-ignore-term", True),
            ):
                with self.subTest(mode=mode):
                    observation = root / f"{mode}.json"
                    leader_exit_release = root / f"{mode}.exit-release"
                    environment = {
                        "PATH": "/usr/bin:/bin",
                        "QA_MODE": mode,
                        "QA_OBSERVATION_PATH": str(observation),
                        "TERM": "xterm-256color",
                    }
                    if mode == "leader-exits-descendant":
                        environment["QA_LEADER_EXIT_RELEASE_PATH"] = str(
                            leader_exit_release
                        )
                    scenario = base_scenario(
                        root,
                        executable=str(Path(sys.executable).resolve()),
                        args=[str(CHILD)],
                        environment=environment,
                    )
                    observed_before_failure: dict[str, int] = {}
                    leader_reaped_before_failure = False

                    def read_complete_observation() -> bool:
                        try:
                            candidate = json.loads(
                                observation.read_text(encoding="utf-8")
                            )
                        except (FileNotFoundError, json.JSONDecodeError):
                            return False
                        observed_before_failure.update(candidate)
                        return True

                    def fail_after_child_is_observed(
                        descriptor: int, blocking: bool
                    ) -> None:
                        nonlocal leader_reaped_before_failure
                        self.assertTrue(wait_until(read_complete_observation, timeout=2))
                        if mode == "leader-exits-descendant":
                            leader_exit_release.write_text("exit", encoding="utf-8")
                            self.assertTrue(
                                wait_until(
                                    lambda: not leader_exit_release.exists(), timeout=2
                                ),
                                "leader did not consume its exit release marker",
                            )
                            leader_pid = observed_before_failure["leader_pid"]

                            def reap_exited_leader() -> bool:
                                try:
                                    reaped_pid, _ = os.waitpid(leader_pid, os.WNOHANG)
                                except ChildProcessError:
                                    return not Path(f"/proc/{leader_pid}").exists()
                                return reaped_pid == leader_pid

                            self.assertTrue(
                                wait_until(reap_exited_leader, timeout=2),
                                "leader did not exit and become reapable",
                            )
                            self.assertFalse(Path(f"/proc/{leader_pid}").exists())
                            self.assertFalse(process_is_running(leader_pid))
                            leader_reaped_before_failure = True
                        raise RuntimeError("injected post-launch setup failure")

                    patches = [
                        mock.patch.object(
                            module.os,
                            "set_blocking",
                            side_effect=fail_after_child_is_observed,
                        )
                    ]
                    if simulate_missing_group:
                        patches.append(
                            mock.patch.object(
                                module.os,
                                "killpg",
                                side_effect=ProcessLookupError(),
                            )
                        )
                    for patcher in patches:
                        patcher.start()
                    observed_pids: list[int] = []
                    observed_group = 0
                    try:
                        with self.assertRaisesRegex(
                            RuntimeError, "injected post-launch setup failure"
                        ):
                            module.PtySession(scenario, module.ScenarioClock(5_000))
                        if mode == "leader-exits-descendant":
                            self.assertTrue(leader_reaped_before_failure)
                        observation_data = json.loads(
                            observation.read_text(encoding="utf-8")
                        )
                        observed_group = observation_data["process_group"]
                        observed_pids = [
                            observation_data["leader_pid"]
                            if "leader_pid" in observation_data
                            else observation_data["pid"]
                        ]
                        if "descendant_pid" in observation_data:
                            observed_pids.append(observation_data["descendant_pid"])
                        for process_id in observed_pids:
                            self.assertTrue(
                                wait_until(
                                    lambda process_id=process_id: not Path(
                                        f"/proc/{process_id}"
                                    ).exists(),
                                    timeout=2,
                                ),
                                f"rollback left process {process_id} running",
                            )
                    finally:
                        for patcher in reversed(patches):
                            patcher.stop()
                        for process_id in observed_pids:
                            if process_is_running(process_id):
                                try:
                                    os.kill(process_id, signal.SIGKILL)
                                except ProcessLookupError:
                                    pass
                        if observed_group:
                            try:
                                os.killpg(observed_group, signal.SIGKILL)
                            except ProcessLookupError:
                                pass

    def test_cleanup_evidence_records_root_pid_fallback(self) -> None:
        spec = importlib.util.spec_from_file_location(
            "tui_pty_fallback_evidence_under_test", RUNNER
        )
        self.assertIsNotNone(spec)
        self.assertIsNotNone(spec.loader)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)

        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-fallback-") as temporary:
            root = Path(temporary).resolve()
            observation = root / "process.json"
            scenario = base_scenario(
                root,
                executable=str(Path(sys.executable).resolve()),
                args=[str(CHILD)],
                environment={
                    "PATH": "/usr/bin:/bin",
                    "QA_MODE": "hang-ignore-term",
                    "QA_OBSERVATION_PATH": str(observation),
                    "TERM": "xterm-256color",
                },
            )
            session = module.PtySession(scenario, module.ScenarioClock(5_000))
            process_id = 0
            try:
                self.assertTrue(wait_until(observation.is_file, timeout=2))
                process_id = json.loads(observation.read_text(encoding="utf-8"))["pid"]
                with mock.patch.object(
                    module.os, "killpg", side_effect=ProcessLookupError()
                ):
                    session.close()
                self.assertTrue(session.cleanup["root_fallback_term_sent"])
                self.assertTrue(session.cleanup["root_fallback_kill_sent"])
                self.assertTrue(session.cleanup["group_gone"])
                self.assertTrue(session.cleanup["reaped"])
                self.assertGreaterEqual(session.cleanup["group_probe_attempts"], 1)
                self.assertFalse(Path(f"/proc/{process_id}").exists())
            finally:
                if not session.closed:
                    session.close()
                if process_id and process_is_running(process_id):
                    try:
                        os.kill(process_id, signal.SIGKILL)
                    except ProcessLookupError:
                        pass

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

    def test_write_retries_an_injected_blocking_io_error_with_evidence(self) -> None:
        spec = importlib.util.spec_from_file_location("tui_pty_eagain_under_test", RUNNER)
        self.assertIsNotNone(spec)
        self.assertIsNotNone(spec.loader)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)

        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-eagain-") as temporary:
            root = Path(temporary).resolve()
            scenario = base_scenario(
                root,
                executable="/usr/bin/cat",
                environment={"PATH": "/usr/bin:/bin", "TERM": "xterm-256color"},
            )
            session = module.PtySession(scenario, module.ScenarioClock(5_000))
            real_write = module.os.write
            injected = False

            def inject_once(descriptor: int, payload: bytes) -> int:
                nonlocal injected
                if descriptor == session.master and not injected:
                    injected = True
                    raise BlockingIOError(errno.EAGAIN, "deterministic PTY backpressure")
                return real_write(descriptor, payload)

            try:
                with mock.patch.object(module.os, "write", side_effect=inject_once):
                    result = session.write(b"deterministic-eagain\n", timeout=1)
                self.assertTrue(injected)
                self.assertEqual(result["bytes_written"], len(b"deterministic-eagain\n"))
                self.assertEqual(result["write_eagain_retries"], 1)
                self.assertGreaterEqual(result["write_attempts"], 2)
            finally:
                session.close()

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

    def test_product_fixture_remains_responsive_during_blocked_initial_refresh(
        self,
    ) -> None:
        binary_value = os.environ.get("COLAY_TUI_PRODUCT_BINARY")
        if binary_value is None:
            self.skipTest("absolute COLAY_TUI_PRODUCT_BINARY is required")

        binary = Path(binary_value)
        self.assertTrue(
            binary.is_absolute(),
            "COLAY_TUI_PRODUCT_BINARY must be absolute",
        )
        self.assertTrue(binary.is_file(), f"missing product binary: {binary}")
        self.assertTrue(
            os.access(binary, os.X_OK),
            f"product binary is not executable: {binary}",
        )

        with tempfile.TemporaryDirectory(
            prefix="colay-tui-product-smoke-"
        ) as temporary:
            root = Path(temporary).resolve()
            workspace = root / "workspace"
            control = root / "control"
            home = root / "home"
            colay_home = root / "colay-home"
            for directory in (workspace, control, home, colay_home):
                directory.mkdir()
            self.assertEqual(list(control.iterdir()), [])

            marker = control / "refresh-1.entered.json"
            child_environment = {
                "COLAY_HOME": str(colay_home),
                "COLAY_TEST_FAKE_PROVIDERS_ONLY": "1",
                "COLAY_TEST_TUI_TRANSPORT_CONTROL_DIR": str(control),
                "COLAY_TEST_TUI_TRANSPORT_SCENARIO": "initial-delay",
                "HOME": str(home),
                "LANG": "C.UTF-8",
                "LC_ALL": "C.UTF-8",
                "PATH": "/usr/bin:/bin",
                "TERM": "xterm-256color",
            }
            action_types = [
                "wait_path",
                "wait_screen",
                "assert_alive",
                "write_base64",
                "wait_exit",
            ]
            scenario = {
                "schema_version": "colay.tui-pty-scenario.v1",
                "name": "product-initial-refresh-smoke",
                "executable": str(binary),
                "args": ["tui"],
                "cwd": str(workspace),
                "environment": child_environment,
                "environment_allowlist": sorted(child_environment),
                "path_allowlist": [str(control)],
                "terminal": {"columns": 110, "rows": 30},
                "default_timeout_ms": 10_000,
                "overall_timeout_ms": 20_000,
                "max_output_bytes": 16_777_216,
                "actions": [
                    {
                        "type": "wait_path",
                        "path": str(marker),
                        "condition": "nonempty",
                        "timeout_ms": 10_000,
                    },
                    {
                        "type": "wait_screen",
                        "contains": [
                            "Loading workspace",
                            "Initial workspace refresh is pending",
                        ],
                        "fresh": True,
                        "timeout_ms": 10_000,
                        "save_as": "loading.txt",
                    },
                    {"type": "assert_alive"},
                    {
                        "type": "write_base64",
                        "data": base64.b64encode(b"\x03").decode("ascii"),
                    },
                    {"type": "wait_exit", "exit_code": 0, "timeout_ms": 10_000},
                ],
                "required_terminal_evidence": terminal_requirements(True),
            }

            completed, evidence = self.run_payload(
                root,
                json.dumps(scenario).encode(),
                timeout=30,
            )

            self.assertEqual(completed.returncode, 0, completed.stderr)
            metadata = json.loads((evidence / "meta.json").read_text(encoding="utf-8"))
            self.assertEqual(json.loads(completed.stdout), metadata)
            self.assertEqual(metadata["status"], "passed")
            self.assertEqual(metadata["exit_code"], 0)
            self.assertEqual(metadata["command"]["executable"], str(binary))
            self.assertEqual(metadata["command"]["argument_count"], 1)
            self.assertEqual(metadata["command"]["cwd"], str(workspace))
            self.assertEqual(
                metadata["command"]["environment_keys"], sorted(child_environment)
            )
            self.assertEqual(
                [action["type"] for action in metadata["actions"]], action_types
            )
            self.assertTrue(
                all(action["status"] == "passed" for action in metadata["actions"])
            )

            loading = (evidence / "screens" / "loading.txt").read_text(encoding="utf-8")
            self.assertIn("Loading workspace", loading)
            self.assertIn("Initial workspace refresh is pending", loading)
            self.assertEqual((evidence / "screen-final.txt").read_bytes(), b"")

            expected_marker = (
                b'{"operation_kind":"refresh","ordinal":1,"phase":"entered"}\n'
            )
            self.assertEqual(marker.read_bytes(), expected_marker)
            self.assertEqual(
                sorted(path.name for path in control.iterdir()),
                ["refresh-1.entered.json"],
            )
            self.assertEqual(list(control.glob("*.release")), [])

            terminal = metadata["terminal_evidence"]
            for requirement in terminal_requirements(True):
                self.assertTrue(terminal[requirement], requirement)
            self.assertEqual(terminal["termios_before"], terminal["termios_after"])
            self.assertNotEqual(terminal["termios_before"], terminal["termios_raw"])
            self.assertEqual(
                terminal["final_state"],
                {
                    "alternate_screen": False,
                    "bracketed_paste": False,
                    "cursor_visible": True,
                },
            )
            cleanup = terminal["transitions"][-4:]
            self.assertEqual(
                [
                    (transition["feature"], transition["state"])
                    for transition in cleanup
                ],
                [
                    ("cursor", "hidden"),
                    ("bracketed_paste", "disabled"),
                    ("alternate_screen", "left"),
                    ("cursor", "shown"),
                ],
            )
            raw = (evidence / "raw.bin").read_bytes()
            self.assertEqual(
                raw[cleanup[0]["raw_start"] : cleanup[-1]["raw_end"]],
                b"\x1b[?25l\x1b[?2004l\x1b[?1049l\x1b[?25h",
            )

            process_cleanup = metadata["cleanup"]
            self.assertTrue(process_cleanup["fds_closed"])
            self.assertTrue(process_cleanup["group_gone"])
            self.assertTrue(process_cleanup["reaped"])
            self.assertEqual(list(workspace.iterdir()), [])
            self.assertEqual(list(home.iterdir()), [])
            self.assertEqual(list(colay_home.iterdir()), [])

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
