#!/usr/bin/env python3
"""Notes service journey: examples/notes used by a real HTTP client (APP-01).

    python Lumen/tests/journeys/notes.py --case api|web|load

api runs the packages' own tests, then starts the service on each engine and
checks create, read, update, delete and search, Unicode, input that looks
like SQL, 400/404/405 responses, and that notes survive a restart.

web uses the site in a headless browser: a note is created, edited, reloaded
and deleted, HTML in a note stays text, requests from other sites are
refused, and the page loads nothing from outside this computer.

load runs many clients at once, next to connections that stay silent, stall
or break off, and stops the service with a signal while it is busy. Accepted
requests must be answered and kept. It prints throughput, latency and memory.

The server listens on a free loopback port and the paths contain a space.
Set LUMEN_BIN to choose the compiler and LUMEN_BROWSER the browser.
"""
from __future__ import annotations

import argparse
import http.client
import json
import os
import platform
import re
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.parse import quote, urlencode

import browser

ROOT = Path(__file__).resolve().parent.parent.parent
EXE = ".exe" if os.name == "nt" else ""
CLEARED_ENV = ("LUMEN_VM", "LUMEN_VM_STRICT", "LUMEN_RUN_NATIVE", "LUMEN_NO_OPT")


PACKAGES = ("model", "router", "html")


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


def run(cmd, cwd):
    p = subprocess.run([str(c) for c in cmd], cwd=cwd, env=environment(), capture_output=True, timeout=300)
    out = (p.stdout + p.stderr).decode("utf-8", "replace")
    if p.returncode != 0:
        raise Failed(f"exit {p.returncode} from {' '.join(map(str, cmd[1:]))}:\n{out}")
    return out


class Service:
    """The running server. Leaving the block stops it."""

    def __init__(self, cmd, cwd, env):
        self.log: list[str] = []
        self.p = subprocess.Popen([str(c) for c in cmd], cwd=cwd, env=env, stdout=subprocess.PIPE,
                                  stderr=subprocess.STDOUT, encoding="utf-8", errors="replace",
                                  creationflags=getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0))
        ready = threading.Event()

        def read():
            for line in self.p.stdout:
                self.log.append(line)
                ready.set()
            ready.set()

        self.reader = threading.Thread(target=read, daemon=True)
        self.reader.start()
        ready.wait(60)
        m = re.match(r"listening on http://127\.0\.0\.1:(\d+)", self.log[0] if self.log else "")
        if not m:
            self.stop()
            raise Failed(f"the server did not start:\n{''.join(self.log)}")
        self.port = int(m.group(1))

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

    def call(self, method, path, body=None, headers={}):
        """(status, headers, decoded JSON or text)"""
        if body is not None and not isinstance(body, bytes):
            body = json.dumps(body, ensure_ascii=False).encode("utf-8")
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=30)
        try:
            c.request(method, path, body, headers)
            r = c.getresponse()
            data = r.read().decode("utf-8")
            if (r.getheader("Content-Type") or "").startswith("application/json"):
                data = json.loads(data)
            return r.status, r.headers, data
        except (OSError, http.client.HTTPException) as e:
            raise Failed(f"{method} {path}: {e!r}; server log:\n{''.join(self.log)}") from e
        finally:
            c.close()


def same(what, got, want):
    if got != want:
        raise Failed(f"{what}: expected {want!r}, got {got!r}")


