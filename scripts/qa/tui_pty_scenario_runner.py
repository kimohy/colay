#!/usr/bin/env python3
"""Run a strict, replayable Linux TUI scenario inside a real PTY.

The child receives only the environment explicitly present in the scenario.
Commands are always passed as an executable plus a separated argument vector;
this module never invokes a shell.

``overall_timeout_ms`` starts immediately before the scenario file is opened.
The deadline covers scenario loading and action execution; fail-closed process
cleanup and evidence publication have their own fixed, bounded work budgets.
"""

from __future__ import annotations

import argparse
import base64
import binascii
import codecs
import ctypes
import errno
import fcntl
import hashlib
import json
import os
import pty
import re
import secrets
import select
import signal
import struct
import stat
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
NAME_PATTERN = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}\Z")
ENVIRONMENT_PATTERN = re.compile(r"[A-Za-z_][A-Za-z0-9_]*\Z")
MAX_SCENARIO_BYTES = 1024 * 1024
MAX_ACTIONS = 256
MAX_TIMEOUT_MS = 600_000
MAX_OUTPUT_BYTES = 64 * 1024 * 1024
MAX_OVERALL_TIMEOUT_MS = 600_000
SCENARIO_READ_CHUNK_BYTES = 64 * 1024
MAX_TERMINAL_TRANSITION_RECORDS = 4_096
MAX_RAW_CHUNK_RECORDS_BEFORE_COALESCING = 3_840
MAX_RAW_CHUNK_EVIDENCE_RECORDS = MAX_RAW_CHUNK_RECORDS_BEFORE_COALESCING + MAX_ACTIONS
NANOSECONDS_PER_SECOND = 1_000_000_000
PR_SET_CHILD_SUBREAPER = 36
PR_GET_CHILD_SUBREAPER = 37


class ScenarioError(RuntimeError):
    """A scenario or PTY contract was violated."""


class ScenarioInterrupted(ScenarioError):
    def __init__(self, signum: int) -> None:
        self.signum = signum
        super().__init__(f"interrupted by {signal.Signals(signum).name}")


def reject_json_constant(value: str) -> None:
    raise ScenarioError(f"non-standard JSON constant is forbidden: {value}")


def strict_json_object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise ScenarioError(f"duplicate object key is forbidden: {key!r}")
        result[key] = value
    return result


def reject_lone_surrogates(value: Any, context: str = "$") -> None:
    if isinstance(value, str):
        if any(0xD800 <= ord(character) <= 0xDFFF for character in value):
            raise ScenarioError(f"lone surrogate is forbidden at {context}")
    elif isinstance(value, list):
        for index, item in enumerate(value):
            reject_lone_surrogates(item, f"{context}[{index}]")
    elif isinstance(value, dict):
        for key, item in value.items():
            reject_lone_surrogates(key, f"{context} key")
            reject_lone_surrogates(item, f"{context}.{key}")


def utc_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def sha256_bytes(payload: bytes) -> str:
    return hashlib.sha256(payload).hexdigest()


class ScenarioClock:
    """Single monotonic origin and overall deadline for one scenario."""

    def __init__(self, overall_timeout_ms: int, *, started_ns: int | None = None) -> None:
        self.started_ns = time.monotonic_ns() if started_ns is None else started_ns
        self.overall_deadline_ns = self.started_ns + overall_timeout_ms * 1_000_000

    @staticmethod
    def now_ns() -> int:
        return time.monotonic_ns()

    def offset_ns(self) -> int:
        return self.now_ns() - self.started_ns

    def deadline_after(self, seconds: float, *, respect_overall: bool = True) -> int:
        requested = self.now_ns() + int(seconds * NANOSECONDS_PER_SECOND)
        return min(requested, self.overall_deadline_ns) if respect_overall else requested

    def remaining_seconds(self, deadline_ns: int) -> float:
        return max(0.0, (deadline_ns - self.now_ns()) / NANOSECONDS_PER_SECOND)

    def overall_expired(self) -> bool:
        return self.now_ns() >= self.overall_deadline_ns

    def require_remaining(self) -> None:
        if self.overall_expired():
            raise ScenarioError("overall_timeout_ms exceeded")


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


def require_safe_paste_text(value: Any, context: str) -> str:
    text = require_string(value, context, allow_empty=True)
    for character in text:
        codepoint = ord(character)
        if character == "\x1b" or 0x7F <= codepoint <= 0x9F:
            raise ScenarioError(f"{context} contains unsafe terminal control")
        if codepoint < 0x20 and character not in {"\n", "\t"}:
            raise ScenarioError(f"{context} contains unsafe terminal control")
    return text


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
    raw = require_string(value, context)
    path = Path(os.path.abspath(raw))
    if not Path(raw).is_absolute():
        raise ScenarioError(f"{context} must be absolute")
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
            "fresh",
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
        "wait_screen": {
            "type",
            "contains",
            "absent",
            "fresh",
            "save_as",
            "timeout_ms",
        },
        "wait_path": {"type", "path", "condition", "timeout_ms"},
        "write_utf8": {"type", "text", "timeout_ms"},
        "write_base64": {"type", "data", "timeout_ms"},
        "bracketed_paste": {"type", "text", "timeout_ms"},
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
        if not isinstance(action.get("fresh"), bool):
            raise ScenarioError(f"actions[{index}].fresh must be a boolean")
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
        if "timeout_ms" in action:
            action_timeout(action, default_timeout_ms)
    elif kind == "write_base64":
        encoded = require_string(action.get("data"), f"actions[{index}].data", allow_empty=True)
        try:
            base64.b64decode(encoded, validate=True)
        except (binascii.Error, ValueError) as error:
            raise ScenarioError(f"actions[{index}].data is not strict base64") from error
        if "timeout_ms" in action:
            action_timeout(action, default_timeout_ms)
    elif kind == "bracketed_paste":
        require_safe_paste_text(action.get("text"), f"actions[{index}].text")
        if "timeout_ms" in action:
            action_timeout(action, default_timeout_ms)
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


