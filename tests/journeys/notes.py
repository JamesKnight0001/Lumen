#!/usr/bin/env python3
"""Notes service journey: examples/notes used by a real HTTP client (APP-01).

    python Lumen/tests/journeys/notes.py --case api|web

api runs the packages' own tests, then starts the service on each engine and
checks create, read, update, delete and search, Unicode, input that looks
like SQL, 400/404/405 responses, and that notes survive a restart.

web uses the site in a headless browser: a note is created, edited, reloaded
and deleted, HTML in a note stays text, requests from other sites are
refused, and the page loads nothing from outside this computer.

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
import subprocess
import sys
import tempfile
import threading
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
                                  stderr=subprocess.STDOUT, encoding="utf-8", errors="replace")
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


def use(cmd, cwd, env, db: Path):
    cmd = [*cmd, db, "0"]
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


def use_web(cmd, cwd, env, db: Path, program):
    with Service([*cmd, db, "0"], cwd, env) as s, browser.Browser(program, db.with_suffix(".profile")) as b:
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


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--case", choices=["api", "web"], default="api")
    web = ap.parse_args().case == "web"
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
    what = "web site" if web else "api"

    def serve(cmd, cwd, env, name):
        if web:
            use_web(cmd, cwd, env, work / f"{name} notes.db", program)
        else:
            use(cmd, cwd, env, work / f"{name} notes.db")

    def built(backend):
        def check():
            exe = work / f"notes_{backend}{EXE}"
            run([lumen, "build", "--backend", backend, main_lm, "-o", exe], app)
            serve([exe], work, environment(), backend)

        return check

    steps = [] if web else [(f"{p} tests", lambda p=p: run([lumen, "test"], project / p)) for p in PACKAGES]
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
