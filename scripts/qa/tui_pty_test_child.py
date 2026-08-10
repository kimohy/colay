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


def emit(row: int, text: str) -> None:
    os.write(sys.stdout.fileno(), f"\x1b[{row};1H\x1b[2K{text}".encode())


def terminal_size() -> tuple[int, int]:
    packed = fcntl.ioctl(sys.stdin.fileno(), termios.TIOCGWINSZ, b"\0" * 8)
    rows, columns, _, _ = struct.unpack("HHHH", packed)
    return columns, rows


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
        "no-paste-mode",
        "duplex",
        "hang",
        "hang-ignore-term",
        "swap-parent",
        "swap-root",
    }:
        return None
    before = termios.tcgetattr(descriptor)
    tty = termios.tcgetattr(descriptor)
    if mode == "changed-not-raw":
        tty[0] ^= termios.IXON
    else:
        tty[3] &= ~(termios.ECHO | termios.ICANON | termios.ISIG | termios.IEXTEN)
        tty[0] &= ~(termios.IXON | termios.ICRNL)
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
        if mode == "changed-not-raw":
            os.write(sys.stdout.fileno(), ENTER_TERMINAL + b"READY")
            time.sleep(0.15)
            os.write(sys.stdout.fileno(), RESTORE_TERMINAL)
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
        tty[3] &= ~(termios.ECHO | termios.ICANON | termios.ISIG | termios.IEXTEN)
        tty[0] &= ~(termios.IXON | termios.ICRNL)
        tty[6][termios.VMIN] = 0
        tty[6][termios.VTIME] = 0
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