def read_scenario_payload(path: Path) -> bytes:
    if not path.is_absolute():
        raise ScenarioError("--scenario must be an absolute path")
    flags = os.O_RDONLY | os.O_CLOEXEC | os.O_NONBLOCK
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW
    try:
        descriptor = os.open(path, flags)
    except OSError as error:
        raise ScenarioError(f"cannot open scenario: {error}") from error
    try:
        try:
            status = os.fstat(descriptor)
        except OSError as error:
            raise ScenarioError(f"cannot inspect scenario: {error}") from error
        if not stat.S_ISREG(status.st_mode):
            raise ScenarioError("scenario must be a regular file")
        if status.st_size > MAX_SCENARIO_BYTES:
            raise ScenarioError("scenario exceeds the 1 MiB limit")
        payload = bytearray()
        while len(payload) <= MAX_SCENARIO_BYTES:
            request = min(
                SCENARIO_READ_CHUNK_BYTES,
                MAX_SCENARIO_BYTES + 1 - len(payload),
            )
            try:
                chunk = os.read(descriptor, request)
            except InterruptedError:
                continue
            except OSError as error:
                raise ScenarioError(f"cannot read scenario: {error}") from error
            if not chunk:
                break
            payload.extend(chunk)
        if len(payload) > MAX_SCENARIO_BYTES:
            raise ScenarioError("scenario exceeds the 1 MiB limit")
        return bytes(payload)
    finally:
        os.close(descriptor)


