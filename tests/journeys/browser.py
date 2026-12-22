"""A small client for a headless Chromium browser over the DevTools protocol.

Only the standard library is used. LUMEN_BROWSER names the browser; without
it, the usual places for Chrome, Chromium and Edge are searched.
"""
from __future__ import annotations

import base64
import json
import os
import shutil
import socket
import struct
import subprocess
import time
import urllib.request
from pathlib import Path


def find():
    if os.environ.get("LUMEN_BROWSER"):
        return os.environ["LUMEN_BROWSER"]
    for name in ("google-chrome", "chromium", "chromium-browser", "chrome", "msedge"):
        if shutil.which(name):
            return shutil.which(name)
    places = [Path(os.environ[v]) / p for v in ("ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA") if v in os.environ
              for p in ("Google/Chrome/Application/chrome.exe", "Microsoft/Edge/Application/msedge.exe")]
    places += [Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")]
    return next((str(p) for p in places if p.is_file()), None)


class Browser:
    """One tab. Leaving the block closes the browser."""

    def __init__(self, program, profile: Path):
        cmd = [program, "--headless=new", "--remote-debugging-port=0", f"--user-data-dir={profile}", "--no-first-run",
               "--no-default-browser-check", "--disable-background-networking", "--disable-gpu", "about:blank"]
        if hasattr(os, "geteuid") and os.environ.get("CI"):
            cmd.insert(1, "--no-sandbox")
        self.p = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.events = []
        self.next_id = 0
        try:
            port_file = profile / "DevToolsActivePort"
            end = time.monotonic() + 60
            while not (port_file.is_file() and port_file.read_text().count("\n") >= 1):
                if time.monotonic() > end:
                    raise TimeoutError("the browser did not start")
                time.sleep(0.05)
            port = int(port_file.read_text().split("\n")[0])
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/list", timeout=30) as r:
                page = next(t for t in json.load(r) if t["type"] == "page")
            path = page["webSocketDebuggerUrl"].split(str(port), 1)[1]
            self.s = socket.create_connection(("127.0.0.1", port), timeout=60)
            key = base64.b64encode(os.urandom(16)).decode()
            self.s.sendall(f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                           f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n".encode())
            self.f = self.s.makefile("rb")
            if b"101" not in self.f.readline():
                raise OSError("the browser refused the connection")
            while self.f.readline() not in (b"\r\n", b""):
                pass
            for domain in ("Page", "Runtime", "Network"):
                self.send(f"{domain}.enable")
        except BaseException:
            self.close()
            raise

    def close(self):
        if hasattr(self, "s"):
            try:
                self.send("Browser.close")
            except (OSError, KeyError, struct.error, RuntimeError):
                pass
            self.f.close()
            self.s.close()
        try:
            self.p.wait(10)
        except subprocess.TimeoutExpired:
            self.p.kill()
            self.p.wait()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def _message(self):
        data = b""
        while True:
            a, b = self.f.read(2)
            n = b & 127
            if n == 126:
                n = struct.unpack(">H", self.f.read(2))[0]
            elif n == 127:
                n = struct.unpack(">Q", self.f.read(8))[0]
            part = self.f.read(n)
            if a & 15 in (0, 1, 2):
                data += part
                if a & 128:
                    return json.loads(data)

    def send(self, method, **params):
        self.next_id += 1
        data = json.dumps({"id": self.next_id, "method": method, "params": params}).encode()
        head = struct.pack("!BB", 0x81, 0x80 | 126) + struct.pack(">H", len(data)) if 125 < len(data) < 65536 else (
            struct.pack("!BB", 0x81, 0x80 | len(data)) if len(data) < 126 else
            struct.pack("!BB", 0x81, 0x80 | 127) + struct.pack(">Q", len(data)))
        mask = os.urandom(4)
        self.s.sendall(head + mask + bytes(c ^ mask[i & 3] for i, c in enumerate(data)))
        while True:
            m = self._message()
            if m.get("id") == self.next_id:
                if "error" in m:
                    raise RuntimeError(f"{method}: {m['error']}")
                return m["result"]
            self.events.append(m)

    def wait_load(self, start):
        """Wait until a page finished loading after event number `start`."""
        while not any(e["method"] == "Page.loadEventFired" for e in self.events[start:]):
            self.events.append(self._message())

    def open(self, url):
        start = len(self.events)
        self.send("Page.navigate", url=url)
        self.wait_load(start)

    def reload(self):
        start = len(self.events)
        self.send("Page.reload")
        self.wait_load(start)

    def eval(self, js):
        r = self.send("Runtime.evaluate", expression=js, returnByValue=True)
        if "exceptionDetails" in r:
            raise RuntimeError(f"{js}: {r['exceptionDetails']}")
        return r["result"].get("value")

    def click(self, selector):
        """Click where the element is, as a person would, and wait for the next page."""
        q = json.dumps(selector)
        self.eval(f"document.querySelector({q}).scrollIntoView()")
        x, y = self.eval(f"(()=>{{const r=document.querySelector({q}).getBoundingClientRect();"
                         "return [r.x+r.width/2, r.y+r.height/2]})()")
        start = len(self.events)
        for kind in ("mousePressed", "mouseReleased"):
            self.send("Input.dispatchMouseEvent", type=kind, x=x, y=y, button="left", clickCount=1)
        self.wait_load(start)

    def type(self, selector, text):
        """Replace a field's text by typing."""
        q = json.dumps(selector)
        self.eval(f"(()=>{{const e=document.querySelector({q}); e.focus(); e.select();}})()")
        self.send("Input.insertText", text=text)

    def requested(self):
        return [e["params"]["request"]["url"] for e in self.events if e["method"] == "Network.requestWillBeSent"]

    def problems(self):
        """Script errors, console messages and dialogs."""
        return [e for e in self.events if e["method"] in
                ("Runtime.exceptionThrown", "Runtime.consoleAPICalled", "Page.javascriptDialogOpening")]
