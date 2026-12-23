#!/usr/bin/env python3
"""The ports in examples/ports against CPython 3.11 (COMPAT-04).

    python Lumen/tests/ports/run_ports_test.py [--only json_tool,http_server,report]

Each port runs on the same inputs as the CPython program it was ported from,
through `lumen run` and as an LLVM build, and the results are compared byte for
byte. CPython writes `\\r\\n` for `\\n` in text mode on Windows and Lumen writes
`\\n`, so the line ends of CPython's text output are made `\\n` first.

The messages belong to CPython 3.11; without one the script says SKIP.
Set LUMEN_CPYTHON to choose it and LUMEN_BIN to choose the compiler. The
server listens on free loopback ports.
"""
from __future__ import annotations

import argparse
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
from pathlib import Path
from urllib.parse import quote

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "journeys"))
from service import EXE, ROOT, Service, environment, lumen_bin  # noqa: E402

PORTS = ROOT / "examples" / "ports"
ENGINES = ("run", "llvm")


def find_cpython() -> str | None:
    """A CPython 3.11: the one named, the running one, or an installed one."""
    named = os.environ.get("LUMEN_CPYTHON")
    local = Path(os.environ.get("LOCALAPPDATA", "")) / "Programs" / "Python" / "Python311" / "python.exe"
    candidates = [named] if named else [sys.executable, shutil.which("python3.11"), str(local),
                                        shutil.which("python3"), shutil.which("python")]
    probe = "import sys, platform; print(platform.python_implementation(), *sys.version_info[:2])"
    for c in candidates:
        if not c or not Path(c).is_file():
            continue
        try:
            p = subprocess.run([c, "-I", "-c", probe], capture_output=True, timeout=30)
        except OSError:
            continue
        if p.stdout.decode().split() == ["CPython", "3", "11"]:
            return c
    return None


class Checks:
    failed = 0

    def check(self, name: str, ours, theirs) -> None:
        if ours == theirs:
            print(f"PASS {name}")
            return
        self.failed += 1
        print(f"FAIL {name}")
        print(f"  cpython: {clip(theirs, ours)}")
        print(f"  lumen:   {clip(ours, theirs)}")


def clip(value, other) -> str:
    """The part of `value` around the first place where it differs from `other`."""
    a, b = repr(value), repr(other)
    at = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
    return ("..." if at > 60 else "") + a[max(0, at - 60):at + 140]


def build(port: str, out: Path) -> dict[str, list[str]]:
    """The command for each engine."""
    source = PORTS / port / "main.lm"
    exe = out / f"{port}{EXE}"
    p = subprocess.run([str(lumen_bin()), "build", "--backend", "llvm", str(source), "-o", str(exe)],
                       capture_output=True, env=environment(), timeout=600)
    if p.returncode != 0:
        raise SystemExit(f"FAIL build {port}\n{(p.stdout + p.stderr).decode('utf-8', 'replace')}")
    return {"run": [str(lumen_bin()), "run", str(source)], "llvm": [str(exe)]}


def run(cmd, cwd: Path, stdin: bytes = b""):
    p = subprocess.run(cmd, cwd=cwd, input=stdin, capture_output=True, env=environment(), timeout=300)
    return p.returncode, p.stdout, p.stderr


def text(data: bytes) -> bytes:
    """CPython's text-mode output with `\\n` line ends."""
    return data.replace(b"\r\n", b"\n") if os.name == "nt" else data


# ------------------------------------------------------------------ json.tool

SAMPLE = (b'{"b": [1, 2.50, 1e400, -1e400, -0.0, -0, 1E16, 1e15, 1e-7, 0.0001, 5e-324, 2.5e300,\n'
          b' 123456789012345678901234567890, -98765432109876543210, 123456789012345678.0, 100.0, NaN, -Infinity],\n'
          b' "a": "\xc3\xa9\xe2\x82\xac\xf0\x9f\x98\x80 \\u0041 \\ud83d\\ude00 \\u0000 \\/ \\b\\f\\n\\r\\t \\" \\\\ \x7f",\n'
          b' "dup": 1, "Z": true, "dup": {"x": null, "y": false}, "e": {}, "l": [], "n": [[], [{}]]}')