def use(cmd, cwd, env, db: Path, threads):
    cmd = [*cmd, db, "0", threads]
    with Service(cmd, cwd, env) as s:
        same("empty list", s.call("GET", "/notes")[::2], (200, []))

        status, headers, note = s.call("POST", "/notes", {"title": "café ✓", "body": "日本 😀 \"quoted\"\n"})
        same("create", (status, note), (201, {"id": 1, "title": "café ✓", "body": "日本 😀 \"quoted\"\n"}))
        same("location", headers["Location"], "/notes/1")
        same("read", s.call("GET", "/notes/1")[::2], (200, note))

        sql = "x'); DROP TABLE notes; --"
        same("SQL as text", s.call("POST", "/notes", {"title": sql})[2], {"id": 2, "title": sql, "body": ""})
        same("newest first", [n["id"] for n in s.call("GET", "/notes")[2]], [2, 1])
        same("search", [n["id"] for n in s.call("GET", "/notes?q=" + quote("日本 😀"))[2]], [1])
        same("SQL in a search", s.call("GET", "/notes?q=" + quote("' OR 1=1 --"))[2], [])

        changed = {"id": 2, "title": "changed", "body": "b"}
        same("update", s.call("PUT", "/notes/2", {"title": "changed", "body": "b"})[::2], (200, changed))

        for name, body in [("invalid JSON", b"{"), ("not an object", [1]), ("no title", {"body": "x"}),
                           ("empty title", {"title": " "}), ("title is a number", {"title": 5}),
                           ("body is a list", {"title": "t", "body": []}), ("no body", None),
                           ("long title", {"title": "é" * 201})]:
            status, _, answer = s.call("POST", "/notes", body)
            same(name, status, 400)
            if not (isinstance(answer, dict) and answer.get("error")):
                raise Failed(f"{name}: no error text in {answer!r}")
        same("invalid update", s.call("PUT", "/notes/1", {"title": ""})[0], 400)

        for path in ("/notes/99", "/notes/abc", "/notes/1'", "/notes/-1", "/notes/99999999999999999999", "/other", "/edit/1/2"):
            same(f"GET {path}", s.call("GET", path)[0], 404)
        same("update nothing", s.call("PUT", "/notes/99", {"title": "t"})[0], 404)
        status, headers, _ = s.call("PATCH", "/notes/1")
        same("method", (status, headers["Allow"]), (405, "GET, PUT, DELETE"))

        same("delete", s.call("DELETE", "/notes/1")[0], 204)
        same("delete again", s.call("DELETE", "/notes/1")[0], 404)
    with Service(cmd, cwd, env) as s:
        same("after a restart", s.call("GET", "/notes")[::2], (200, [changed]))
        same("ids are not reused", s.call("POST", "/notes", {"title": "next"})[2]["id"], 3)


def form(s, path, headers={}, **fields):
    return s.call("POST", path, urlencode(fields).encode(),
                  {"Content-Type": "application/x-www-form-urlencoded", **headers})


def use_web(cmd, cwd, env, db: Path, program, threads):
    with Service([*cmd, db, "0", threads], cwd, env) as s, browser.Browser(program, db.with_suffix(".profile")) as b:
        site = f"http://127.0.0.1:{s.port}"
        titles = "[...document.querySelectorAll('article h2')].map(e => e.textContent)"
        hostile = """<script>document.title='run'</script> & "quotes" '<b>'"""

        b.open(site + "/")
        same("page title", b.eval("document.title"), "Notes")
        b.type("#title", "café ✓")
        b.type("#body", "日本 😀 + 100% & more")
        b.click("#save")
        same("created", b.eval(titles), ["café ✓"])
        same("text", b.eval("document.querySelector('article p').textContent"), "日本 😀 + 100% & more")
        same("address after saving", b.eval("location.pathname"), "/")

        b.type("#title", hostile)
        b.type("#body", "</textarea><img src=x onerror=alert(1)>")
        b.click("#save")
        same("HTML in a title", b.eval(titles), [hostile, "café ✓"])
        same("HTML was not run", b.eval("[document.title, document.querySelectorAll('img, article script, b').length]"),
             ["Notes", 0])

        b.click("article a.edit")
        same("edit form", b.eval("[document.querySelector('#title').value, document.querySelector('#body').value]"),
             [hostile, "</textarea><img src=x onerror=alert(1)>"])
        b.type("#title", "changed")
        b.type("#body", "line one\n\nline two")
        b.click("#save")
        b.reload()
        same("edited and reloaded", b.eval(titles), ["changed", "café ✓"])
        same("lines", b.eval("document.querySelector('article p').innerText"), "line one\n\nline two")

        b.open(site + "/?q=" + quote("日本"))
        same("search", b.eval(titles), ["café ✓"])
        same("search text kept", b.eval("document.querySelector('#q').value"), "日本")
        b.open(site + "/")
        b.click("article button.delete")
        same("deleted", b.eval(titles), ["café ✓"])

        b.open(site + "/edit/99")
        same("missing note", b.eval("document.body.innerText.includes('no such note.')"), True)

        status, headers, page = form(s, "/", title="  ", body="<i>kept</i>")
        same("empty title", status, 400)
        if "&lt;i&gt;kept&lt;/i&gt;" not in page or "title must be" not in page:
            raise Failed(f"the form lost its text:\n{page}")
        same("no form fields", s.call("POST", "/", b"\xff%zz&&==")[0], 400)
        same("edit nothing", form(s, "/edit/99", title="t", body="")[0], 404)
        for what, extra in [("another site", {"Origin": "https://example.com"}), ("no origin", {"Origin": "null"}),
                            ("another name for this computer", {"Host": "example.com"})]:
            same(what, form(s, "/", extra, title="x", body="")[0], 403)
            same(what + " (API)", s.call("POST", "/notes", {"title": "x"}, extra)[0], 403)
        same("reading by another name", s.call("GET", "/", None, {"Host": "example.com"})[0], 403)
        same("nothing was added", len(s.call("GET", "/notes")[2]), 1)
        policy = s.call("GET", "/")[1]["Content-Security-Policy"] or ""
        if "default-src 'none'" not in policy:
            raise Failed(f"content policy: {policy!r}")

        outside = [u for u in b.requested() if not u.startswith((site, "about:"))]
        same("requests to other places", outside, [])
        same("script errors and dialogs", b.problems(), [])