def load_scenario(path: Path) -> tuple[dict[str, Any], str]:
    payload = read_scenario_payload(path)
    try:
        text = payload.decode("utf-8")
        raw = json.loads(
            text,
            object_pairs_hook=strict_json_object,
            parse_constant=reject_json_constant,
        )
        reject_lone_surrogates(raw)
    except RecursionError as error:
        raise ScenarioError("scenario JSON nesting is too deep") from error
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise ScenarioError(f"scenario is not valid UTF-8 JSON: {error}") from error
    except ValueError as error:
        raise ScenarioError(
            "scenario JSON number is outside the supported integer range"
        ) from error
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
            "overall_timeout_ms",
            "max_output_bytes",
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
            "overall_timeout_ms",
            "max_output_bytes",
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
    roots = []
    for index, raw_root in enumerate(raw_roots):
        if not Path(raw_root).is_absolute():
            raise ScenarioError(f"path_allowlist[{index}] must be absolute")
        root = Path(os.path.abspath(raw_root))
        try:
            root_status = os.lstat(root)
        except OSError as error:
            raise ScenarioError(
                f"path_allowlist[{index}] cannot be inspected: {error}"
            ) from error
        if stat.S_ISLNK(root_status.st_mode) or not stat.S_ISDIR(root_status.st_mode):
            raise ScenarioError("every path_allowlist entry must be a real directory")
        roots.append(root)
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
    require_integer(
        scenario["overall_timeout_ms"],
        1,
        MAX_OVERALL_TIMEOUT_MS,
        "overall_timeout_ms",
    )
    require_integer(
        scenario["max_output_bytes"], 1, MAX_OUTPUT_BYTES, "max_output_bytes"
    )

    evidence = require_object(
        scenario["required_terminal_evidence"],
        allowed={
            "raw_mode_observed",
            "alternate_screen_entered",
            "alternate_screen_left",
            "bracketed_paste_enabled",
            "bracketed_paste_disabled",
            "cursor_hidden",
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
            "cursor_hidden",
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
    codepoint = ord(character)
    if (
        unicodedata.combining(character)
        or character in ("\u200d", "\ufe0e", "\ufe0f")
        or 0x1F3FB <= codepoint <= 0x1F3FF
    ):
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
        self.revision = 0
        self.join_next_grapheme = False
        self.alternate_screen = False
        self.primary_state: tuple[Any, ...] | None = None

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

    def _prior_base_column(self) -> int | None:
        prior = self.column - 1
        while prior >= 0 and self.grid[self.row][prior] == "":
            prior -= 1
        return prior if prior >= 0 else None

    def _clear_cell_span(self, column: int) -> None:
        if not 0 <= column < self.columns:
            return
        if self.grid[self.row][column] == "" and column > 0:
            self.grid[self.row][column - 1] = " "
            self.grid[self.row][column] = " "
        elif column + 1 < self.columns and self.grid[self.row][column + 1] == "":
            self.grid[self.row][column] = " "
            self.grid[self.row][column + 1] = " "

    def _enter_alternate_screen(self) -> None:
        if self.alternate_screen:
            return
        self.primary_state = (
            [row.copy() for row in self.grid],
            self.row,
            self.column,
            self.saved,
            self.scroll_top,
            self.scroll_bottom,
        )
        self.alternate_screen = True
        self.clear()

    def _leave_alternate_screen(self) -> None:
        if not self.alternate_screen or self.primary_state is None:
            return
        (
            self.grid,
            self.row,
            self.column,
            self.saved,
            self.scroll_top,
            self.scroll_bottom,
        ) = self.primary_state
        self.primary_state = None
        self.alternate_screen = False

    def _scroll_up(self, count: int = 1) -> None:
        height = self.scroll_bottom - self.scroll_top + 1
        bounded = min(max(1, count), height)
        region = self.grid[self.scroll_top : self.scroll_bottom + 1]
        blanks = [[" " for _ in range(self.columns)] for _ in range(bounded)]
        self.grid[self.scroll_top : self.scroll_bottom + 1] = region[bounded:] + blanks

    def _scroll_down(self, count: int = 1) -> None:
        height = self.scroll_bottom - self.scroll_top + 1
        bounded = min(max(1, count), height)
        region = self.grid[self.scroll_top : self.scroll_bottom + 1]
        blanks = [[" " for _ in range(self.columns)] for _ in range(bounded)]
        self.grid[self.scroll_top : self.scroll_bottom + 1] = blanks + region[: height - bounded]

    def _line_feed(self) -> None:
        if self.row == self.scroll_bottom:
            self._scroll_up()
        else:
            self.row = min(self.rows - 1, self.row + 1)

    def _put(self, character: str) -> None:
        width = cell_width(character)
        if width == 0 or self.join_next_grapheme:
            prior = self._prior_base_column()
            if prior is not None:
                self.grid[self.row][prior] += character
            self.join_next_grapheme = character == "\u200d"
            return
        if self.column >= self.columns:
            self.column = 0
            self._line_feed()
        if width == 2 and self.column == self.columns - 1:
            self.column = 0
            self._line_feed()
        self._clear_cell_span(self.column)
        if width == 2:
            self._clear_cell_span(self.column + 1)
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

    @staticmethod
    def _bounded_repeat(value: int, maximum: int) -> int:
        return min(max(1, value), max(1, maximum))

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
            self.row = max(0, self.row - self._bounded_repeat(first, self.rows))
        elif final == "B":
            self.row = min(
                self.rows - 1, self.row + self._bounded_repeat(first, self.rows)
            )
        elif final == "C":
            self.column = min(
                self.columns - 1,
                self.column + self._bounded_repeat(first, self.columns),
            )
        elif final == "D":
            self.column = max(
                0, self.column - self._bounded_repeat(first, self.columns)
            )
        elif final == "E":
            self.row = min(
                self.rows - 1, self.row + self._bounded_repeat(first, self.rows)
            )
            self.column = 0
        elif final == "F":
            self.row = max(0, self.row - self._bounded_repeat(first, self.rows))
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
            count = self._bounded_repeat(first, self.columns - self.column)
            line = self.grid[self.row]
            self.grid[self.row] = (
                line[: self.column] + line[self.column + count :] + [" " for _ in range(count)]
            )[: self.columns]
        elif final == "@":
            count = self._bounded_repeat(first, self.columns - self.column)
            line = self.grid[self.row]
            self.grid[self.row] = (
                line[: self.column]
                + [" " for _ in range(count)]
                + line[self.column : self.columns - count]
            )[: self.columns]
        elif final == "X":
            count = self._bounded_repeat(first, self.columns - self.column)
            for column in range(self.column, self.column + count):
                self.grid[self.row][column] = " "
        elif final == "L":
            if self.scroll_top <= self.row <= self.scroll_bottom:
                height = self.scroll_bottom - self.row + 1
                bounded = self._bounded_repeat(first, height)
                region = self.grid[self.row : self.scroll_bottom + 1]
                blanks = [[" " for _ in range(self.columns)] for _ in range(bounded)]
                self.grid[self.row : self.scroll_bottom + 1] = (
                    blanks + region[: height - bounded]
                )
        elif final == "M":
            if self.scroll_top <= self.row <= self.scroll_bottom:
                height = self.scroll_bottom - self.row + 1
                bounded = self._bounded_repeat(first, height)
                region = self.grid[self.row : self.scroll_bottom + 1]
                blanks = [[" " for _ in range(self.columns)] for _ in range(bounded)]
                self.grid[self.row : self.scroll_bottom + 1] = (
                    region[bounded:] + blanks
                )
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
        elif final in ("h", "l") and private and 1049 in values:
            if final == "h":
                self._enter_alternate_screen()
            else:
                self._leave_alternate_screen()

    def feed(self, data: bytes) -> None:
        before = self.snapshot()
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
                elif len(self.sequence) < 128:
                    self.sequence.append(byte)
                else:
                    self.sequence.clear()
                    self.state = "normal"
            elif self.state == "osc":
                if byte == 0x07:
                    self.state = "normal"
                elif byte == 0x1B:
                    self.state = "osc-escape"
            elif self.state == "osc-escape":
                self.state = "normal" if byte == ord("\\") else "osc"
        flush()
        if self.snapshot() != before:
            self.revision += 1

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


def control_character_value(value: Any) -> int:
    if isinstance(value, bytes):
        return value[0] if value else 0
    return int(value)


def raw_termios_flags(value: list[Any] | None) -> dict[str, Any]:
    if value is None:
        return {
            "iflag": {},
            "oflag": {},
            "cflag": {},
            "lflag": {},
            "control_chars": {},
            "icanon": None,
            "echo": None,
        }
    input_flags, output_flags, control_flags, local_flags = value[:4]
    control_characters = value[6]
    input_names = (
        "IGNBRK",
        "BRKINT",
        "PARMRK",
        "ISTRIP",
        "INLCR",
        "IGNCR",
        "ICRNL",
        "IXON",
    )
    local_names = ("ECHO", "ECHONL", "ICANON", "ISIG", "IEXTEN")
    input_state = {
        name.lower(): bool(input_flags & int(getattr(termios, name, 0)))
        for name in input_names
    }
    local_state = {
        name.lower(): bool(local_flags & int(getattr(termios, name, 0)))
        for name in local_names
    }
    character_size = control_flags & int(termios.CSIZE)
    return {
        "iflag": input_state,
        "oflag": {"opost": bool(output_flags & termios.OPOST)},
        "cflag": {
            "character_size": character_size,
            "cs8": character_size == int(termios.CS8),
            "parenb": bool(control_flags & termios.PARENB),
        },
        "lflag": local_state,
        "control_chars": {
            "vmin": control_character_value(control_characters[termios.VMIN]),
            "vtime": control_character_value(control_characters[termios.VTIME]),
        },
        # Kept flat for consumers of the first evidence draft.
        "icanon": local_state["icanon"],
        "echo": local_state["echo"],
    }


def is_cfmakeraw_equivalent(flags: dict[str, Any]) -> bool:
    return bool(
        flags["iflag"]
        and not any(flags["iflag"].values())
        and not flags["oflag"]["opost"]
        and flags["cflag"]["cs8"]
        and not flags["cflag"]["parenb"]
        and not any(flags["lflag"].values())
        and flags["control_chars"] == {"vmin": 1, "vtime": 0}
    )


class TerminalModeTracker:
    """Incrementally records every terminal mode transition relevant to cleanup."""

    def __init__(self) -> None:
        self.alternate_screen = False
        self.bracketed_paste = False
        self.cursor_visible = True
        self.transitions: list[dict[str, Any]] = []
        self.transitions_total = 0
        self._transition_summary: dict[tuple[str, str], dict[str, Any]] = {}
        self.state = "normal"
        self.sequence = bytearray()
        self.sequence_start = 0
        self.offset = 0

    def _record(self, parameter: int, enabled: bool, end: int) -> None:
        feature: str
        state: str
        if parameter in {47, 1047, 1049}:
            feature = "alternate_screen"
            state = "entered" if enabled else "left"
            self.alternate_screen = enabled
        elif parameter == 2004:
            feature = "bracketed_paste"
            state = "enabled" if enabled else "disabled"
            self.bracketed_paste = enabled
        elif parameter == 25:
            feature = "cursor"
            state = "shown" if enabled else "hidden"
            self.cursor_visible = enabled
        else:
            return
        self.transitions_total += 1
        sequence = self.transitions_total
        key = (feature, state)
        summary = self._transition_summary.get(key)
        if summary is None:
            first = {
                "sequence": sequence,
                "raw_start": self.sequence_start,
                "raw_end": end,
            }
            summary = {
                "feature": feature,
                "state": state,
                "count": 1,
                "first": first,
                "last": dict(first),
            }
            self._transition_summary[key] = summary
        else:
            summary["count"] += 1
            summary["last"]["sequence"] = sequence
            summary["last"]["raw_start"] = self.sequence_start
            summary["last"]["raw_end"] = end
        if len(self.transitions) < MAX_TERMINAL_TRANSITION_RECORDS:
            self.transitions.append(
                {
                    "sequence": sequence,
                    "feature": feature,
                    "state": state,
                    "raw_start": self.sequence_start,
                    "raw_end": end,
                }
            )

    def transition_summaries(self) -> list[dict[str, Any]]:
        summaries: list[dict[str, Any]] = []
        for feature in ("alternate_screen", "bracketed_paste", "cursor"):
            for state in (
                ("entered", "left")
                if feature == "alternate_screen"
                else ("enabled", "disabled")
                if feature == "bracketed_paste"
                else ("hidden", "shown")
            ):
                summary = self._transition_summary.get((feature, state))
                if summary is not None:
                    summaries.append(
                        {
                            "feature": feature,
                            "state": state,
                            "count": summary["count"],
                            "first": dict(summary["first"]),
                            "last": dict(summary["last"]),
                        }
                    )
        return summaries

    def _finish_csi(self, final: int, end: int) -> None:
        if final not in (ord("h"), ord("l")) or not self.sequence.startswith(b"?"):
            return
        enabled = final == ord("h")
        for raw_parameter in self.sequence[1:].split(b";"):
            try:
                parameter = int(raw_parameter)
            except ValueError:
                continue
            self._record(parameter, enabled, end)

    def feed(self, payload: bytes) -> None:
        for byte in payload:
            current = self.offset
            self.offset += 1
            if self.state == "normal":
                if byte == 0x1B:
                    self.sequence_start = current
                    self.state = "escape"
            elif self.state == "escape":
                if byte == ord("["):
                    self.sequence.clear()
                    self.state = "csi"
                elif byte == 0x1B:
                    self.sequence_start = current
                else:
                    self.state = "normal"
            elif self.state == "csi":
                if 0x40 <= byte <= 0x7E:
                    self._finish_csi(byte, self.offset)
                    self.sequence.clear()
                    self.state = "normal"
                elif len(self.sequence) < 128:
                    self.sequence.append(byte)
                else:
                    self.sequence.clear()
                    self.state = "normal"


class PtySession:
    def __init__(self, scenario: dict[str, Any], clock: ScenarioClock) -> None:
        columns = scenario["terminal"]["columns"]
        rows = scenario["terminal"]["rows"]
        self.clock = clock
        self.screen = TerminalScreen(columns, rows)
        self.terminal_modes = TerminalModeTracker()
        self.last_screen_match_revision = 0
        self.raw = bytearray()
        self.chunks: list[dict[str, Any]] = []
        self._chunk_hashers: list[Any] = []
        self.chunk_capture_count = 0
        self.chunk_records_coalesced = 0
        self._force_new_chunk = True
        self.max_output_bytes = scenario["max_output_bytes"]
        self.output_limit_exceeded = False
        self.master = -1
        self.slave = -1
        self.process: subprocess.Popen[bytes] | None = None
        self.process_group_id: int | None = None
        self.closed = False
        self.cleanup = {
            "term_sent": False,
            "kill_sent": False,
            "root_fallback_term_sent": False,
            "root_fallback_kill_sent": False,
            "group_probe_attempts": 0,
            "group_gone": False,
            "adopted_descendants_reaped": 0,
            "reaped": False,
            "fds_closed": False,
        }
        self.cleanup_complete = False
        self._subreaper_original: bool | None = None
        self.termios_before: list[Any] | None = None
        self.termios_raw: list[Any] | None = None
        self.termios_after: list[Any] | None = None
        parent_process_id = os.getpid()

        def child_setup() -> None:
            libc = ctypes.CDLL(None, use_errno=True)
            if libc.prctl(1, signal.SIGKILL, 0, 0, 0) != 0:
                error_number = ctypes.get_errno()
                raise OSError(error_number, os.strerror(error_number))
            if os.getppid() != parent_process_id:
                os._exit(125)
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        try:
            self._enable_subreaper()
            self.master, self.slave = pty.openpty()
            self._set_window(columns, rows, signal_child=False)
            self.termios_before = termios.tcgetattr(self.slave)
            command = [scenario["executable"], *scenario["args"]]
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
            self.process_group_id = self.process.pid
            os.set_blocking(self.master, False)
        except BaseException as initialization_error:
            try:
                self._rollback_init()
            except BaseException as cleanup_error:
                raise ScenarioError(
                    f"PTY initialization cleanup failed: {cleanup_error}"
                ) from initialization_error
            raise

    def _enable_subreaper(self) -> None:
        libc = ctypes.CDLL(None, use_errno=True)
        current = ctypes.c_int(0)
        if libc.prctl(PR_GET_CHILD_SUBREAPER, ctypes.byref(current), 0, 0, 0) != 0:
            error_number = ctypes.get_errno()
            raise OSError(error_number, os.strerror(error_number))
        self._subreaper_original = bool(current.value)
        if not self._subreaper_original and libc.prctl(
            PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0
        ) != 0:
            error_number = ctypes.get_errno()
            raise OSError(error_number, os.strerror(error_number))

    def _restore_subreaper(self) -> None:
        if self._subreaper_original is None:
            return
        original = self._subreaper_original
        self._subreaper_original = None
        if original:
            return
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.prctl(PR_SET_CHILD_SUBREAPER, 0, 0, 0, 0) != 0:
            error_number = ctypes.get_errno()
            raise OSError(error_number, os.strerror(error_number))

    def _rollback_init(self) -> None:
        failure: BaseException | None = None
        try:
            self._terminate_owned_processes()
        except BaseException as error:
            failure = error
        for descriptor in (self.master, self.slave):
            if descriptor >= 0:
                try:
                    os.close(descriptor)
                except OSError as error:
                    if failure is None:
                        failure = error
        self.closed = True
        self.cleanup["fds_closed"] = True
        try:
            self._restore_subreaper()
        except BaseException as error:
            if failure is None:
                failure = error
        if failure is not None:
            raise failure

    def _group_exists(self) -> bool:
        if self.process_group_id is None:
            return False
        self.cleanup["group_probe_attempts"] += 1
        try:
            os.killpg(self.process_group_id, 0)
        except ProcessLookupError:
            return False
        return True

    def _signal_group(self, signum: int, evidence_key: str) -> bool:
        if self.process_group_id is None:
            return False
        try:
            os.killpg(self.process_group_id, signum)
        except ProcessLookupError:
            return False
        self.cleanup[evidence_key] = True
        return True

    def _signal_root(self, signum: int, evidence_key: str) -> bool:
        if self.process is None or self.process.poll() is not None:
            return False
        try:
            os.kill(self.process.pid, signum)
        except ProcessLookupError:
            self.process.poll()
            return False
        self.cleanup[evidence_key] = True
        return True

    def _reap_adopted_group_children(self) -> None:
        if (
            self.process_group_id is None
            or self.process is None
            or self.process.returncode is None
        ):
            return
        while True:
            try:
                reaped, _ = os.waitpid(-self.process_group_id, os.WNOHANG)
            except ChildProcessError:
                return
            if reaped <= 0:
                return
            self.cleanup["adopted_descendants_reaped"] += 1

    def _owned_processes_quiescent(self, deadline_ns: int) -> bool:
        assert self.process is not None
        while True:
            root_running = self.process.poll() is None
            if not root_running:
                self._reap_adopted_group_children()
            group_running = self._group_exists()
            if not root_running and not group_running:
                return True
            if time.monotonic_ns() >= deadline_ns:
                return False
            time.sleep(0.01)

    def _terminate_owned_processes(self) -> None:
        if self.process is None:
            self.cleanup["group_gone"] = True
            self.cleanup["reaped"] = True
            return

        self.process.poll()
        group_term_sent = self._signal_group(signal.SIGTERM, "term_sent")
        if not group_term_sent:
            self._signal_root(signal.SIGTERM, "root_fallback_term_sent")
        grace_deadline = time.monotonic_ns() + 500_000_000
        quiescent = self._owned_processes_quiescent(grace_deadline)

        if not quiescent:
            group_kill_sent = self._signal_group(signal.SIGKILL, "kill_sent")
            if not group_kill_sent:
                self._signal_root(signal.SIGKILL, "root_fallback_kill_sent")
            kill_deadline = time.monotonic_ns() + 1_000_000_000
            quiescent = self._owned_processes_quiescent(kill_deadline)

        if self.process.poll() is None:
            self._signal_root(signal.SIGKILL, "root_fallback_kill_sent")
            try:
                self.process.wait(timeout=0.5)
            except subprocess.TimeoutExpired as error:
                raise ScenarioError("failed to reap PTY root after SIGKILL") from error
        else:
            self.process.wait(timeout=0)

        self._reap_adopted_group_children()
        if not quiescent:
            if self._group_exists():
                self._signal_group(signal.SIGKILL, "kill_sent")
                final_deadline = time.monotonic_ns() + 500_000_000
                quiescent = self._owned_processes_quiescent(final_deadline)
            else:
                quiescent = True
        self.cleanup["group_gone"] = bool(quiescent and not self._group_exists())
        self.cleanup["reaped"] = self.process.returncode is not None
        if not self.cleanup["reaped"]:
            raise ScenarioError("failed to reap PTY root process")
        if not self.cleanup["group_gone"]:
            raise ScenarioError("failed to terminate owned PTY process group")

    def offset_ns(self) -> int:
        return self.clock.offset_ns()

    def begin_action_partition(self) -> None:
        self._force_new_chunk = True

    def _observe_termios(self) -> None:
        try:
            current = termios.tcgetattr(self.slave)
        except termios.error:
            return
        if current != self.termios_before and (
            self.termios_raw is None
            or not is_cfmakeraw_equivalent(raw_termios_flags(self.termios_raw))
        ):
            self.termios_raw = current

    def _record_chunk(self, payload: bytes) -> None:
        start = len(self.raw)
        self.raw.extend(payload)
        end = len(self.raw)
        captured_at = utc_now()
        offset_ns = self.offset_ns()
        self.chunk_capture_count += 1
        append_record = bool(
            not self.chunks
            or len(self.chunks) < MAX_RAW_CHUNK_RECORDS_BEFORE_COALESCING
            or self._force_new_chunk
        )
        if append_record:
            if len(self.chunks) >= MAX_RAW_CHUNK_EVIDENCE_RECORDS:
                raise ScenarioError("raw chunk evidence partition limit exceeded")
            hasher = hashlib.sha256(payload)
            self._chunk_hashers.append(hasher)
            self.chunks.append(
                {
                    "sequence": len(self.chunks) + 1,
                    "captured_at_utc": captured_at,
                    "offset_ns": offset_ns,
                    "last_offset_ns": offset_ns,
                    "capture_count": 1,
                    "raw_start": start,
                    "raw_end": end,
                    "sha256": hasher.hexdigest(),
                }
            )
        else:
            record = self.chunks[-1]
            if record["raw_end"] != start:
                raise ScenarioError("raw chunk evidence partition is not contiguous")
            hasher = self._chunk_hashers[-1]
            hasher.update(payload)
            record["last_offset_ns"] = offset_ns
            record["capture_count"] += 1
            record["raw_end"] = end
            record["sha256"] = hasher.hexdigest()
            self.chunk_records_coalesced += 1
        self._force_new_chunk = False
        self.screen.feed(payload)
        self.terminal_modes.feed(payload)

    def _record_bounded_chunk(self, payload: bytes) -> None:
        remaining = self.max_output_bytes - len(self.raw)
        if len(payload) <= remaining:
            self._record_chunk(payload)
            return
        if remaining > 0:
            self._record_chunk(payload[:remaining])
        self.output_limit_exceeded = True
        raise ScenarioError("max_output_bytes exceeded")

    def pump(self, duration: float = 0.05, *, respect_overall: bool = True) -> None:
        deadline_ns = self.clock.deadline_after(
            duration, respect_overall=respect_overall
        )
        first = True
        while first or self.clock.now_ns() < deadline_ns:
            first = False
            self._observe_termios()
            remaining = self.clock.remaining_seconds(deadline_ns)
            readable, _, _ = select.select([self.master], [], [], min(0.02, remaining))
            if not readable:
                if remaining <= 0:
                    break
                continue
            try:
                available = self.max_output_bytes - len(self.raw)
                payload = os.read(self.master, min(65536, available + 1))
            except BlockingIOError:
                continue
            except OSError as error:
                if error.errno == errno.EIO:
                    break
                raise
            if not payload:
                break
            self._record_bounded_chunk(payload)
        self._observe_termios()

    def wait_for(
        self,
        predicate: Callable[[], bool],
        *,
        label: str,
        timeout: float,
    ) -> None:
        assert self.process is not None
        deadline_ns = self.clock.deadline_after(timeout)
        while self.clock.now_ns() < deadline_ns:
            self.pump(0.05)
            if predicate():
                return
            status = self.process.poll()
            if status is not None:
                raise ScenarioError(f"{label}: child exited early with {status}")
        if self.clock.overall_expired():
            raise ScenarioError("overall_timeout_ms exceeded")
        raise ScenarioError(f"{label}: timed out")

    def assert_alive(self) -> None:
        assert self.process is not None
        self.clock.require_remaining()
        self.pump(0.02)
        self.clock.require_remaining()
        status = self.process.poll()
        if status is not None:
            raise ScenarioError(f"child exited early with {status}")

    def write(self, payload: bytes, *, timeout: float) -> dict[str, int]:
        self.assert_alive()
        assert self.process is not None
        deadline_ns = self.clock.deadline_after(timeout)
        offset = 0
        attempts = 0
        eagain_retries = 0
        interrupted_retries = 0
        chunks_before = len(self.chunks)
        while offset < len(payload):
            remaining = self.clock.remaining_seconds(deadline_ns)
            if remaining <= 0:
                if self.clock.overall_expired():
                    raise ScenarioError("overall_timeout_ms exceeded")
                raise ScenarioError("PTY write timed out")
            readable, writable, _ = select.select(
                [self.master], [self.master], [], min(0.02, remaining)
            )
            if readable:
                self.pump(0.0)
            if writable:
                attempts += 1
                try:
                    written = os.write(self.master, payload[offset : offset + 65536])
                except BlockingIOError:
                    eagain_retries += 1
                    continue
                except InterruptedError:
                    interrupted_retries += 1
                    continue
                if written <= 0:
                    raise ScenarioError("PTY write made no progress")
                offset += written
            status = self.process.poll()
            if status is not None and offset < len(payload):
                raise ScenarioError(f"PTY write: child exited early with {status}")
        return {
            "bytes_written": offset,
            "write_attempts": attempts,
            "write_eagain_retries": eagain_retries,
            "write_interrupted_retries": interrupted_retries,
            "output_chunks_pumped": len(self.chunks) - chunks_before,
        }

    def _set_window(self, columns: int, rows: int, *, signal_child: bool = True) -> None:
        packed = struct.pack("HHHH", rows, columns, 0, 0)
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, packed)
        self.screen.resize(columns, rows)
        if signal_child and self.process is not None and self.process.poll() is None:
            os.killpg(self.process.pid, signal.SIGWINCH)

    def resize(self, columns: int, rows: int) -> None:
        self.assert_alive()
        self._set_window(columns, rows)

    def wait_exit(self, *, expected: int, timeout: float) -> int:
        assert self.process is not None
        deadline_ns = self.clock.deadline_after(timeout)
        while self.clock.now_ns() < deadline_ns:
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
        if self.clock.overall_expired():
            raise ScenarioError("overall_timeout_ms exceeded")
        raise ScenarioError("wait_exit: timed out")

    def stop_if_running(self) -> None:
        if self.cleanup_complete:
            return
        assert self.process is not None
        self._terminate_owned_processes()
        if not self.output_limit_exceeded:
            self.pump(0.10, respect_overall=False)
        if self.termios_after is None:
            try:
                self.termios_after = termios.tcgetattr(self.slave)
            except termios.error:
                self.termios_after = None
        self.cleanup_complete = True

    def close(self) -> None:
        if self.closed:
            return
        failure: BaseException | None = None
        try:
            self.stop_if_running()
        except BaseException as error:
            failure = error
        finally:
            for descriptor in (self.master, self.slave):
                if descriptor >= 0:
                    try:
                        os.close(descriptor)
                    except OSError as error:
                        if failure is None:
                            failure = error
            self.closed = True
            self.cleanup["fds_closed"] = True
            try:
                self._restore_subreaper()
            except BaseException as error:
                if failure is None:
                    failure = error
        if failure is not None:
            raise failure


DIRECTORY_OPEN_FLAGS = os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC | os.O_NOFOLLOW
RENAME_NOREPLACE = 1


def open_absolute_directory_nofollow(path: Path) -> int:
    descriptor = os.open("/", DIRECTORY_OPEN_FLAGS)
    try:
        for component in path.parts[1:]:
            try:
                next_descriptor = os.open(
                    component,
                    DIRECTORY_OPEN_FLAGS,
                    dir_fd=descriptor,
                )
            except OSError as error:
                if error.errno in {errno.ELOOP, errno.ENOTDIR}:
                    raise ScenarioError(
                        f"symbolic-link path component is forbidden: {path}"
                    ) from error
                raise
            os.close(descriptor)
            descriptor = next_descriptor
        return descriptor
    except Exception:
        os.close(descriptor)
        raise


class PinnedPaths:
    """Pinned allowlist directory descriptors used for every scenario path lookup."""

    def __init__(self, roots: list[Path]) -> None:
        self.roots: list[tuple[Path, int]] = []
        try:
            for root in sorted(roots, key=lambda item: len(item.parts), reverse=True):
                self.roots.append((root, open_absolute_directory_nofollow(root)))
        except Exception:
            self.close()
            raise

    def close(self) -> None:
        while self.roots:
            _, descriptor = self.roots.pop()
            os.close(descriptor)

    def _relative(self, path: Path) -> tuple[int, tuple[str, ...]]:
        for root, descriptor in self.roots:
            try:
                relative = path.relative_to(root)
            except ValueError:
                continue
            if not relative.parts:
                raise ScenarioError(f"path must name an entry below allowlist root: {path}")
            return descriptor, relative.parts
        raise ScenarioError(f"path is outside pinned path_allowlist: {path}")

    def open_parent(self, path: Path) -> tuple[int, str]:
        root_descriptor, parts = self._relative(path)
        descriptor = os.dup(root_descriptor)
        try:
            for component in parts[:-1]:
                try:
                    next_descriptor = os.open(
                        component,
                        DIRECTORY_OPEN_FLAGS,
                        dir_fd=descriptor,
                    )
                except OSError as error:
                    if error.errno in {errno.ELOOP, errno.ENOTDIR}:
                        raise ScenarioError(
                            f"symbolic-link path component is forbidden: {path}"
                        ) from error
                    raise
                os.close(descriptor)
                descriptor = next_descriptor
            return descriptor, parts[-1]
        except Exception:
            os.close(descriptor)
            raise

    def path_condition(self, path: Path, condition: str) -> bool:
        try:
            parent, name = self.open_parent(path)
        except FileNotFoundError:
            return condition == "absent"
        try:
            try:
                status = os.stat(name, dir_fd=parent, follow_symlinks=False)
            except FileNotFoundError:
                return condition == "absent"
            if stat.S_ISLNK(status.st_mode):
                raise ScenarioError(f"symbolic-link path entry is forbidden: {path}")
            if condition == "absent":
                return False
            if condition == "exists":
                return True
            return stat.S_ISREG(status.st_mode) and status.st_size > 0
        finally:
            os.close(parent)

    @staticmethod
    def _rename_no_replace(parent: int, source: str, target: str) -> None:
        libc = ctypes.CDLL(None, use_errno=True)
        renameat2 = getattr(libc, "renameat2", None)
        if renameat2 is not None:
            renameat2.argtypes = [
                ctypes.c_int,
                ctypes.c_char_p,
                ctypes.c_int,
                ctypes.c_char_p,
                ctypes.c_uint,
            ]
            renameat2.restype = ctypes.c_int
            result = renameat2(
                parent,
                os.fsencode(source),
                parent,
                os.fsencode(target),
                RENAME_NOREPLACE,
            )
            if result == 0:
                return
            error_number = ctypes.get_errno()
            if error_number not in {errno.ENOSYS, errno.EINVAL}:
                raise OSError(error_number, os.strerror(error_number), target)
        os.link(
            source,
            target,
            src_dir_fd=parent,
            dst_dir_fd=parent,
            follow_symlinks=False,
        )
        os.unlink(source, dir_fd=parent)

    def publish_no_replace(self, path: Path, payload: bytes) -> None:
        parent, target = self.open_parent(path)
        temporary = f".colay-pty-release-{os.getpid()}-{secrets.token_hex(8)}"
        temporary_exists = False
        descriptor: int | None = None
        try:
            try:
                os.stat(target, dir_fd=parent, follow_symlinks=False)
            except FileNotFoundError:
                pass
            else:
                raise ScenarioError(f"release target already exists: {path}")
            flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_CLOEXEC | os.O_NOFOLLOW
            descriptor = os.open(temporary, flags, 0o600, dir_fd=parent)
            temporary_exists = True
            offset = 0
            while offset < len(payload):
                offset += os.write(descriptor, payload[offset:])
            os.fsync(descriptor)
            os.close(descriptor)
            descriptor = None
            try:
                self._rename_no_replace(parent, temporary, target)
            except FileExistsError as error:
                raise ScenarioError(f"release target already exists: {path}") from error
            temporary_exists = False
            os.fsync(parent)
        finally:
            if descriptor is not None:
                os.close(descriptor)
            if temporary_exists:
                try:
                    os.unlink(temporary, dir_fd=parent)
                except FileNotFoundError:
                    pass
            os.close(parent)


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
    record: dict[str, Any],
    roots: list[Path],
    pinned_paths: PinnedPaths,
    default_timeout_ms: int,
    evidence_dir: Path,
) -> dict[str, Any] | None:
    kind = action["type"]
    if kind == "wait_screen":
        contains = action.get("contains", [])
        absent = action.get("absent", [])
        revision_floor = session.last_screen_match_revision if action["fresh"] else -1
        record["screen_revision_floor"] = revision_floor

        def matches() -> bool:
            screen = session.screen.snapshot()
            return session.screen.revision > revision_floor and all(
                value in screen for value in contains
            ) and all(
                value not in screen for value in absent
            )

        session.wait_for(
            matches,
            label="wait_screen",
            timeout=action_timeout(action, default_timeout_ms),
        )
        session.last_screen_match_revision = session.screen.revision
        record["screen_revision_matched"] = session.screen.revision
        if "save_as" in action:
            return save_screen(evidence_dir, action["save_as"], session.screen.snapshot())
    elif kind == "wait_path":
        path = checked_scenario_path(action["path"], roots, "wait_path.path")
        session.wait_for(
            lambda: pinned_paths.path_condition(path, action["condition"]),
            label=f"wait_path {action['condition']}",
            timeout=action_timeout(action, default_timeout_ms),
        )
    elif kind == "write_utf8":
        record.update(
            session.write(
                action["text"].encode("utf-8"),
                timeout=action_timeout(action, default_timeout_ms),
            )
        )
    elif kind == "write_base64":
        record.update(
            session.write(
                base64.b64decode(action["data"], validate=True),
                timeout=action_timeout(action, default_timeout_ms),
            )
        )
    elif kind == "bracketed_paste":
        session.pump(0.0)
        if not session.terminal_modes.bracketed_paste:
            raise ScenarioError("bracketed paste mode is not enabled")
        record.update(
            session.write(
                BRACKETED_PASTE_START
                + action["text"].encode("utf-8")
                + BRACKETED_PASTE_END,
                timeout=action_timeout(action, default_timeout_ms),
            )
        )
    elif kind == "resize":
        session.resize(action["columns"], action["rows"])
    elif kind == "create_release":
        path = checked_scenario_path(action["path"], roots, "create_release.path")
        pinned_paths.publish_no_replace(path, action["content_utf8"].encode("utf-8"))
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
    transitions = [dict(transition) for transition in session.terminal_modes.transitions]
    transition_summaries = session.terminal_modes.transition_summaries()

    def matching(feature: str, state: str) -> dict[str, Any] | None:
        return next(
            (
                summary
                for summary in transition_summaries
                if summary["feature"] == feature and summary["state"] == state
            ),
            None,
        )

    entered = matching("alternate_screen", "entered")
    left = matching("alternate_screen", "left")
    paste_enabled = matching("bracketed_paste", "enabled")
    paste_disabled = matching("bracketed_paste", "disabled")
    cursor_hidden = matching("cursor", "hidden")
    cursor_shown = matching("cursor", "shown")
    protocol_offsets = {
        "alternate_screen_entered": entered["first"]["raw_start"] if entered else None,
        "alternate_screen_left": left["last"]["raw_start"] if left else None,
        "bracketed_paste_enabled": (
            paste_enabled["first"]["raw_start"] if paste_enabled else None
        ),
        "bracketed_paste_disabled": (
            paste_disabled["last"]["raw_start"] if paste_disabled else None
        ),
        "cursor_hidden": cursor_hidden["first"]["raw_start"] if cursor_hidden else None,
        "cursor_shown": cursor_shown["last"]["raw_start"] if cursor_shown else None,
    }
    expected_transitions_present = all(
        (entered, left, paste_enabled, paste_disabled, cursor_hidden, cursor_shown)
    )
    final_state = {
        "alternate_screen": session.terminal_modes.alternate_screen,
        "bracketed_paste": session.terminal_modes.bracketed_paste,
        "cursor_visible": session.terminal_modes.cursor_visible,
    }
    final_states_restored = final_state == {
        "alternate_screen": False,
        "bracketed_paste": False,
        "cursor_visible": True,
    }
    restoration_ordered = bool(expected_transitions_present and final_states_restored)
    if restoration_ordered:
        restoration_ordered = bool(
            entered["first"]["raw_start"] < left["last"]["raw_start"]
            and paste_enabled["first"]["raw_start"]
            < paste_disabled["last"]["raw_start"]
            and cursor_hidden["first"]["raw_start"]
            < cursor_shown["last"]["raw_start"]
            and paste_disabled["last"]["raw_start"]
            < left["last"]["raw_start"]
            < cursor_shown["last"]["raw_start"]
        )
    raw_flags = raw_termios_flags(session.termios_raw)
    raw_mode_observed = is_cfmakeraw_equivalent(raw_flags)
    return {
        "raw_mode_observed": raw_mode_observed,
        "raw_flags": raw_flags,
        "alternate_screen_entered": bool(entered),
        "alternate_screen_left": bool(left),
        "bracketed_paste_enabled": bool(paste_enabled),
        "bracketed_paste_disabled": bool(paste_disabled),
        "cursor_hidden": bool(cursor_hidden),
        "cursor_shown": protocol_offsets["cursor_shown"] is not None,
        "restoration_ordered": restoration_ordered,
        "termios_restored": session.termios_after == session.termios_before,
        "final_state": final_state,
        "transitions": transitions,
        "transition_summaries": transition_summaries,
        "transitions_total": session.terminal_modes.transitions_total,
        "transitions_dropped": session.terminal_modes.transitions_total
        - len(transitions),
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
    started_at = utc_now()
    scenario_started_ns = time.monotonic_ns()
    scenario, scenario_sha256 = load_scenario(scenario_path)
    clock = ScenarioClock(
        scenario["overall_timeout_ms"], started_ns=scenario_started_ns
    )
    clock.require_remaining()
    roots = [Path(root) for root in scenario["path_allowlist"]]
    pinned_paths = PinnedPaths(roots)
    try:
        evidence_dir = prepare_evidence_directory(evidence_dir)
    except Exception:
        pinned_paths.close()
        raise
    metadata: dict[str, Any] = {
        "schema_version": EVIDENCE_SCHEMA_VERSION,
        "scenario_schema_version": scenario["schema_version"],
        "scenario_name": scenario["name"],
        "scenario_sha256": scenario_sha256,
        "status": "running",
        "started_at_utc": started_at,
        "command": {
            "executable": scenario["executable"],
            "argument_count": len(scenario["args"]),
            "cwd": scenario["cwd"],
            "environment_keys": sorted(scenario["environment"]),
        },
        "initial_terminal": dict(scenario["terminal"]),
        "limits": {
            "max_output_bytes": scenario["max_output_bytes"],
            "overall_timeout_ms": scenario["overall_timeout_ms"],
            "output_limit_exceeded": False,
        },
        "actions": [],
    }
    session: PtySession | None = None
    failure: Exception | None = None
    previous_handlers: dict[int, Any] = {}

    def interrupt_handler(signum: int, _frame: Any) -> None:
        raise ScenarioInterrupted(signum)

    for interrupt_signal in (signal.SIGTERM, signal.SIGINT):
        previous_handlers[interrupt_signal] = signal.getsignal(interrupt_signal)
        signal.signal(interrupt_signal, interrupt_handler)

    def finish_last_action() -> None:
        if session is None or not metadata["actions"]:
            return
        record = metadata["actions"][-1]
        record["raw_end"] = len(session.raw)
        record["finished_offset_ns"] = clock.offset_ns()
        record["duration_ns"] = (
            record["finished_offset_ns"] - record["started_offset_ns"]
        )

    try:
        clock.require_remaining()
        session = PtySession(scenario, clock)
        for index, action in enumerate(scenario["actions"]):
            clock.require_remaining()
            session.begin_action_partition()
            action_started = clock.now_ns()
            record: dict[str, Any] = {
                "index": index,
                "type": action["type"],
                "status": "running",
                "started_offset_ns": action_started - clock.started_ns,
                "raw_start": len(session.raw),
            }
            metadata["actions"].append(record)
            try:
                session.pump(0.0)
                screen_artifact = run_action(
                    session,
                    action,
                    record=record,
                    roots=roots,
                    pinned_paths=pinned_paths,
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
                record["finished_offset_ns"] = clock.offset_ns()
                record["duration_ns"] = record["finished_offset_ns"] - record["started_offset_ns"]
        session.stop_if_running()
        finish_last_action()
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
        if isinstance(error, ScenarioInterrupted):
            metadata["interrupted_signal"] = signal.Signals(error.signum).name
        if session is not None:
            session.stop_if_running()
            finish_last_action()
            metadata["terminal_evidence"] = terminal_evidence(session)
            metadata["exit_code"] = session.process.returncode
    finally:
        try:
            if session is not None:
                metadata["limits"]["output_limit_exceeded"] = session.output_limit_exceeded
                try:
                    session.close()
                except Exception as cleanup_error:
                    metadata["cleanup_error"] = (
                        f"{type(cleanup_error).__name__}: {cleanup_error}"
                    )
                    if failure is None:
                        failure = cleanup_error
                        metadata["status"] = "failed"
                finish_last_action()
                metadata["cleanup"] = dict(session.cleanup)
                metadata["terminal_evidence"] = terminal_evidence(session)
                metadata["exit_code"] = (
                    session.process.returncode if session.process is not None else None
                )
                metadata["limits"]["output_limit_exceeded"] = (
                    session.output_limit_exceeded
                )
                metadata["limits"]["raw_capture_count"] = session.chunk_capture_count
                metadata["limits"]["raw_chunk_records"] = len(session.chunks)
                metadata["limits"]["raw_chunk_records_coalesced"] = (
                    session.chunk_records_coalesced
                )
                metadata["finished_at_utc"] = utc_now()
                metadata["duration_ns"] = clock.offset_ns()
                write_artifacts(evidence_dir, session=session, metadata=metadata)
            else:
                metadata["finished_at_utc"] = utc_now()
                metadata["duration_ns"] = clock.offset_ns()
        finally:
            pinned_paths.close()
            for interrupt_signal, previous_handler in previous_handlers.items():
                signal.signal(interrupt_signal, previous_handler)
    if failure is not None:
        if isinstance(failure, ScenarioInterrupted):
            raise failure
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
    except ScenarioInterrupted as error:
        print(f"error: {error}", file=sys.stderr)
        return 128 + error.signum
    except ScenarioError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    print(canonical_json(metadata).decode("utf-8"), end="")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