DEEP = b"[" * 500 + b"1" + b"]" * 500

# (name, arguments, standard input)
STDIN_CASES = [
    ("plain", [], SAMPLE),
    ("sort-keys", ["--sort-keys"], SAMPLE),
    ("sort-non-ascii", ["--sort-keys", "--no-ensure-ascii", "--compact"],
     '{"é": 1, "z": 2, "Z": 3, "\U0001F600": 4, "\uffff": 5, "": 6}'.encode()),
    ("indent-2", ["--indent", "2"], SAMPLE),
    ("indent-equals", ["--indent=1"], SAMPLE),
    ("indent-0", ["--indent", "0"], SAMPLE),
    ("indent-negative", ["--indent", "-3"], SAMPLE),
    ("tab", ["--tab"], SAMPLE),
    ("no-indent", ["--no-indent"], SAMPLE),
    ("compact", ["--compact"], SAMPLE),
    ("no-ensure-ascii", ["--no-ensure-ascii"], SAMPLE),
    ("abbreviated", ["--sort", "--comp"], SAMPLE),
    ("dash-input", ["-"], b"[1]"),
    ("lone-surrogates", ["--compact"], b'["\\ud800", "\\udc00x", "\\ud800\\u0041", "\\ud800\\ud800\\udc00"]'),
    ("surrogate-raw", ["--no-ensure-ascii"], b'["a\\ud800"]'),
    ("deep", ["--compact"], DEEP),
    ("deep-indented", ["--indent", "1"], DEEP),
    ("top-string", [], b'  "x"  '),
    ("top-number", [], b"-12.5e-3"),
    ("top-null", [], b"null\r\n"),
    ("crlf-lines", [], b'{\r\n "a": 1,\r\n}'),
    ("json-lines", ["--json-lines", "--compact"], b'{"a": 1}\n[2]\r\n"\xc3\xa9"'),
    ("json-lines-empty", ["--json-lines"], b""),
    ("json-lines-blank", ["--json-lines", "--compact"], b"[1]\n\n[2]\n"),
    ("json-lines-bad", ["--json-lines", "--compact"], b"[1]\n[2,]\n[3]\n"),
]

INVALID = {
    "empty": b"", "blank": b"  \n\t ", "open-object": b"{", "open-array": b"[1, 2",
    "number-key": b'{ 1.2:3.4}', "trailing-comma-array": b"[1,]", "trailing-comma-object": b'{"a":1,}',
    "no-colon": b'{"a" 1}', "no-value": b'{"a":}', "no-comma": b'["a" "b"]', "no-comma-object": b'{"a":1 "b":2}',
    "extra-data": b"[1] [2]", "leading-zero": b"012", "bare-word": b"tru", "single-quotes": b"['a']",
    "open-string": b'["abc', "open-escape": b'["abc\\', "bad-escape": b'["\\x41"]', "bad-u": b'["\\u12G4"]',
    "short-u": b'"\\u12', "bad-low-u": b'"\\ud800\\uzzzz"', "control": b'["a\tb"]', "newline-in-string": b'"a\nb"',
    "bom": b'\xef\xbb\xbf[1]', "column-counts-characters": '{"é\U0001F600": 1, x}'.encode(),
    "second-line": b'[\n  1,\n  oops\n]', "minus": b"-", "dot": b"1.", "exponent": b"1e", "plus": b"+1",
}
STDIN_CASES += [(f"invalid-{name}", [], data) for name, data in INVALID.items()]

# (name, arguments); these stop in argparse, which prints a usage line first.
USAGE_CASES = [
    ("unknown-option", ["--nope"]),
    ("indent-and-tab", ["--indent", "2", "--tab"]),
    ("tab-and-compact", ["--tab", "--compact"]),
    ("indent-not-int", ["--indent", "two"]),
    ("indent-missing", ["--indent"]),
    ("flag-with-value", ["--tab=1"]),
    ("too-many-files", ["a.json", "b.json", "c.json"]),
    ("missing-file", ["no such é.json"]),
]


