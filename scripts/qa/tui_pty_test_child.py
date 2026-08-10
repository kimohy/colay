#!/usr/bin/env python3
"""Deterministic child used by the Linux PTY runner self-test."""

from __future__ import annotations

import fcntl
import ctypes
import hashlib
import json
import os
import select
import signal
import struct
import sys
import termios
import time
from pathlib import Path


UTF8_INPUT = "utf8-한글🙂".encode()
BASE64_INPUT = b"\x00\x01BASE64"
PASTE_INPUT = "paste-줄🙂".encode()
BRACKETED_PASTE = b"\x1b[200~" + PASTE_INPUT + b"\x1b[201~"
EXPECTED_SIZE = (91, 33)
ENTER_TERMINAL = b"\x1b[?1049h\x1b[?2004h\x1b[?25l\x1b[2J\x1b[H"
RESTORE_TERMINAL = b"\x1b[?2004l\x1b[?1049l\x1b[?25h"


def termios_mask(names: tuple[str, ...]) -> int:
    mask = 0
    for name in names:
        mask |= int(getattr(termios, name, 0))
    return mask


def make_raw(attributes: list[object]) -> None:
    attributes[0] &= ~termios_mask(
        (
            "IGNBRK",
            "BRKINT",
            "PARMRK",
            "ISTRIP",
            "INLCR",
            "IGNCR",
            "ICRNL",
            "IXON",
        )
    )
    attributes[1] &= ~termios.OPOST
    attributes[2] &= ~(termios.CSIZE | termios.PARENB)
    attributes[2] |= termios.CS8
    attributes[3] &= ~termios_mask(("ECHO", "ECHONL", "ICANON", "ISIG", "IEXTEN"))
    attributes[6][termios.VMIN] = 1
    attributes[6][termios.VTIME] = 0


def emit(row: int, text: str) -> None:
    os.write(sys.stdout.fileno(), f"\x1b[{row};1H\x1b[2K{text}".encode())


def terminal_size() -> tuple[int, int]:
    packed = fcntl.ioctl(sys.stdin.fileno(), termios.TIOCGWINSZ, b"\0" * 8)
    rows, columns, _, _ = struct.unpack("HHHH", packed)
    return columns, rows


def consume_marker(environment_name: str, timeout_seconds: float = 5.0) -> bool:
    marker_text = os.environ.get(environment_name)
    if marker_text is None:
        return False
    marker = Path(marker_text)
    deadline = time.monotonic() + timeout_seconds
    while True:
        try:
            marker.unlink()
        except FileNotFoundError:
            pass
        else:
            return True
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return False
        select.select([], [], [], min(0.01, remaining))


def write_process_observation(descriptor: int) -> None:
    parent_death_signal = ctypes.c_int(0)
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.prctl(2, ctypes.byref(parent_death_signal), 0, 0, 0) != 0:
        raise OSError(ctypes.get_errno(), "PR_GET_PDEATHSIG failed")
    observation = {
        "foreground_process_group": os.tcgetpgrp(descriptor),
        "is_tty": os.isatty(descriptor),
        "pid": os.getpid(),
        "parent_death_signal": parent_death_signal.value,
        "process_group": os.getpgrp(),
        "session": os.getsid(0),
    }
    Path(os.environ["QA_OBSERVATION_PATH"]).write_text(
        json.dumps(observation), encoding="utf-8"
    )


