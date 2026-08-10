#!/usr/bin/env python3
"""Run a strict, replayable Linux TUI scenario inside a real PTY.

The child receives only the environment explicitly present in the scenario.
Commands are always passed as an executable plus a separated argument vector;
this module never invokes a shell.
"""

from __future__ import annotations

import argparse
import base64
import binascii
import codecs
import errno
import fcntl
import hashlib
import json
import os
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import termios
import time
import unicodedata
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable


SCHEMA_VERSION = "colay.tui-pty-scenario.v1"
EVIDENCE_SCHEMA_VERSION = "colay.tui-pty-evidence.v1"
BRACKETED_PASTE_START = b"\x1b[200~"
BRACKETED_PASTE_END = b"\x1b[201~"
ALTERNATE_SCREEN_ENTER = b"\x1b[?1049h"
ALTERNATE_SCREEN_LEAVE = b"\x1b[?1049l"
BRACKETED_PASTE_ENABLE = b"\x1b[?2004h"
BRACKETED_PASTE_DISABLE = b"\x1b[?2004l"
SHOW_CURSOR = b"\x1b[?25h"
NAME_PATTERN = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}\Z")
ENVIRONMENT_PATTERN = re.compile(r"[A-Za-z_][A-Za-z0-9_]*\Z")
MAX_SCENARIO_BYTES = 1024 * 1024
MAX_ACTIONS = 256
MAX_TIMEOUT_MS = 600_000


class ScenarioError(RuntimeError):
    """A scenario or PTY contract was violated."""


def utc_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def sha256_bytes(payload: bytes) -> str:
    return hashlib.sha256(payload).hexdigest()


def require_object(
    value: Any,
    *,
    allowed: set[str],
    required: set[str],
    context: str,
) -> dict[str, Any]:
    if not isinstance(value, dict):
        raise ScenarioError(f"{context} must be an object")
    keys = set(value)
    unknown = sorted(keys - allowed)
    missing = sorted(required - keys)
    if unknown:
        raise ScenarioError(f"{context} has unknown fields: {', '.join(unknown)}")
    if missing:
        raise ScenarioError(f"{context} is missing fields: {', '.join(missing)}")
    return value