def json_tool(c: Checks, cpython: str, work: Path) -> None:
    commands = build("json_tool", work)
    theirs_cmd = [cpython, "-I", "-X", "utf8", "-m", "json.tool"]
    name = "my data é 中.json"
    (work / name).write_bytes(SAMPLE)
    (work / "latin1.json").write_bytes(b'["\xe9"]')
    (work / "cut.json").write_bytes(b'["\xe2\x82')
    (work / "bad.json").write_bytes(b"[1,]")

    def compare(label, args, stdin=b"", usage=False):
        def trim(err: bytes):
            if usage:
                return err.splitlines()[-1:]
            # CPython counts from the start of the piece that it was writing,
            # the port from the start of the string.
            return re.sub(rb"(surrogates not allowed|in position) ?\d*", rb"\1", err) if label == "surrogate-raw" else err

        status, out, err = run(theirs_cmd + args, work, stdin)
        out, err = text(out), trim(text(err))
        for engine in ENGINES:
            got_status, got_out, got_err = run(commands[engine] + args, work, stdin)
            c.check(f"json_tool {label} [{engine}]", (got_status, got_out, trim(got_err)), (status, out, err))

    for label, args, stdin in STDIN_CASES:
        compare(label, args, stdin)
    for label, args in USAGE_CASES:
        compare(label, args, usage=True)
    compare("input-file", ["--sort-keys", name])
    compare("latin1-file", ["latin1.json"])
    compare("cut-utf8-file", ["cut.json"])

    # An output file: its content, and whether a broken input leaves it alone.
    for label, args in [("output-file", ["--indent", "3", name]),
                        ("output-kept", ["bad.json"]),
                        ("output-json-lines", ["--json-lines", "--compact", "lines.json"])]:
        (work / "lines.json").write_bytes(b"[1]\n[2]\n{")
        results = []
        for cmd in [theirs_cmd] + [commands[e] for e in ENGINES]:
            target = work / "out é.json"
            target.write_bytes(b"old\n")
            status, out, err = run(cmd + args + [target.name], work)
            results.append((status, out, err, target.read_bytes()))
        theirs = (results[0][0],) + tuple(text(x) for x in results[0][1:])
        for engine, ours in zip(ENGINES, results[1:]):
            c.check(f"json_tool {label} [{engine}]", ours, theirs)

    # Too deep for both: CPython stops with a traceback, the port with one line.
    for engine in ENGINES:
        status, out, err = run(commands[engine], work, b"[" * 100_000 + b"]" * 100_000)
        c.check(f"json_tool too-deep [{engine}]", (status, out, b"recursion depth" in err), (1, b"", True))


# --------------------------------------------------------------- http.server

CPYTHON_SERVER = """\
import functools, http.server, mimetypes, sys
# The built-in types only: the port has no Windows registry to add to them.
mimetypes._winreg = None
mimetypes.init([])
handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=sys.argv[1])
http.server.test(HandlerClass=handler, ServerClass=http.server.ThreadingHTTPServer, port=0, bind="127.0.0.1")
"""

SECRET = b"TOP SECRET: outside the served folder"
MTIME = 1_700_000_000  # Tue, 14 Nov 2023 22:13:20 GMT


class Server(Service):
    READY = r"Serving HTTP on 127\.0\.0\.1 port (\d+)"

    def stop(self):
        # `lumen run` of a program with threads starts the built program as a
        # child, which outlives its parent: end both.
        if os.name == "nt":
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(self.p.pid)], capture_output=True)
        else:
            os.killpg(os.getpgid(self.p.pid), signal.SIGKILL)
        self.p.wait()
        self.reader.join(10)
        self.p.stdout.close()

    def ask(self, target: str, method: str = "GET", headers=()):
        """(status, chosen headers, body) of one request, as sent."""
        lines = [f"{method} {target} HTTP/1.1", "Host: test", *headers, "Connection: close", "", ""]
        with self.connect() as s:
            s.sendall("\r\n".join(lines).encode("utf-8"))
            data = b""
            while chunk := s.recv(65536):
                data += chunk
        head, _, body = data.partition(b"\r\n\r\n")
        status = int(head.split()[1])
        sent = {}
        for line in head.split(b"\r\n")[1:]:
            name, _, value = line.partition(b":")
            sent[name.decode().lower()] = value.strip().decode("utf-8", "replace")
        chosen = {n: sent.get(n) for n in ("content-type", "content-length", "last-modified", "location")}
        if status == 304:
            del chosen["content-length"]  # CPython sends none, Lumen's server sends 0
        return status, chosen, body


