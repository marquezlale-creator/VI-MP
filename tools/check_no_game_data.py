#!/usr/bin/env python3
"""Fails if a file tracked by git looks like game data or a program, whatever its name.

VI:MP ships no game files (README, docs/SECURITY.md). This looks at the first bytes of every tracked file for the
signatures of RAGE archives and resources, game textures, audio and video, Xbox package images, and Windows
programs (a program in the repo is a binary nobody can review). Run from anywhere inside the repo:

    python3 -I tools/check_no_game_data.py

Exit 0: nothing found. Exit 1: the files found, one per line. The idea comes from Sawgrass' CI; written for VI:MP.
"""
import subprocess
import sys

# (what, offset, bytes)
SIGNATURES = [
    ("RAGE archive (RPF)", 0, b"RPF"),
    ("RAGE archive (RPF7)", 0, b"7FPR"),
    ("RAGE archive (RPF8)", 0, b"8FPR"),
    ("RAGE resource (RSC7)", 0, b"RSC7"),
    ("RAGE resource (RSC8)", 0, b"RSC8"),
    ("texture (DDS)", 0, b"DDS "),
    ("audio (Ogg)", 0, b"OggS"),
    ("audio (AWC)", 0, b"ADAT"),
    ("video (Bink)", 0, b"BIK"),
    ("video (Bink 2)", 0, b"KB2"),
    ("Xbox package image (XVD)", 0x200, b"msft-xvd"),
]

# Paths allowed to hold such bytes (none today). A prefix, relative to the repo's root.
ALLOWED = ()


def is_program(head: bytes) -> bool:
    """A Windows program or library: MZ, and "PE\\0\\0" where the header says."""
    if len(head) < 0x40 or head[:2] != b"MZ":
        return False
    at = int.from_bytes(head[0x3C:0x40], "little")
    return at + 4 <= len(head) and head[at:at + 4] == b"PE\0\0"


def check(path: str) -> str | None:
    try:
        with open(path, "rb") as f:
            head = f.read(0x1000)
    except OSError:
        return None
    for what, at, sig in SIGNATURES:
        if head[at:at + len(sig)] == sig:
            return what
    if is_program(head):
        return "Windows program (PE)"
    return None


def main() -> int:
    root = subprocess.run(["git", "rev-parse", "--show-toplevel"], capture_output=True, text=True, check=True).stdout.strip()
    files = subprocess.run(["git", "-C", root, "ls-files", "-z"], capture_output=True, check=True).stdout.split(b"\0")
    found = []
    for raw in files:
        if not raw:
            continue
        rel = raw.decode("utf-8", "replace")
        if rel.startswith(ALLOWED) and ALLOWED:
            continue
        what = check(f"{root}/{rel}")
        if what:
            found.append(f"{rel}: {what}")
    for line in found:
        print(line)
    if found:
        print(f"{len(found)} file(s) look like game data or programs: VI:MP ships none (docs/SECURITY.md).", file=sys.stderr)
        return 1
    print(f"no game data or programs in {len([f for f in files if f])} tracked files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