def require_integer(value: Any, minimum: int, maximum: int, context: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ScenarioError(f"{context} must be an integer")
    if not minimum <= value <= maximum:
        raise ScenarioError(f"{context} must be between {minimum} and {maximum}")
    return value


def require_string(value: Any, context: str, *, allow_empty: bool = False) -> str:
    if not isinstance(value, str):
        raise ScenarioError(f"{context} must be a string")
    if not allow_empty and not value:
        raise ScenarioError(f"{context} must not be empty")
    if "\0" in value:
        raise ScenarioError(f"{context} must not contain NUL")
    return value


def require_string_list(value: Any, context: str) -> list[str]:
    if not isinstance(value, list):
        raise ScenarioError(f"{context} must be an array")
    return [require_string(item, f"{context}[{index}]") for index, item in enumerate(value)]


def resolved_absolute_path(value: Any, context: str, *, must_exist: bool) -> Path:
    raw = require_string(value, context)
    path = Path(raw)
    if not path.is_absolute():
        raise ScenarioError(f"{context} must be absolute")
    try:
        return path.resolve(strict=must_exist)
    except OSError as error:
        raise ScenarioError(f"{context} cannot be resolved: {error}") from error


def path_is_below(path: Path, roots: list[Path]) -> bool:
    return any(path == root or root in path.parents for root in roots)


def checked_scenario_path(value: Any, roots: list[Path], context: str) -> Path:
    path = resolved_absolute_path(value, context, must_exist=False)
    if not path_is_below(path, roots):
        raise ScenarioError(f"{context} is outside path_allowlist")
    return path


def action_timeout(action: dict[str, Any], default_timeout_ms: int) -> float:
    milliseconds = action.get("timeout_ms", default_timeout_ms)
    return require_integer(milliseconds, 1, MAX_TIMEOUT_MS, "action timeout_ms") / 1000


def validate_action(
    raw: Any,
    *,
    index: int,
    roots: list[Path],
    default_timeout_ms: int,
    saved_screens: set[str],
) -> dict[str, Any]:
    action = require_object(
        raw,
        allowed={
            "type",
            "path",
            "condition",
            "contains",
            "absent",
            "save_as",
            "timeout_ms",
            "text",
            "data",
            "columns",
            "rows",
            "content_utf8",
            "exit_code",
        },
        required={"type"},
        context=f"actions[{index}]",
    )
    kind = require_string(action["type"], f"actions[{index}].type")
    allowed_by_kind = {
        "wait_screen": {"type", "contains", "absent", "save_as", "timeout_ms"},
        "wait_path": {"type", "path", "condition", "timeout_ms"},
        "write_utf8": {"type", "text"},
        "write_base64": {"type", "data"},
        "bracketed_paste": {"type", "text"},
        "resize": {"type", "columns", "rows"},
        "create_release": {"type", "path", "content_utf8"},
        "assert_alive": {"type"},
        "wait_exit": {"type", "exit_code", "timeout_ms"},
    }
    if kind not in allowed_by_kind:
        raise ScenarioError(f"actions[{index}].type is unsupported: {kind}")
    extra = sorted(set(action) - allowed_by_kind[kind])
    if extra:
        raise ScenarioError(
            f"actions[{index}] has fields invalid for {kind}: {', '.join(extra)}"
        )

    if kind == "wait_screen":
        contains = require_string_list(
            action.get("contains", []), f"actions[{index}].contains"
        )
        absent = require_string_list(action.get("absent", []), f"actions[{index}].absent")
        if not contains:
            raise ScenarioError(
                f"actions[{index}] needs at least one positive contains value"
            )
        if "timeout_ms" in action:
            action_timeout(action, default_timeout_ms)
        if "save_as" in action:
            name = require_string(action["save_as"], f"actions[{index}].save_as")
            if Path(name).name != name or not name.endswith(".txt"):
                raise ScenarioError(
                    f"actions[{index}].save_as must be a .txt basename"
                )
            if name in saved_screens:
                raise ScenarioError(f"duplicate screen artifact name: {name}")
            saved_screens.add(name)
    elif kind == "wait_path":
        checked_scenario_path(action.get("path"), roots, f"actions[{index}].path")
        if action.get("condition") not in {"exists", "nonempty", "absent"}:
            raise ScenarioError(
                f"actions[{index}].condition must be exists, nonempty, or absent"
            )
        if "timeout_ms" in action:
            action_timeout(action, default_timeout_ms)
    elif kind == "write_utf8":
        require_string(action.get("text"), f"actions[{index}].text", allow_empty=True)
    elif kind == "write_base64":
        encoded = require_string(action.get("data"), f"actions[{index}].data", allow_empty=True)
        try:
            base64.b64decode(encoded, validate=True)
        except (binascii.Error, ValueError) as error:
            raise ScenarioError(f"actions[{index}].data is not strict base64") from error
    elif kind == "bracketed_paste":
        require_string(action.get("text"), f"actions[{index}].text", allow_empty=True)
    elif kind == "resize":
        require_integer(action.get("columns"), 1, 1000, f"actions[{index}].columns")
        require_integer(action.get("rows"), 1, 500, f"actions[{index}].rows")
    elif kind == "create_release":
        checked_scenario_path(action.get("path"), roots, f"actions[{index}].path")
        require_string(
            action.get("content_utf8"),
            f"actions[{index}].content_utf8",
            allow_empty=True,
        )
    elif kind == "wait_exit":
        require_integer(
            action.get("exit_code"), -255, 255, f"actions[{index}].exit_code"
        )
        if "timeout_ms" in action:
            action_timeout(action, default_timeout_ms)
    return action


def load_scenario(path: Path) -> tuple[dict[str, Any], str]:
    if not path.is_absolute():
        raise ScenarioError("--scenario must be an absolute path")
    try:
        payload = path.read_bytes()
    except OSError as error:
        raise ScenarioError(f"cannot read scenario: {error}") from error
    if len(payload) > MAX_SCENARIO_BYTES:
        raise ScenarioError("scenario exceeds the 1 MiB limit")
    try:
        raw = json.loads(payload)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise ScenarioError(f"scenario is not valid UTF-8 JSON: {error}") from error
    scenario = require_object(
        raw,
        allowed={
            "schema_version",
            "name",
            "executable",
            "args",
            "cwd",
            "environment",
            "environment_allowlist",
            "path_allowlist",
            "terminal",
            "default_timeout_ms",
            "actions",
            "required_terminal_evidence",
        },
        required={
            "schema_version",
            "name",
            "executable",
            "args",
            "cwd",
            "environment",
            "environment_allowlist",
            "path_allowlist",
            "terminal",
            "default_timeout_ms",
            "actions",
            "required_terminal_evidence",
        },
        context="scenario",
    )
    if scenario["schema_version"] != SCHEMA_VERSION:
        raise ScenarioError(f"unsupported schema_version: {scenario['schema_version']!r}")
    name = require_string(scenario["name"], "name")
    if NAME_PATTERN.fullmatch(name) is None:
        raise ScenarioError("name must contain only ASCII letters, digits, '.', '_', or '-'")

    executable = resolved_absolute_path(
        scenario["executable"], "executable", must_exist=True
    )
    if not executable.is_file() or not os.access(executable, os.X_OK):
        raise ScenarioError("executable must be an executable regular file")
    scenario["executable"] = str(executable)
    args = require_string_list(scenario["args"], "args")
    if len(args) > 128:
        raise ScenarioError("args exceeds 128 entries")
    cwd = resolved_absolute_path(scenario["cwd"], "cwd", must_exist=True)
    if not cwd.is_dir():
        raise ScenarioError("cwd must be a directory")
    scenario["cwd"] = str(cwd)

    environment = require_object(
        scenario["environment"],
        allowed=set(scenario["environment"] if isinstance(scenario["environment"], dict) else []),
        required=set(),
        context="environment",
    )
    allowlist = require_string_list(
        scenario["environment_allowlist"], "environment_allowlist"
    )
    if len(allowlist) != len(set(allowlist)):
        raise ScenarioError("environment_allowlist contains duplicates")
    for key in allowlist:
        if ENVIRONMENT_PATTERN.fullmatch(key) is None:
            raise ScenarioError(f"invalid environment_allowlist name: {key!r}")
    unknown_environment = sorted(set(environment) - set(allowlist))
    if unknown_environment:
        raise ScenarioError(
            "environment contains non-allowlisted keys: " + ", ".join(unknown_environment)
        )
    for key, value in environment.items():
        if ENVIRONMENT_PATTERN.fullmatch(key) is None:
            raise ScenarioError(f"invalid environment name: {key!r}")
        require_string(value, f"environment.{key}", allow_empty=True)

    raw_roots = require_string_list(scenario["path_allowlist"], "path_allowlist")
    if not raw_roots:
        raise ScenarioError("path_allowlist must not be empty")
    roots = [
        resolved_absolute_path(root, f"path_allowlist[{index}]", must_exist=True)
        for index, root in enumerate(raw_roots)
    ]
    if not all(root.is_dir() for root in roots):
        raise ScenarioError("every path_allowlist entry must be a directory")
    scenario["path_allowlist"] = [str(root) for root in roots]

    terminal = require_object(
        scenario["terminal"],
        allowed={"columns", "rows"},
        required={"columns", "rows"},
        context="terminal",
    )
    require_integer(terminal["columns"], 1, 1000, "terminal.columns")
    require_integer(terminal["rows"], 1, 500, "terminal.rows")
    default_timeout_ms = require_integer(
        scenario["default_timeout_ms"], 1, MAX_TIMEOUT_MS, "default_timeout_ms"
    )

    evidence = require_object(
        scenario["required_terminal_evidence"],
        allowed={
            "raw_mode_observed",
            "alternate_screen_entered",
            "alternate_screen_left",
            "bracketed_paste_enabled",
            "bracketed_paste_disabled",
            "cursor_shown",
            "restoration_ordered",
            "termios_restored",
        },
        required={
            "raw_mode_observed",
            "alternate_screen_entered",
            "alternate_screen_left",
            "bracketed_paste_enabled",
            "bracketed_paste_disabled",
            "cursor_shown",
            "restoration_ordered",
            "termios_restored",
        },
        context="required_terminal_evidence",
    )
    if not all(isinstance(value, bool) for value in evidence.values()):
        raise ScenarioError("required_terminal_evidence values must be booleans")

    raw_actions = scenario["actions"]
    if not isinstance(raw_actions, list) or not 1 <= len(raw_actions) <= MAX_ACTIONS:
        raise ScenarioError(f"actions must contain between 1 and {MAX_ACTIONS} entries")
    saved_screens: set[str] = set()
    actions = [
        validate_action(
            action,
            index=index,
            roots=roots,
            default_timeout_ms=default_timeout_ms,
            saved_screens=saved_screens,
        )
        for index, action in enumerate(raw_actions)
    ]
    exit_indexes = [index for index, action in enumerate(actions) if action["type"] == "wait_exit"]
    if exit_indexes != [len(actions) - 1]:
        raise ScenarioError("wait_exit must appear exactly once as the final action")
    return scenario, sha256_bytes(payload)


def cell_width(character: str) -> int:
    if unicodedata.combining(character) or character in ("\ufe0e", "\ufe0f"):
        return 0
    if unicodedata.east_asian_width(character) in ("W", "F"):
        return 2
    return 1


class TerminalScreen:
    """Small VT screen model sufficient for Crossterm/Ratatui evidence waits."""

    def __init__(self, columns: int, rows: int) -> None:
        self.columns = columns
        self.rows = rows
        self.grid = [[" " for _ in range(columns)] for _ in range(rows)]
        self.row = 0
        self.column = 0
        self.saved = (0, 0)
        self.scroll_top = 0
        self.scroll_bottom = rows - 1
        self.state = "normal"
        self.sequence = bytearray()
        self.decoder = codecs.getincrementaldecoder("utf-8")("replace")

    def resize(self, columns: int, rows: int) -> None:
        resized = [[" " for _ in range(columns)] for _ in range(rows)]
        for row in range(min(rows, self.rows)):
            for column in range(min(columns, self.columns)):
                resized[row][column] = self.grid[row][column]
        self.columns = columns
        self.rows = rows
        self.grid = resized
        self.row = min(self.row, rows - 1)
        self.column = min(self.column, columns - 1)
        self.scroll_top = 0
        self.scroll_bottom = rows - 1

    def clear(self) -> None:
        self.grid = [[" " for _ in range(self.columns)] for _ in range(self.rows)]
        self.row = 0
        self.column = 0

    def _scroll_up(self, count: int = 1) -> None:
        for _ in range(max(1, count)):
            del self.grid[self.scroll_top]
            self.grid.insert(self.scroll_bottom, [" " for _ in range(self.columns)])

    def _scroll_down(self, count: int = 1) -> None:
        for _ in range(max(1, count)):
            del self.grid[self.scroll_bottom]
            self.grid.insert(self.scroll_top, [" " for _ in range(self.columns)])

    def _line_feed(self) -> None:
        if self.row == self.scroll_bottom:
            self._scroll_up()
        else:
            self.row = min(self.rows - 1, self.row + 1)

    def _put(self, character: str) -> None:
        width = cell_width(character)
        if width == 0:
            prior = self.column - 1
            while prior >= 0 and self.grid[self.row][prior] == "":
                prior -= 1
            if prior >= 0:
                self.grid[self.row][prior] += character
            return
        if self.column >= self.columns:
            self.column = 0
            self._line_feed()
        if width == 2 and self.column == self.columns - 1:
            self.column = 0
            self._line_feed()
        self.grid[self.row][self.column] = character
        if width == 2 and self.column + 1 < self.columns:
            self.grid[self.row][self.column + 1] = ""
        self.column += width

    @staticmethod
    def _parameters(raw: str) -> list[int]:
        while raw and raw[0] in "?><!":
            raw = raw[1:]
        if not raw:
            return []
        values = []
        for item in raw.split(";"):
            item = item.split(":", 1)[0]
            try:
                values.append(int(item) if item else 0)
            except ValueError:
                values.append(0)
        return values

    def _csi(self, raw: str, final: str) -> None:
        private = raw.startswith("?")
        values = self._parameters(raw)
        first = values[0] if values and values[0] else 1
        if final in ("H", "f"):
            row = values[0] if values and values[0] else 1
            column = values[1] if len(values) > 1 and values[1] else 1
            self.row = min(self.rows - 1, max(0, row - 1))
            self.column = min(self.columns - 1, max(0, column - 1))
        elif final == "A":
            self.row = max(0, self.row - first)
        elif final == "B":
            self.row = min(self.rows - 1, self.row + first)
        elif final == "C":
            self.column = min(self.columns - 1, self.column + first)
        elif final == "D":
            self.column = max(0, self.column - first)
        elif final == "E":
            self.row = min(self.rows - 1, self.row + first)
            self.column = 0
        elif final == "F":
            self.row = max(0, self.row - first)
            self.column = 0
        elif final in ("G", "`"):
            self.column = min(self.columns - 1, max(0, first - 1))
        elif final == "d":
            self.row = min(self.rows - 1, max(0, first - 1))
        elif final == "J":
            mode = values[0] if values else 0
            if mode in (2, 3):
                self.clear()
            elif mode == 0:
                for column in range(self.column, self.columns):
                    self.grid[self.row][column] = " "
                for row in range(self.row + 1, self.rows):
                    self.grid[row] = [" " for _ in range(self.columns)]
            elif mode == 1:
                for row in range(self.row):
                    self.grid[row] = [" " for _ in range(self.columns)]
                for column in range(self.column + 1):
                    self.grid[self.row][column] = " "
        elif final == "K":
            mode = values[0] if values else 0
            start, end = (
                (self.column, self.columns)
                if mode == 0
                else (0, self.column + 1)
                if mode == 1
                else (0, self.columns)
            )
            for column in range(start, end):
                self.grid[self.row][column] = " "
        elif final == "P":
            count = min(first, self.columns - self.column)
            line = self.grid[self.row]
            self.grid[self.row] = (
                line[: self.column] + line[self.column + count :] + [" " for _ in range(count)]
            )[: self.columns]
        elif final == "@":
            count = min(first, self.columns - self.column)
            line = self.grid[self.row]
            self.grid[self.row] = (
                line[: self.column]
                + [" " for _ in range(count)]
                + line[self.column : self.columns - count]
            )[: self.columns]
        elif final == "X":
            for column in range(self.column, min(self.columns, self.column + first)):
                self.grid[self.row][column] = " "
        elif final == "L":
            for _ in range(first):
                if self.scroll_top <= self.row <= self.scroll_bottom:
                    self.grid.insert(self.row, [" " for _ in range(self.columns)])
                    del self.grid[self.scroll_bottom + 1]
        elif final == "M":
            for _ in range(first):
                if self.scroll_top <= self.row <= self.scroll_bottom:
                    del self.grid[self.row]
                    self.grid.insert(self.scroll_bottom, [" " for _ in range(self.columns)])
        elif final == "S":
            self._scroll_up(first)
        elif final == "T":
            self._scroll_down(first)
        elif final == "r":
            top = values[0] if values and values[0] else 1
            bottom = values[1] if len(values) > 1 and values[1] else self.rows
            self.scroll_top = min(self.rows - 1, max(0, top - 1))
            self.scroll_bottom = min(self.rows - 1, max(self.scroll_top, bottom - 1))
            self.row = 0
            self.column = 0
        elif final == "s":
            self.saved = (self.row, self.column)
        elif final == "u":
            self.row, self.column = self.saved
        elif final in ("h", "l") and private and "1049" in raw and final == "h":
            self.clear()

    def feed(self, data: bytes) -> None:
        printable = bytearray()

        def flush() -> None:
            if printable:
                for character in self.decoder.decode(bytes(printable), final=False):
                    self._put(character)
                printable.clear()

        for byte in data:
            if self.state == "normal":
                if byte == 0x1B:
                    flush()
                    self.state = "escape"
                elif byte < 0x20 or byte == 0x7F:
                    flush()
                    if byte == 0x0D:
                        self.column = 0
                    elif byte in (0x0A, 0x0B, 0x0C):
                        self._line_feed()
                    elif byte == 0x08:
                        self.column = max(0, self.column - 1)
                    elif byte == 0x09:
                        self.column = min(
                            self.columns - 1, ((self.column // 8) + 1) * 8
                        )
                else:
                    printable.append(byte)
            elif self.state == "escape":
                if byte == ord("["):
                    self.sequence.clear()
                    self.state = "csi"
                elif byte == ord("]"):
                    self.state = "osc"
                elif byte in (ord("("), ord(")"), ord("*"), ord("+")):
                    self.state = "escape-one"
                elif byte == ord("7"):
                    self.saved = (self.row, self.column)
                    self.state = "normal"
                elif byte == ord("8"):
                    self.row, self.column = self.saved
                    self.state = "normal"
                elif byte == ord("D"):
                    self._line_feed()
                    self.state = "normal"
                elif byte == ord("E"):
                    self.column = 0
                    self._line_feed()
                    self.state = "normal"
                elif byte == ord("M"):
                    if self.row == self.scroll_top:
                        self._scroll_down()
                    else:
                        self.row = max(0, self.row - 1)
                    self.state = "normal"
                elif byte == ord("c"):
                    self.clear()
                    self.state = "normal"
                else:
                    self.state = "normal"
            elif self.state == "escape-one":
                self.state = "normal"
            elif self.state == "csi":
                if 0x40 <= byte <= 0x7E:
                    self._csi(self.sequence.decode("ascii", "ignore"), chr(byte))
                    self.sequence.clear()
                    self.state = "normal"
                else:
                    self.sequence.append(byte)
            elif self.state == "osc":
                if byte == 0x07:
                    self.state = "normal"
                elif byte == 0x1B:
                    self.state = "osc-escape"
            elif self.state == "osc-escape":
                self.state = "normal" if byte == ord("\\") else "osc"
        flush()

    def snapshot(self) -> str:
        lines = ["".join(cell for cell in row if cell != "").rstrip() for row in self.grid]
        while lines and not lines[-1]:
            lines.pop()
        return "\n".join(lines) + ("\n" if lines else "")


def serial_termios(value: list[Any] | None) -> list[Any] | None:
    if value is None:
        return None
    result: list[Any] = []
    for item in value:
        if isinstance(item, list):
            result.append([part.hex() if isinstance(part, bytes) else part for part in item])
        else:
            result.append(item)
    return result


class PtySession:
    def __init__(self, scenario: dict[str, Any]) -> None:
        columns = scenario["terminal"]["columns"]
        rows = scenario["terminal"]["rows"]
        self.screen = TerminalScreen(columns, rows)
        self.raw = bytearray()
        self.chunks: list[dict[str, Any]] = []
        self.started_ns = time.monotonic_ns()
        self.master, self.slave = pty.openpty()
        self.closed = False
        self._set_window(columns, rows, signal_child=False)
        self.termios_before = termios.tcgetattr(self.slave)
        self.termios_raw: list[Any] | None = None
        self.termios_after: list[Any] | None = None

        def child_setup() -> None:
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        command = [scenario["executable"], *scenario["args"]]
        try:
            self.process = subprocess.Popen(
                command,
                cwd=scenario["cwd"],
                env=dict(scenario["environment"]),
                stdin=self.slave,
                stdout=self.slave,
                stderr=self.slave,
                close_fds=True,
                preexec_fn=child_setup,
            )
        except Exception:
            os.close(self.master)
            os.close(self.slave)
            self.closed = True
            raise
        os.set_blocking(self.master, False)

    def offset_ns(self) -> int:
        return time.monotonic_ns() - self.started_ns

    def _observe_termios(self) -> None:
        try:
            current = termios.tcgetattr(self.slave)
        except termios.error:
            return
        if current != self.termios_before and self.termios_raw is None:
            self.termios_raw = current

    def _record_chunk(self, payload: bytes) -> None:
        start = len(self.raw)
        self.raw.extend(payload)
        end = len(self.raw)
        self.chunks.append(
            {
                "sequence": len(self.chunks) + 1,
                "captured_at_utc": utc_now(),
                "offset_ns": self.offset_ns(),
                "raw_start": start,
                "raw_end": end,
                "sha256": sha256_bytes(payload),
            }
        )
        self.screen.feed(payload)

    def pump(self, duration: float = 0.05) -> None:
        deadline = time.monotonic() + duration
        first = True
        while first or time.monotonic() < deadline:
            first = False
            self._observe_termios()
            remaining = max(0.0, deadline - time.monotonic())
            readable, _, _ = select.select([self.master], [], [], min(0.02, remaining))
            if not readable:
                if remaining <= 0:
                    break
                continue
            try:
                payload = os.read(self.master, 65536)
            except BlockingIOError:
                continue
            except OSError as error:
                if error.errno == errno.EIO:
                    break
                raise
            if not payload:
                break
            self._record_chunk(payload)
        self._observe_termios()

    def wait_for(
        self,
        predicate: Callable[[], bool],
        *,
        label: str,
        timeout: float,
    ) -> None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.pump(0.05)
            if predicate():
                return
            status = self.process.poll()
            if status is not None:
                raise ScenarioError(f"{label}: child exited early with {status}")
        raise ScenarioError(f"{label}: timed out")

    def assert_alive(self) -> None:
        self.pump(0.02)
        status = self.process.poll()
        if status is not None:
            raise ScenarioError(f"child exited early with {status}")

    def write(self, payload: bytes) -> None:
        self.assert_alive()
        offset = 0
        while offset < len(payload):
            offset += os.write(self.master, payload[offset:])

    def _set_window(self, columns: int, rows: int, *, signal_child: bool = True) -> None:
        packed = struct.pack("HHHH", rows, columns, 0, 0)
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, packed)
        self.screen.resize(columns, rows)
        if signal_child and hasattr(self, "process") and self.process.poll() is None:
            os.killpg(self.process.pid, signal.SIGWINCH)

    def resize(self, columns: int, rows: int) -> None:
        self.assert_alive()
        self._set_window(columns, rows)

    def wait_exit(self, *, expected: int, timeout: float) -> int:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.pump(0.05)
            status = self.process.poll()
            if status is not None:
                self.pump(0.20)
                self.termios_after = termios.tcgetattr(self.slave)
                if status != expected:
                    raise ScenarioError(
                        f"child exit code {status} did not match expected {expected}"
                    )
                return status
        raise ScenarioError("wait_exit: timed out")

    def stop_if_running(self) -> None:
        if self.process.poll() is not None:
            self.pump(0.10)
        else:
            try:
                os.killpg(self.process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                self.process.wait(timeout=1)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(self.process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                self.process.wait(timeout=1)
            self.pump(0.10)
        if self.termios_after is None:
            try:
                self.termios_after = termios.tcgetattr(self.slave)
            except termios.error:
                self.termios_after = None

    def close(self) -> None:
        if self.closed:
            return
        self.stop_if_running()
        os.close(self.master)
        os.close(self.slave)
        self.closed = True


def path_condition(path: Path, condition: str) -> bool:
    if condition == "absent":
        return not path.exists() and not path.is_symlink()
    if condition == "exists":
        return path.exists()
    try:
        return path.is_file() and path.stat().st_size > 0
    except OSError:
        return False


def write_exclusive(path: Path, payload: bytes) -> None:
    if not path.parent.is_dir():
        raise ScenarioError(f"release parent does not exist: {path.parent}")
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW
    try:
        descriptor = os.open(path, flags, 0o600)
    except OSError as error:
        raise ScenarioError(f"cannot create release file {path}: {error}") from error
    try:
        offset = 0
        while offset < len(payload):
            offset += os.write(descriptor, payload[offset:])
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def write_new_file(path: Path, payload: bytes, mode: int = 0o600) -> None:
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW
    descriptor = os.open(path, flags, mode)
    try:
        offset = 0
        while offset < len(payload):
            offset += os.write(descriptor, payload[offset:])
    finally:
        os.close(descriptor)


def save_screen(evidence_dir: Path, name: str, screen: str) -> dict[str, Any]:
    relative = Path("screens") / name
    payload = screen.encode("utf-8")
    write_new_file(evidence_dir / relative, payload)
    return {"path": relative.as_posix(), "bytes": len(payload), "sha256": sha256_bytes(payload)}


def run_action(
    session: PtySession,
    action: dict[str, Any],
    *,
    roots: list[Path],
    default_timeout_ms: int,
    evidence_dir: Path,
) -> dict[str, Any] | None:
    kind = action["type"]
    if kind == "wait_screen":
        contains = action.get("contains", [])
        absent = action.get("absent", [])

        def matches() -> bool:
            screen = session.screen.snapshot()
            return all(value in screen for value in contains) and all(
                value not in screen for value in absent
            )

        session.wait_for(
            matches,
            label="wait_screen",
            timeout=action_timeout(action, default_timeout_ms),
        )
        if "save_as" in action:
            return save_screen(evidence_dir, action["save_as"], session.screen.snapshot())
    elif kind == "wait_path":
        path = checked_scenario_path(action["path"], roots, "wait_path.path")
        session.wait_for(
            lambda: path_condition(path, action["condition"]),
            label=f"wait_path {action['condition']}",
            timeout=action_timeout(action, default_timeout_ms),
        )
    elif kind == "write_utf8":
        session.write(action["text"].encode("utf-8"))
    elif kind == "write_base64":
        session.write(base64.b64decode(action["data"], validate=True))
    elif kind == "bracketed_paste":
        session.write(
            BRACKETED_PASTE_START + action["text"].encode("utf-8") + BRACKETED_PASTE_END
        )
    elif kind == "resize":
        session.resize(action["columns"], action["rows"])
    elif kind == "create_release":
        path = checked_scenario_path(action["path"], roots, "create_release.path")
        write_exclusive(path, action["content_utf8"].encode("utf-8"))
    elif kind == "assert_alive":
        session.assert_alive()
    elif kind == "wait_exit":
        session.wait_exit(
            expected=action["exit_code"],
            timeout=action_timeout(action, default_timeout_ms),
        )
    else:
        raise ScenarioError(f"unsupported action at runtime: {kind}")
    return None


def terminal_evidence(session: PtySession) -> dict[str, Any]:
    raw = bytes(session.raw)
    protocol_offsets = {
        "alternate_screen_entered": raw.find(ALTERNATE_SCREEN_ENTER),
        "alternate_screen_left": raw.rfind(ALTERNATE_SCREEN_LEAVE),
        "bracketed_paste_enabled": raw.find(BRACKETED_PASTE_ENABLE),
        "bracketed_paste_disabled": raw.rfind(BRACKETED_PASTE_DISABLE),
        "cursor_shown": raw.rfind(SHOW_CURSOR),
    }
    protocol_offsets = {
        key: value if value >= 0 else None for key, value in protocol_offsets.items()
    }
    restoration_offsets = (
        protocol_offsets["alternate_screen_entered"],
        protocol_offsets["bracketed_paste_enabled"],
        protocol_offsets["bracketed_paste_disabled"],
        protocol_offsets["alternate_screen_left"],
        protocol_offsets["cursor_shown"],
    )
    restoration_ordered = all(offset is not None for offset in restoration_offsets) and (
        restoration_offsets[0] < restoration_offsets[3]
        and restoration_offsets[1] < restoration_offsets[2]
        and restoration_offsets[2] < restoration_offsets[3] < restoration_offsets[4]
    )
    return {
        "raw_mode_observed": session.termios_raw is not None,
        "alternate_screen_entered": protocol_offsets["alternate_screen_entered"] is not None,
        "alternate_screen_left": protocol_offsets["alternate_screen_left"] is not None,
        "bracketed_paste_enabled": protocol_offsets["bracketed_paste_enabled"] is not None,
        "bracketed_paste_disabled": protocol_offsets["bracketed_paste_disabled"] is not None,
        "cursor_shown": protocol_offsets["cursor_shown"] is not None,
        "restoration_ordered": restoration_ordered,
        "termios_restored": session.termios_after == session.termios_before,
        "protocol_offsets": protocol_offsets,
        "termios_before": serial_termios(session.termios_before),
        "termios_raw": serial_termios(session.termios_raw),
        "termios_after": serial_termios(session.termios_after),
    }


def canonical_json(value: Any) -> bytes:
    return (json.dumps(value, ensure_ascii=False, indent=2, sort_keys=True) + "\n").encode(
        "utf-8"
    )


def write_artifacts(
    evidence_dir: Path,
    *,
    session: PtySession,
    metadata: dict[str, Any],
) -> None:
    raw = bytes(session.raw)
    chunks_payload = b"".join(
        (json.dumps(chunk, ensure_ascii=False, sort_keys=True) + "\n").encode("utf-8")
        for chunk in session.chunks
    )
    screen_payload = session.screen.snapshot().encode("utf-8")
    write_new_file(evidence_dir / "raw.bin", raw)
    write_new_file(evidence_dir / "raw-chunks.jsonl", chunks_payload)
    write_new_file(evidence_dir / "screen-final.txt", screen_payload)
    metadata["artifacts"] = {
        "raw": {"path": "raw.bin", "bytes": len(raw), "sha256": sha256_bytes(raw)},
        "raw_timestamps": {
            "path": "raw-chunks.jsonl",
            "bytes": len(chunks_payload),
            "sha256": sha256_bytes(chunks_payload),
        },
        "final_screen": {
            "path": "screen-final.txt",
            "bytes": len(screen_payload),
            "sha256": sha256_bytes(screen_payload),
        },
    }
    write_new_file(evidence_dir / "meta.json", canonical_json(metadata))


def prepare_evidence_directory(path: Path) -> Path:
    if not path.is_absolute():
        raise ScenarioError("--evidence-dir must be an absolute path")
    if path.exists():
        raise ScenarioError("--evidence-dir already exists")
    if not path.parent.is_dir():
        raise ScenarioError("--evidence-dir parent must already exist")
    path.mkdir(mode=0o700)
    (path / "screens").mkdir(mode=0o700)
    return path.resolve(strict=True)


def run_scenario(
    scenario_path: Path,
    evidence_dir: Path,
) -> dict[str, Any]:
    scenario, scenario_sha256 = load_scenario(scenario_path)
    evidence_dir = prepare_evidence_directory(evidence_dir)
    roots = [Path(root) for root in scenario["path_allowlist"]]
    started_at = utc_now()
    started_ns = time.monotonic_ns()
    metadata: dict[str, Any] = {
        "schema_version": EVIDENCE_SCHEMA_VERSION,
        "scenario_schema_version": scenario["schema_version"],
        "scenario_name": scenario["name"],
        "scenario_sha256": scenario_sha256,
        "status": "running",
        "started_at_utc": started_at,
        "command": {
            "executable": scenario["executable"],
            "args": scenario["args"],
            "cwd": scenario["cwd"],
            "environment_keys": sorted(scenario["environment"]),
        },
        "initial_terminal": dict(scenario["terminal"]),
        "actions": [],
    }
    session: PtySession | None = None
    failure: Exception | None = None
    try:
        session = PtySession(scenario)
        for index, action in enumerate(scenario["actions"]):
            session.pump(0.0)
            action_started = time.monotonic_ns()
            record: dict[str, Any] = {
                "index": index,
                "type": action["type"],
                "status": "running",
                "started_offset_ns": action_started - started_ns,
                "raw_start": len(session.raw),
            }
            metadata["actions"].append(record)
            try:
                screen_artifact = run_action(
                    session,
                    action,
                    roots=roots,
                    default_timeout_ms=scenario["default_timeout_ms"],
                    evidence_dir=evidence_dir,
                )
                if screen_artifact is not None:
                    record["screen_artifact"] = screen_artifact
                record["status"] = "passed"
            except Exception:
                record["status"] = "failed"
                raise
            finally:
                session.pump(0.0)
                record["raw_end"] = len(session.raw)
                record["finished_offset_ns"] = time.monotonic_ns() - started_ns
                record["duration_ns"] = record["finished_offset_ns"] - record["started_offset_ns"]
        session.stop_if_running()
        actual_evidence = terminal_evidence(session)
        metadata["terminal_evidence"] = actual_evidence
        missing = [
            key
            for key, required in scenario["required_terminal_evidence"].items()
            if required and not actual_evidence[key]
        ]
        if missing:
            raise ScenarioError("required terminal evidence missing: " + ", ".join(missing))
        metadata["exit_code"] = session.process.returncode
        metadata["status"] = "passed"
    except Exception as error:
        failure = error
        metadata["status"] = "failed"
        metadata["error"] = f"{type(error).__name__}: {error}"
        if session is not None:
            session.stop_if_running()
            metadata["terminal_evidence"] = terminal_evidence(session)
            metadata["exit_code"] = session.process.returncode
    finally:
        metadata["finished_at_utc"] = utc_now()
        metadata["duration_ns"] = time.monotonic_ns() - started_ns
        if session is not None:
            try:
                write_artifacts(evidence_dir, session=session, metadata=metadata)
            finally:
                session.close()
    if failure is not None:
        raise ScenarioError(str(failure)) from failure
    return metadata


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scenario", required=True, type=Path)
    parser.add_argument("--evidence-dir", required=True, type=Path)
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    arguments = parse_args(argv)
    try:
        metadata = run_scenario(arguments.scenario, arguments.evidence_dir)
    except ScenarioError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    print(canonical_json(metadata).decode("utf-8"), end="")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