def run_special_mode(mode: str, descriptor: int) -> int | None:
    if mode not in {
        "bad-transitions",
        "changed-not-raw",
        "partial-raw",
        "partial-then-raw",
        "no-paste-mode",
        "duplex",
        "hang",
        "hang-ignore-term",
        "leader-exits-descendant",
        "swap-parent",
        "swap-root",
    }:
        return None
    before = termios.tcgetattr(descriptor)
    tty = termios.tcgetattr(descriptor)
    if mode == "changed-not-raw":
        tty[0] ^= termios.IXON
    elif mode in {"partial-raw", "partial-then-raw"}:
        tty[3] &= ~(termios.ECHO | termios.ICANON | termios.ISIG | termios.IEXTEN)
        tty[0] &= ~(termios.IXON | termios.ICRNL)
    else:
        make_raw(tty)
    termios.tcsetattr(descriptor, termios.TCSANOW, tty)
    try:
        if mode == "bad-transitions":
            os.write(
                sys.stdout.fileno(),
                ENTER_TERMINAL
                + b"READY"
                + RESTORE_TERMINAL
                + b"\x1b[?1049h\x1b[?25l",
            )
            time.sleep(0.1)
            return 0
        if mode in {"changed-not-raw", "partial-raw"}:
            os.write(sys.stdout.fileno(), ENTER_TERMINAL + b"READY")
            time.sleep(0.15)
            os.write(sys.stdout.fileno(), RESTORE_TERMINAL)
            return 0
        if mode == "partial-then-raw":
            os.write(sys.stdout.fileno(), ENTER_TERMINAL + b"PARTIAL")
            if not consume_marker("QA_PARTIAL_RAW_ADVANCE_PATH"):
                return 98
            fully_raw = termios.tcgetattr(descriptor)
            make_raw(fully_raw)
            termios.tcsetattr(descriptor, termios.TCSANOW, fully_raw)
            os.write(sys.stdout.fileno(), b"\x1b[2;1HFULL_RAW")
            if not consume_marker("QA_PARTIAL_RAW_RESTORE_PATH"):
                return 97
            os.write(sys.stdout.fileno(), RESTORE_TERMINAL)
            return 0
        if mode == "leader-exits-descendant":
            ready_reader, ready_writer = os.pipe()
            descendant = os.fork()
            if descendant == 0:
                os.close(ready_reader)
                signal.signal(signal.SIGHUP, signal.SIG_IGN)
                signal.signal(signal.SIGTERM, signal.SIG_IGN)
                signal.signal(signal.SIGINT, signal.SIG_IGN)
                os.write(ready_writer, b"1")
                os.close(ready_writer)
                while True:
                    signal.pause()
            os.close(ready_writer)
            try:
                if os.read(ready_reader, 1) != b"1":
                    return 99
            finally:
                os.close(ready_reader)
            observation = {
                "descendant_pid": descendant,
                "leader_pid": os.getpid(),
                "process_group": os.getpgrp(),
            }
            Path(os.environ["QA_OBSERVATION_PATH"]).write_text(
                json.dumps(observation), encoding="utf-8"
            )
            os.write(sys.stdout.fileno(), ENTER_TERMINAL + b"READY")
            if "QA_LEADER_EXIT_RELEASE_PATH" in os.environ and not consume_marker(
                "QA_LEADER_EXIT_RELEASE_PATH"
            ):
                return 96
            return 0
        if mode in {"swap-parent", "swap-root"}:
            os.write(sys.stdout.fileno(), ENTER_TERMINAL + b"READY")
            buffer = bytearray()
            deadline = time.monotonic() + 5.0
            while b"SWAP" not in buffer and time.monotonic() < deadline:
                readable, _, _ = select.select([descriptor], [], [], 0.02)
                if readable:
                    buffer.extend(os.read(descriptor, 65536))
            if b"SWAP" not in buffer:
                return 94
            if mode == "swap-parent":
                safe = Path(os.environ["QA_SAFE_PARENT"])
                original = Path(os.environ["QA_ORIGINAL_ROOT"])
                outside = Path(os.environ["QA_OUTSIDE_PARENT"])
                safe.rename(original)
                safe.symlink_to(outside, target_is_directory=True)
            else:
                allowed = Path(os.environ["QA_ALLOWED_ROOT"])
                original = Path(os.environ["QA_ORIGINAL_ROOT"])
                allowed.rename(original)
                allowed.mkdir()
            os.write(sys.stdout.fileno(), b"\x1b[2;1HSWAPPED")
            release = Path(os.environ["QA_RELEASE_PATH"])
            alternate_release = Path(os.environ.get("QA_ALTERNATE_RELEASE_PATH", release))
            while time.monotonic() < deadline:
                if release.exists() or alternate_release.exists():
                    return 0
                time.sleep(0.01)
            return 95
        if mode in {"hang", "hang-ignore-term"}:
            if mode == "hang-ignore-term":
                signal.signal(signal.SIGTERM, signal.SIG_IGN)
                signal.signal(signal.SIGHUP, signal.SIG_IGN)
            write_process_observation(descriptor)
            os.write(sys.stdout.fileno(), ENTER_TERMINAL + b"READY")
            while True:
                signal.pause()
        if mode == "duplex":
            expected_bytes = int(os.environ["QA_EXPECTED_INPUT_BYTES"])
            expected_sha256 = os.environ["QA_EXPECTED_INPUT_SHA256"]
            exit_path = Path(os.environ["QA_EXIT_PATH"])
            os.write(sys.stdout.fileno(), ENTER_TERMINAL + b"READY")
            received = bytearray()
            deadline = time.monotonic() + 8.0
            while len(received) < expected_bytes and time.monotonic() < deadline:
                readable, _, _ = select.select([descriptor], [], [], 0.02)
                if readable:
                    received.extend(os.read(descriptor, min(4096, expected_bytes - len(received))))
                    os.write(sys.stdout.fileno(), b"o" * 4096)
            if len(received) != expected_bytes:
                return 96
            if hashlib.sha256(received).hexdigest() != expected_sha256:
                return 97
            emit(12, "DUPLEX_OK")
            while time.monotonic() < deadline and not exit_path.is_file():
                time.sleep(0.01)
            return 0 if exit_path.is_file() else 98
        os.write(sys.stdout.fileno(), b"\x1b[?1049h\x1b[?25lREADY")
        deadline = time.monotonic() + 2.0
        while time.monotonic() < deadline:
            readable, _, _ = select.select([descriptor], [], [], 0.02)
            if readable and os.read(descriptor, 65536):
                return 0
        return 93
    finally:
        if mode == "no-paste-mode":
            os.write(sys.stdout.fileno(), b"\x1b[?1049l\x1b[?25h")
        elif mode in {
            "duplex",
            "hang",
            "hang-ignore-term",
            "leader-exits-descendant",
            "swap-parent",
            "swap-root",
        }:
            os.write(sys.stdout.fileno(), RESTORE_TERMINAL)
        termios.tcsetattr(descriptor, termios.TCSANOW, before)