def served_folder(work: Path) -> Path:
    root = work / "served é folder"
    files = {
        "hello.txt": b"hello\n", "my file é 中.txt": "gr\u00fc\u00df\n".encode(), "page.html": b"<p>page</p>",
        "data.json": b"{}", "style.css": b"p{}", "script.js": b"1", "pic.png": bytes(range(256)) * 40,
        "UPPER.TXT": b"U", "photo.JPG": b"J", "a.tar.gz": b"gz", "b.tgz": b"tgz", "c.xz": b"x", "d.Z": b"z",
        "noext": b"n", ".profile": b"p", "font.woff2": b"w", "empty.txt": b"", "a+b.txt": b"plus",
        "100%.txt": b"percent", "q#x & y'z;=.txt": b"signs", "big.bin": b"\x00\r\n\xff" * 100_000,
        "sub/inner.txt": b"inner", "sub/Zeta": b"", "sub/alpha": b"", "sub/\u00c9t\u00e9": b"",
        "withindex/index.html": b"<p>index</p>", "withhtm/index.htm": b"<p>htm</p>", "\u00e9 dir/x.txt": b"x",
    }
    for name, data in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        os.utime(path, (MTIME + 0.5, MTIME + 0.5))
    (root / "nothing").mkdir()
    (work / "secret.txt").write_bytes(SECRET)
    return root


def http_requests(secret: Path):
    """(label, target, method, headers)"""
    ims = "If-Modified-Since: "
    gets = [
        "/", "/hello.txt", "/hello.txt?a=1&b=%2f", "/hello.txt#frag", "/my%20file%20%C3%A9%20%E4%B8%AD.txt",
        "/page.html", "/data.json", "/style.css", "/script.js", "/pic.png", "/UPPER.TXT",
        "/photo.JPG", "/a.tar.gz", "/b.tgz", "/c.xz", "/d.Z", "/noext", "/.profile", "/font.woff2",
        "/empty.txt", "/a+b.txt", "/a%2Bb.txt", "/100%25.txt", "/100%.txt", "/q%23x%20%26%20y%27z%3B%3D.txt",
        "/big.bin", "/sub/", "/sub/inner.txt", "/sub", "/sub?x=1&y=/", "/sub?", "/sub#f", "//sub", "///sub/",
        "/%C3%A9%20dir", "/%C3%A9%20dir/", "/withindex/", "/withindex", "/withhtm/", "/nothing/",
        "/?<b>&x", "/sub/?q=%3Ci%3E", "/missing", "/missing/", "/sub/missing.txt", "/hello.txt/",
        "/HELLO.txt", "/sub//inner.txt", "/./sub/./inner.txt", "/sub/../hello.txt", "/%zz", "/%",
        # Ways out of the served folder.
        "/../secret.txt", "/%2e%2e/secret.txt", "/%2E%2E%2Fsecret.txt", "/..%2fsecret.txt",
        "/sub/../../secret.txt", "/sub/%2e%2e/%2e%2e/secret.txt", "//../secret.txt", "/..%5csecret.txt",
        "/%2e%2e%5csecret.txt", "/sub/..%5c..%5csecret.txt", "/..\\secret.txt", "/%252e%252e/secret.txt",
        "/c:/windows/win.ini", "/C%3A%5Cwindows%5Cwin.ini", "/%2Fc:%2Fwindows%2Fwin.ini", "/c:secret.txt",
        "/%5C%5Clocalhost%5Cc$", "//etc/passwd", "/%2Fetc%2Fpasswd", "/.../secret.txt", "/..;/secret.txt",
        "http://test/../secret.txt",
    ]
    real = str(secret).replace("\\", "/")
    out = [(t, t, "GET", ()) for t in gets]
    out.append(("absolute path", "/" + quote(real), "GET", ()))
    out.append(("absolute path, backslashes", "/" + quote(str(secret), safe=""), "GET", ()))
    for t in ["/hello.txt", "/pic.png", "/sub/", "/sub", "/missing", "/../secret.txt"]:
        out.append((f"HEAD {t}", t, "HEAD", ()))
    for method in ["POST", "DELETE", "OPTIONS", "get"]:
        out.append((method, "/hello.txt", method, ()))
    dates = {
        "same": "Tue, 14 Nov 2023 22:13:20 GMT", "later": "Wed, 15 Nov 2023 00:00:00 GMT",
        "earlier": "Tue, 14 Nov 2023 22:13:19 GMT", "rfc850": "Tuesday, 14-Nov-23 22:13:20 GMT",
        "asctime": "Tue Nov 14 22:13:20 2023", "no weekday": "14 Nov 2023 22:13:20 GMT",
        "no seconds": "Tue, 14 Nov 2023 22:14 GMT", "plus zero": "Wed, 15 Nov 2023 00:00:00 +0000",
        "minus zero": "Wed, 15 Nov 2023 00:00:00 -0000", "other zone": "Wed, 15 Nov 2023 00:00:00 +0100",
        "lower case": "wed, 15 nov 2023 00:00:00 gmt", "no zone": "Wed, 15 Nov 2023 00:00:00",
        "no such day": "Thu, 30 Feb 2024 00:00:00 GMT", "bad month": "Wed, 15 Foo 2023 00:00:00 GMT",
        "garbage": "yesterday", "empty": "", "huge": "Wed, 15 Nov 99999999999999 00:00:00 GMT",
        "epoch": "Thu, 01 Jan 1970 00:00:00 GMT",
    }
    for label, value in dates.items():
        out.append((f"since {label}", "/hello.txt", "GET", (ims + value,)))
    out.append(("since, with If-None-Match", "/hello.txt", "GET", (ims + dates["later"], 'If-None-Match: "x"')))
    out.append(("since, HEAD", "/hello.txt", "HEAD", (ims + dates["later"],)))
    out.append(("since, index page", "/withindex/", "GET", (ims + dates["later"],)))
    return out


