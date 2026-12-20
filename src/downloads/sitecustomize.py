# SPDX-License-Identifier: GPL-3.0-or-later
# Jeton's download speed limit for its Python store helpers (Legendary and gogdl). Python loads
# this file in every helper process through PYTHONPATH. Each socket read takes its size from a
# token bucket shared by all of the helper's processes, so they download at the limit together.
# The limit is read again every second from Jeton's settings, so a change applies at once.

import json
import os
import time

_SETTINGS = os.environ.get("JETON_SETTINGS")
_BUCKET = os.environ.get("JETON_BUCKET")
_rate = 0
_checked = -1.0


def _limit():
    global _rate, _checked
    now = time.monotonic()
    if now - _checked >= 1:
        _checked = now
        try:
            with open(_SETTINGS, encoding="utf-8") as settings:
                _rate = max(int(json.load(settings).get("download_limit") or 0), 0)
        except (OSError, ValueError, TypeError, AttributeError):
            _rate = 0
    return _rate


def _take(size):
    rate = _limit()
    if rate <= 0 or size <= 0:
        return
    import fcntl
    import struct

    descriptor = os.open(_BUCKET, os.O_RDWR | os.O_CREAT, 0o600)
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX)
        now = time.monotonic()
        state = os.pread(descriptor, 16, 0)
        tokens = rate
        if len(state) == 16:
            then, saved = struct.unpack("dd", state)
            if 0 <= now - then < 60:
                # At most one second of data may arrive at full speed.
                tokens = min(rate, saved + (now - then) * rate)
        tokens -= size
        os.pwrite(descriptor, struct.pack("dd", now, tokens), 0)
    finally:
        os.close(descriptor)
    if tokens < 0:
        time.sleep(-tokens / rate)


def _limited(original):
    def read(self, *args, **kwargs):
        result = original(self, *args, **kwargs)
        _take(result if isinstance(result, int) else len(result))
        return result

    return read


if _SETTINGS and _BUCKET:
    import socket
    import ssl

    # Encrypted reads all pass through SSLSocket.read; plain ones through the socket.
    socket.socket.recv = _limited(socket.socket.recv)
    socket.socket.recv_into = _limited(socket.socket.recv_into)
    ssl.SSLSocket.read = _limited(ssl.SSLSocket.read)
