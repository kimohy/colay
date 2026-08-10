#!/usr/bin/env python3
"""Deterministic child used by the Linux PTY runner self-test."""

from __future__ import annotations

import fcntl
import os
import select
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


def emit(row: int, text: str) -> None:
    os.write(sys.stdout.fileno(), f"\x1b[{row};1H\x1b[2K{text}".encode())


def terminal_size() -> tuple[int, int]:
    packed = fcntl.ioctl(sys.stdin.fileno(), termios.TIOCGWINSZ, b"\0" * 8)
    rows, columns, _, _ = struct.unpack("HHHH", packed)
    return columns, rows


def main() -> int:
    ready_path = Path(os.environ["QA_READY_PATH"])
    release_path = Path(os.environ["QA_RELEASE_PATH"])
    if os.environ.get("COLAY_PTY_SELF_TEST_LEAK") is not None:
        return 91

    descriptor = sys.stdin.fileno()
    before = termios.tcgetattr(descriptor)
    buffer = bytearray()
    reported: set[str] = set()
    try:
        tty = termios.tcgetattr(descriptor)
        tty[3] &= ~(termios.ECHO | termios.ICANON | termios.ISIG | termios.IEXTEN)
        tty[0] &= ~(termios.IXON | termios.ICRNL)
        tty[6][termios.VMIN] = 0
        tty[6][termios.VTIME] = 0
        termios.tcsetattr(descriptor, termios.TCSANOW, tty)
        os.write(
            sys.stdout.fileno(),
            b"\x1b[?1049h\x1b[?2004h\x1b[?25l\x1b[2J\x1b[H",
        )
        emit(1, "READY")
        ready_path.write_text("ready\n", encoding="utf-8")

        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            readable, _, _ = select.select([descriptor], [], [], 0.02)
            if readable:
                chunk = os.read(descriptor, 65536)
                if chunk:
                    buffer.extend(chunk)

            checks = (
                ("UTF8_OK", UTF8_INPUT in buffer, 3),
                ("BASE64_OK", BASE64_INPUT in buffer, 4),
                ("PASTE_OK", BRACKETED_PASTE in buffer, 5),
                (
                    "SIZE=91x33",
                    terminal_size() == EXPECTED_SIZE,
                    6,
                ),
            )
            for label, passed, row in checks:
                if passed and label not in reported:
                    emit(row, label)
                    reported.add(label)

            if len(reported) == 4 and release_path.is_file():
                emit(8, "RELEASED")
                return 0
        emit(10, "TIMEOUT")
        return 92
    finally:
        os.write(
            sys.stdout.fileno(),
            b"\x1b[?2004l\x1b[?1049l\x1b[?25h",
        )
        termios.tcsetattr(descriptor, termios.TCSANOW, before)


if __name__ == "__main__":
    raise SystemExit(main())
