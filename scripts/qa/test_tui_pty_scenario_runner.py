#!/usr/bin/env python3
"""Self-tests for the strict Linux/WSL PTY scenario runner."""

from __future__ import annotations

import base64
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


HERE = Path(__file__).resolve().parent
RUNNER = HERE / "tui_pty_scenario_runner.py"
CHILD = HERE / "tui_pty_test_child.py"


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux PTY test")
class TuiPtyScenarioRunnerTests(unittest.TestCase):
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
                        "actions": [
                            {"type": "wait_screen", "absent": ["never emitted"]},
                            {"type": "wait_exit", "exit_code": 0},
                        ],
                        "required_terminal_evidence": {
                            "raw_mode_observed": False,
                            "alternate_screen_entered": False,
                            "alternate_screen_left": False,
                            "bracketed_paste_enabled": False,
                            "bracketed_paste_disabled": False,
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

    def test_runs_strict_scenario_and_emits_replayable_terminal_evidence(self) -> None:
        with tempfile.TemporaryDirectory(prefix="colay-tui-pty-self-test-") as temporary:
            root = Path(temporary).resolve()
            ready = root / "ready.marker"
            release = root / "release.marker"
            evidence = root / "evidence"
            scenario_path = root / "scenario.json"
            child_environment = {
                "LANG": "C.UTF-8",
                "LC_ALL": "C.UTF-8",
                "PATH": "/usr/bin:/bin",
                "QA_READY_PATH": str(ready),
                "QA_RELEASE_PATH": str(release),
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
                            "UTF8_OK",
                            "BASE64_OK",
                            "PASTE_OK",
                            "SIZE=91x33",
                        ],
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
                        "save_as": "released.txt",
                    },
                    {"type": "wait_exit", "exit_code": 0},
                ],
                "required_terminal_evidence": {
                    "raw_mode_observed": True,
                    "alternate_screen_entered": True,
                    "alternate_screen_left": True,
                    "bracketed_paste_enabled": True,
                    "bracketed_paste_disabled": True,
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
            self.assertEqual(metadata["command"]["args"], [str(CHILD)])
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

            terminal = metadata["terminal_evidence"]
            self.assertTrue(terminal["raw_mode_observed"])
            self.assertTrue(terminal["alternate_screen_entered"])
            self.assertTrue(terminal["alternate_screen_left"])
            self.assertTrue(terminal["bracketed_paste_enabled"])
            self.assertTrue(terminal["bracketed_paste_disabled"])
            self.assertTrue(terminal["cursor_shown"])
            self.assertTrue(terminal["restoration_ordered"])
            self.assertTrue(terminal["termios_restored"])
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
