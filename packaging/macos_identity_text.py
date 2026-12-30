#!/usr/bin/env python3
"""Normalize the Developer ID fingerprint and team ID copied into the Apple signing secrets (#80).

Values pasted from Keychain Access, a web page or a chat often carry spaces, colons and invisible
Unicode marks (U+200E, U+FEFF and others). fantuz/adamaudio-controller's signing stopped twice on
29 Dec 2026 because its stored fingerprint held such marks (its issues #219 and #222). This keeps
the accepted text narrow:

- APPLE_SIGN_ID: Unicode whitespace, invisible format marks, colons and hyphens are dropped; what
  remains must be exactly 40 ASCII hexadecimal digits. It is returned in capitals.
- APPLE_TEAM_ID: Unicode whitespace and invisible format marks are dropped; what remains must be
  exactly 10 ASCII capitals or digits. Colons and hyphens are not separators here.

Anything else, such as a printable label around the value or a control character, is refused. A
refusal names the secret and the expected form, never the value.

  python3 -I macos_identity_text.py    reads APPLE_SIGN_ID and APPLE_TEAM_ID from the environment
                                       and prints the normalized fingerprint, then the team ID.
"""
from __future__ import annotations

import os
import string
import sys
import unicodedata

HEX = frozenset(string.hexdigits)
TEAM = frozenset(string.ascii_uppercase + string.digits)


def _drop_invisible(text: str, separators: str = "") -> str:
    """Remove whitespace, Unicode format marks (category Cf) and the given separators."""
    return "".join(ch for ch in text
                   if not (ch.isspace() or unicodedata.category(ch) == "Cf" or ch in separators))


def fingerprint(text: str) -> str:
    value = _drop_invisible(text, ":-")
    if len(value) != 40 or not set(value) <= HEX:
        raise ValueError("APPLE_SIGN_ID must be the certificate's SHA-1 fingerprint: 40 hexadecimal digits "
                         "(spaces, colons and hyphens between them are fine).")
    return value.upper()


def team_id(text: str) -> str:
    value = _drop_invisible(text)
    if len(value) != 10 or not set(value) <= TEAM:
        raise ValueError("APPLE_TEAM_ID must be the 10-character Apple team ID, in capitals and digits.")
    return value


def main() -> int:
    try:
        sign_id = fingerprint(os.environ.get("APPLE_SIGN_ID", ""))
        team = team_id(os.environ.get("APPLE_TEAM_ID", ""))
    except ValueError as error:
        print(error, file=sys.stderr)
        return 1
    print(sign_id)
    print(team)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