# Where the port is stricter than CPython, which opens what these name on
# Windows. (label, target, status on Windows)
STRICTER = [
    ("stream of a file", "/hello.txt::$DATA", 404),
    ("dot dot space", "/..%20/secret.txt", 404),
    ("dot at the end", "/hello.txt.", 404),
    ("NUL in a name", "/hello.txt%00.html", 404),
    ("device name", "/NUL", 404),
    ("device name with extension", "/sub/con.txt", 404),
]


def http_server(c: Checks, cpython: str, work: Path) -> None:
    commands = build("http_server", work)
    root = served_folder(work)
    script = work / "cpython_server.py"
    script.write_text(CPYTHON_SERVER, encoding="utf-8")
    env = environment(PYTHONIOENCODING="utf-8")
    theirs = Server([cpython, "-I", "-u", "-X", "utf8", script, root], work, env)
    try:
        requests = http_requests(work / "secret.txt")
        answers = [theirs.ask(target, method, headers) for _, target, method, headers in requests]
        for engine in ENGINES:
            ours = Server(commands[engine] + ["0", "--bind", "127.0.0.1", "--directory", str(root)], work, env)
            try:
                leaked = []
                for (label, target, method, headers), expected in zip(requests, answers):
                    got = ours.ask(target, method, headers)
                    c.check(f"http_server {label} [{engine}]", got, expected)
                    if SECRET in got[2]:
                        leaked.append(target)
                for label, target, status in STRICTER:
                    got = ours.ask(target)
                    c.check(f"http_server {label} [{engine}]", (got[0], SECRET in got[2]), (status, False))
                c.check(f"http_server nothing from outside [{engine}]", leaked, [])
                # A client that says nothing does not hold up the next one.
                with ours.connect():
                    c.check(f"http_server beside an idle client [{engine}]", ours.ask("/hello.txt")[2], b"hello\n")
            finally:
                ours.stop()
    finally:
        theirs.stop()


