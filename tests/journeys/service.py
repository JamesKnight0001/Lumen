"""Starting a Lumen service, for the journeys that talk to one."""
from __future__ import annotations

import os
import re
import signal
import socket
import subprocess
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
EXE = ".exe" if os.name == "nt" else ""
CLEARED_ENV = ("LUMEN_VM", "LUMEN_VM_STRICT", "LUMEN_RUN_NATIVE", "LUMEN_NO_OPT")


class Failed(Exception):
    pass


def lumen_bin() -> Path:
    for var in ("LUMEN_BIN", "LUMEN_TEST_COMPILER"):
        if os.environ.get(var):
            return Path(os.environ[var]).resolve()
    return ROOT / "compiler" / "target" / "debug" / f"lumen{EXE}"


def environment(**extra):
    env = {k: v for k, v in os.environ.items() if k not in CLEARED_ENV}
    env.update(extra)
    return env


def run(cmd, cwd, env=None):
    p = subprocess.run([str(c) for c in cmd], cwd=cwd, env=env or environment(),
                       capture_output=True, timeout=300)
    out = (p.stdout + p.stderr).decode("utf-8", "replace")
    if p.returncode != 0:
        raise Failed(f"exit {p.returncode} from {' '.join(map(str, cmd[1:]))}:\n{out}")
    return out


class Service:
    """A running server. Leaving the block kills it."""

    # The line of output that says the server is ready. The group is the port.
    READY = r""

    def __init__(self, cmd, cwd, env):
        self.log: list[str] = []
        self.p = subprocess.Popen([str(c) for c in cmd], cwd=cwd, env=env, stdout=subprocess.PIPE,
                                  stderr=subprocess.STDOUT, encoding="utf-8", errors="replace",
                                  creationflags=getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0),
                                  start_new_session=os.name != "nt")
        ready = threading.Event()

        def read():
            for line in self.p.stdout:
                self.log.append(line)
                if re.match(self.READY, line):
                    ready.set()
            ready.set()

        self.reader = threading.Thread(target=read, daemon=True)
        self.reader.start()
        ready.wait(60)
        found = [m for m in (re.match(self.READY, line) for line in list(self.log)) if m]
        if not found:
            self.stop()
            raise Failed(f"the server did not start:\n{''.join(self.log)}")
        self.port = int(found[0].group(1))

    def stop(self):
        self.p.kill()
        self.p.wait()
        self.reader.join(10)
        self.p.stdout.close()

    def ask_to_stop(self):
        """As Ctrl+Break does on Windows, and `kill` elsewhere."""
        self.p.send_signal(signal.CTRL_BREAK_EVENT if os.name == "nt" else signal.SIGTERM)

    def connect(self):
        return socket.create_connection(("127.0.0.1", self.port), timeout=30)

    def memory(self):
        """Private memory in bytes, or None where this script cannot tell."""
        if os.name == "nt":
            import ctypes
            from ctypes import wintypes

            class Counters(ctypes.Structure):
                _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD),
                            ("sizes", ctypes.c_size_t * 8), ("private", ctypes.c_size_t)]

            c = Counters()
            c.cb = ctypes.sizeof(c)
            get = ctypes.windll.psapi.GetProcessMemoryInfo
            get.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD]
            return c.private if get(int(self.p._handle), ctypes.byref(c), c.cb) else None
        try:
            status = Path(f"/proc/{self.p.pid}/status").read_text()
        except OSError:
            return None
        return int(re.search(r"RssAnon:\s+(\d+)", status).group(1)) * 1024

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.stop()