def main() -> int:
    if os.environ.get("COLAY_PTY_SELF_TEST_LEAK") is not None:
        return 91

    descriptor = sys.stdin.fileno()
    special_result = run_special_mode(os.environ.get("QA_MODE", ""), descriptor)
    if special_result is not None:
        return special_result
    ready_path = Path(os.environ["QA_READY_PATH"])
    release_path = Path(os.environ["QA_RELEASE_PATH"])
    exit_path = Path(os.environ["QA_EXIT_PATH"]) if "QA_EXIT_PATH" in os.environ else None
    before = termios.tcgetattr(descriptor)
    buffer = bytearray()
    reported: set[str] = set()
    sigwinch_observed = False

    def observe_sigwinch(_signum: int, _frame: object) -> None:
        nonlocal sigwinch_observed
        sigwinch_observed = True

    signal.signal(signal.SIGWINCH, observe_sigwinch)
    try:
        tty = termios.tcgetattr(descriptor)
        make_raw(tty)
        termios.tcsetattr(descriptor, termios.TCSANOW, tty)
        os.write(sys.stdout.fileno(), ENTER_TERMINAL)
        emit(1, "READY")
        emit(2, "TTY_OK" if os.isatty(descriptor) else "TTY_BAD")
        foreground = os.tcgetpgrp(descriptor) == os.getpgrp()
        emit(3, "FG_PGRP_OK" if foreground else "FG_PGRP_BAD")
        ready_path.write_text("ready\n", encoding="utf-8")

        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            readable, _, _ = select.select([descriptor], [], [], 0.02)
            if readable:
                chunk = os.read(descriptor, 65536)
                if chunk:
                    buffer.extend(chunk)

            checks = (
                ("UTF8_OK", UTF8_INPUT in buffer, 5),
                ("BASE64_OK", BASE64_INPUT in buffer, 6),
                ("PASTE_OK", BRACKETED_PASTE in buffer, 7),
                (
                    "SIZE=91x33",
                    terminal_size() == EXPECTED_SIZE,
                    8,
                ),
                ("SIGWINCH_OK", sigwinch_observed, 9),
            )
            for label, passed, row in checks:
                if passed and label not in reported:
                    emit(row, label)
                    reported.add(label)

            interaction_labels = {
                "UTF8_OK",
                "BASE64_OK",
                "PASTE_OK",
                "SIZE=91x33",
                "SIGWINCH_OK",
            }
            if interaction_labels.issubset(reported) and release_path.is_file():
                if "RELEASED" not in reported:
                    emit(11, "RELEASED")
                    reported.add("RELEASED")
                if exit_path is None or exit_path.is_file():
                    return 0
        emit(10, "TIMEOUT")
        return 92
    finally:
        os.write(sys.stdout.fileno(), RESTORE_TERMINAL)
        termios.tcsetattr(descriptor, termios.TCSANOW, before)


if __name__ == "__main__":
    raise SystemExit(main())