def use_load(cmd, cwd, env, db: Path):
    """Returns a line of measurements."""
    with Service([*cmd[:-1], db, "0", cmd[-1]], cwd, env) as s:
        times = []

        def visit(i):
            start = time.perf_counter()
            status, _, note = s.call("POST", "/notes", {"title": f"note {i}", "body": "x" * 200})
            same("create", status, 201)
            same("read", s.call("GET", f"/notes/{note['id']}")[2], note)
            same("update", s.call("PUT", f"/notes/{note['id']}", {"title": "changed"})[0], 200)
            same("delete", s.call("DELETE", f"/notes/{note['id']}")[0], 204)
            times.append((time.perf_counter() - start) / 4)
            return note["id"]

        def crowd(n):
            with ThreadPoolExecutor(16) as pool:
                ids = list(pool.map(visit, range(n)))
            same("different notes", len(set(ids)), n)

        silent = [s.connect() for _ in range(20)]
        crowd(50)
        before = s.memory()
        times.clear()
        start = time.perf_counter()
        crowd(200)
        seconds = time.perf_counter() - start

        for i in range(100):
            c = s.connect()
            c.sendall([b"GET /notes HTTP/1.1\r\n\r\n", b"POST /notes HTTP/1.1\r\nContent-Length: 50\r\n\r\nabc",
                       b"GET /no", b"\0\xff\r\n\r\n"][i % 4])
            if i % 8 < 4:       # break off instead of closing
                c.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("hh" if os.name == "nt" else "ii", 1, 0))
            c.close()
        same("after broken connections", s.call("GET", "/notes")[::2], (200, []))

        stalled = [s.connect() for _ in range(2)]
        for c in stalled:
            c.sendall(b"POST /notes HTTP/1.1\r\nContent-Length: 10\r\n\r\n{")
        same("next to stalled clients", s.call("GET", "/notes")[0], 200)
        start = time.perf_counter()

        def drip(c):
            """Send a byte now and then until the server hangs up."""
            try:
                while time.perf_counter() - start < 15:
                    c.sendall(b"x")
                    time.sleep(0.4)
            except OSError:
                pass

        dripping = s.connect()
        stalled.append(dripping)
        threading.Thread(target=drip, args=(dripping,), daemon=True).start()
        for c in stalled:
            c.settimeout(20)
            try:
                same("stalled request", c.recv(100), b"")
            except ConnectionError:
                pass
        if time.perf_counter() - start > 15:
            raise Failed("stalled or dripping clients were not given up")
        after = s.memory()

        kept, refused = [], []

        def write(i):
            while not refused:
                try:
                    kept.append(s.call("POST", "/notes", {"title": f"last {i}"})[2]["id"])
                except Failed:
                    refused.append(i)

        with ThreadPoolExecutor(8) as pool:
            jobs = [pool.submit(write, i) for i in range(8)]
            time.sleep(0.5)
            s.ask_to_stop()
            for j in jobs:
                j.result()
        same("exit status", s.p.wait(20), 0)
        s.reader.join(10)
        same("last line", s.log[-1].strip(), "stopped")
        errors = [line for line in s.log if "database" in line or "error" in line]
        same("server errors", errors, [])
        for c in silent + stalled:
            c.close()
    with Service([*cmd[:-1], db, "0", cmd[-1]], cwd, env) as s:
        stored = {n["id"] for n in s.call("GET", "/notes")[2]}
    lost = set(kept) - stored
    if lost or not kept:
        raise Failed(f"{len(lost)} of {len(kept)} answered requests were lost")
    if before and after - before > 8_000_000:
        raise Failed(f"memory grew from {before} to {after} bytes")
    times.sort()
    grown = f", memory {before / 1e6:.1f} to {after / 1e6:.1f} MB" if before else ""
    return (f"{800 / seconds:.0f} requests/s, median {times[len(times) // 2] * 1e3:.1f} ms, "
            f"99% {times[len(times) * 99 // 100] * 1e3:.1f} ms{grown}")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--case", choices=["api", "web", "load"], default="api")
    case = ap.parse_args().case
    web = case == "web"
    program = browser.find() if web else None
    if web and not program:
        print("SKIP no Chrome, Chromium or Edge; set LUMEN_BROWSER")
        return 0
    lumen = lumen_bin()
    if not lumen.is_file():
        print(f"FAIL no compiler at {lumen}\nRESULT: FAIL")
        return 1
    work = Path(tempfile.mkdtemp(prefix="lumen notes "))
    project = work / "notes"
    app = project / "app"
    main_lm = "src/main.lm"
    what = {"api": "api", "web": "web site", "load": "load"}[case]

    def serve(cmd, cwd, env, name, threads="1"):
        db = work / f"{name} notes.db"
        if case == "load":
            print(f"     {name}, {threads} thread(s): {use_load([*cmd, threads], cwd, env, db)}")
        elif web:
            use_web(cmd, cwd, env, db, program, threads)
        else:
            use(cmd, cwd, env, db, threads)

    def built(backend):
        def check():
            exe = work / f"notes_{backend}{EXE}"
            run([lumen, "build", "--backend", backend, main_lm, "-o", exe], app)
            serve([exe], work, environment(), backend, "4")

        return check

    steps = [] if case != "api" else [(f"{p} tests", lambda p=p: run([lumen, "test"], project / p)) for p in PACKAGES]
    steps += [
        (f"{what} on the VM", lambda: serve([lumen, "run", "--vm", main_lm], app,
                                            environment(LUMEN_VM_STRICT="1", LUMEN_RUN_NATIVE="0"), "vm")),
        (f"{what} on the interpreter", lambda: serve([lumen, "run", "--interp", main_lm], app,
                                                     environment(LUMEN_RUN_NATIVE="0"), "interp")),
        (f"{what} built with LLVM", built("llvm")),
    ]
    if os.name == "nt" and platform.machine().lower() in ("amd64", "x86_64"):
        steps.append((f"{what} built with ASM", built("asm")))
    failed = 0
    try:
        shutil.copytree(ROOT / "examples" / "notes", project)
        for name, step in steps:
            try:
                step()
                print(f"PASS {name}")
            except (Failed, OSError, RuntimeError, subprocess.TimeoutExpired) as e:
                failed += 1
                print(f"FAIL {name}: {e}")
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print(f"RESULT: {len(steps) - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