# -------------------------------------------------------------------- report

HEADER = "order,region,rep,product,quantity,unit_price,note\n"


def report_inputs() -> dict[str, bytes]:
    # A checkout on Windows may have turned `\n` into `\r\n`.
    sample = (PORTS / "report" / "sales.csv").read_bytes().replace(b"\r\n", b"\n")
    rows = {
        "header-only": "",
        "one-order": "1,North,Ana,x,2,3.5,\n",
        "ties": "1,B,z,x,1,5,\n2,A,y,x,1,5,\n3,A,x,x,1,5,\n",
        "even-median": "".join(f"{i},N,r,p{i % 3},1,{i * 1.1},\n" for i in range(1, 9)),
        "big-and-negative": "1,N,a,x,-5,19.99,\n2,N,b,y,1000000000,123456789.5,\n3,S,c,z,1,1e300,\n"
                            "4,S,d,z,0,-1.0,\n5,W,e,z,-7,0.005,\n",
        "number-forms": "1,N,a,x, 7 ,  2.5 ,\n2,N,a,x,+3,1E3,\n3,N,a,x,007,.5,\n4,N,a,x,2.0,1,\n"
                        "5,N,a,x,1,5.,\n6,N,a,x,,1,\n7,N,a,x,1,abc,\n",
        "quoted": '1,"a, b","c ""d""",\"p\",1,2,"line one\nline two"\n2,"a, b",e,"q\"q",2,"3","\\ / \t"\n',
        "unicode": "1,Österreich,Zoë,café ☕,3,2.5,中文 \U0001F600\n2,österreich,éric,x,1,1,\n",
        "short-and-long-rows": "1,N,a\n2,N,a,x,1,2,n,extra,more\n\n3,,  ,x,1,2\n",
    }
    inputs = {name: (HEADER + body).encode() for name, body in rows.items()}
    inputs["sample"] = sample
    inputs["crlf"] = sample.replace(b"\n", b"\r\n")
    inputs["bom"] = b"\xef\xbb\xbf" + sample
    inputs["empty"] = b""
    inputs["other-columns"] = b"region,quantity,unit_price\nN,1,2\n"
    inputs["no-price-column"] = b"region,quantity\nN,1\n"
    return inputs


def report(c: Checks, cpython: str, work: Path) -> None:
    commands = build("report", work)
    script = work / "report.py"
    shutil.copy(PORTS / "report" / "report.py", script)
    theirs_cmd = [cpython, "-I", "-X", "utf8", str(script)]
    target = work / "out é.json"

    def answer(cmd, args):
        target.unlink(missing_ok=True)
        status, out, err = run(cmd + args, work)
        return status, out, err, target.read_bytes() if target.exists() else None

    cases = []
    for name, data in report_inputs().items():
        source = work / f"{name} ü.csv"
        source.write_bytes(data)
        cases.append((name, [source.name, target.name]))
    cases += [("no-output-file", ["sample ü.csv"]), ("no-input", ["missing.csv"]), ("no-arguments", [])]
    for name, args in cases:
        status, out, err, written = answer(theirs_cmd, args)
        theirs = (status, text(out), text(err), None if written is None else text(written))
        for engine in ENGINES:
            c.check(f"report {name} [{engine}]", answer(commands[engine], args), theirs)


SUITES = {"json_tool": json_tool, "http_server": http_server, "report": report}


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--only", help="comma-separated ports: " + ", ".join(SUITES))
    args = ap.parse_args()
    cpython = find_cpython()
    if cpython is None:
        print("SKIP: no CPython 3.11 found (set LUMEN_CPYTHON to one)")
        return 0
    sys.stdout.reconfigure(encoding="utf-8", errors="backslashreplace")
    c = Checks()
    with tempfile.TemporaryDirectory(prefix="lumen ports ") as tmp:
        for name in (args.only.split(",") if args.only else SUITES):
            work = Path(tmp) / name
            work.mkdir()
            SUITES[name](c, cpython, work)
    print(f"{c.failed} failed")
    return 1 if c.failed else 0


if __name__ == "__main__":
    sys.exit(main())
