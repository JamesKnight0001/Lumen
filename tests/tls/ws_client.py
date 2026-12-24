#!/usr/bin/env python3
"""`ws.connect` with a `wss://` address, against a TLS server on loopback.

    python tests/tls/ws_client.py [--engine vm,interp,llvm,asm]

On every engine of the system, with the optimizer on and off: a client talks to a server
whose certificate is checked, and servers with a wrong certificate are refused
with the same words. `make_certificates.sh` made the certificates. A program
trusts their authority because SSL_CERT_FILE names its file; nothing here turns a check off or changes the system's store.
LUMEN_BIN chooses the compiler.
"""
from __future__ import annotations

import argparse
import os
import ssl
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE.parent / "journeys"))
from processes import run_limited  # noqa: E402
from service import EXE, environment, lumen_bin  # noqa: E402
from ws_server import Server  # noqa: E402

CERTIFICATES = HERE / "certificates"
AUTHORITY = str(CERTIFICATES / "authority.pem")

TALK = """\
connected true
sent true
text text héllo
empty text\x20
binary binary [0, 127, 128, 255]
sent 16384 true
back 16384 true
sent 50000 true
back 50000 true
sent 1500000 true
back 1500000 true
bytes back true
after close false nil
slow text one byte at a time
first text with the handshake
second text two
third binary [105, 110, 32, 111, 110, 101]
control ping there?
control pong here
control text\x20
control close \x03\ufffd
cut text whole
cut nothing
name text localhost
refused -1
many 20
"""
THREADS = "received 1990000\nwoken true\n" + "visit\n" * 8

UNTRUSTED = ("ws.connect: the certificate of localhost is not signed by an authority that this computer trusts; "
             "SSL_CERT_FILE can name a PEM file with a private authority\n")
WRONG_NAME = ("ws.connect: the certificate of the server is not for localhost; "
              "use a name that is in the certificate\n")
EXPIRED = ("ws.connect: the certificate of localhost has expired or is not valid yet; "
           "renew it, or set the clock of this computer\n")
PURPOSE = "ws.connect: the certificate of localhost is not valid for a server\n"
NO_TLS = "ws.connect: the TLS handshake with localhost failed; does the server use TLS on this port?\n"


class Report:
    passed = failed = 0

    def check(self, name: str, got: str, want: str) -> None:
        if got == want:
            self.passed += 1
            print(f"PASS {name}")
            return
        self.failed += 1
        print(f"FAIL {name}")
        got_lines, want_lines = got.splitlines(), want.splitlines()
        for i in range(max(len(got_lines), len(want_lines))):
            g, w = (lines[i] if i < len(lines) else "(nothing)" for lines in (got_lines, want_lines))
            if g != w:
                print(f"  line {i + 1}: {g[:300]!r}\n  expected {w[:300]!r}")
                break


def commands(engine: str, folder: str, env: dict[str, str],
             client: str = "client", threads: str = "threads") -> dict[str, list[str]]:
    """How to run each program on `engine`."""
    lumen = str(lumen_bin())
    if engine in ("vm", "interp"):
        return {"client": [lumen, "run", f"--{engine}", str(HERE / f"{client}.lm")]}   # no threads
    programs = {}
    for role, name in (("client", client), ("threads", threads)):
        programs[role] = [os.path.join(folder, f"{name}-{engine}{EXE}")]
        code, out, err = run_limited([lumen, "build", "--backend", engine, str(HERE / f"{name}.lm"), "-o",
                                      programs[role][0]], timeout=600, env=env)
        if code != 0:
            sys.exit(f"FAIL {engine}: {name}.lm does not build\n{(out + err)[-2000:]}")
    return programs


def run(command: list[str], *arguments: str, trust: str | None, env: dict[str, str]) -> str:
    env = {k: v for k, v in env.items() if k not in ("SSL_CERT_FILE", "SSL_CERT_DIR")}
    if trust:
        env["SSL_CERT_FILE"] = trust
    code, out, err = run_limited(command + list(arguments), timeout=300, env=env)
    return out + err + ("" if code == 0 else f"exit code {code}\n")


def main() -> int:
    parser = argparse.ArgumentParser()
    # The ASM backend builds programs for Windows only.
    parser.add_argument("--engine", default="vm,interp,llvm,asm" if os.name == "nt" else "vm,interp,llvm")
    engines = parser.parse_args().engine.split(",")
    report = Report()
    with tempfile.TemporaryDirectory(prefix="lumen_wss_", ignore_cleanup_errors=True) as folder, \
            Server(str(CERTIFICATES / "good.pem")) as good, \
            Server(str(CERTIFICATES / "good.pem"), tls=ssl.TLSVersion.TLSv1_3) as newest, \
            Server(str(CERTIFICATES / "other_host.pem")) as other_host, \
            Server(str(CERTIFICATES / "expired.pem")) as expired, \
            Server(str(CERTIFICATES / "client_only.pem")) as client_only, \
            Server(str(CERTIFICATES / "self_signed.pem")) as self_signed, \
            Server(None) as no_tls, \
            Server(None, plain_websocket=True) as plain:

        def address(server: Server, host: str = "localhost") -> str:
            return f"{'ws' if server is plain else 'wss'}://{host}:{server.port}"

        def ask(name: str, command: list[str], want: str, *arguments: str, trust: str | None, env) -> None:
            report.check(name, run(command, *arguments, trust=trust, env=env), want)
            faults = "\n".join(good.seen() + newest.seen() + plain.seen())
            if faults:
                report.check(f"{name}: what the server saw", faults, "")

        for engine in engines:
            for optimizer in ("on", "off"):
                env = environment(LUMEN_RUN_NATIVE="0", LUMEN_VM_STRICT="1")
                if optimizer == "off":
                    env["LUMEN_NO_OPT"] = "1"
                run_with = commands(engine, folder, env)
                client, title = run_with["client"], f"{engine}, optimizer {optimizer}"
                ask(f"{title}: talk", client, TALK, "talk", address(good), trust=AUTHORITY, env=env)
                ask(f"{title}: talk over TLS 1.3", client, TALK, "talk", address(newest), trust=AUTHORITY, env=env)
                # The same without TLS, where the server is not told the name.
                for host in ("localhost", "[::1]") if len(plain.listeners) == 2 else ("localhost",):
                    ask(f"{title}: ws://{host}", client, TALK.replace("name text localhost", "name text None"), "talk",
                        address(plain, host), trust=None, env=env)
                if "threads" in run_with:
                    ask(f"{title}: threads", run_with["threads"], THREADS, address(good), trust=AUTHORITY, env=env)
                    ask(f"{title}: threads over TLS 1.3", run_with["threads"], THREADS, address(newest),
                        trust=AUTHORITY, env=env)
                # Only the authority of the good certificate is trusted here.
                ask(f"{title}: certificates", client,
                    "connected true\n" + WRONG_NAME + EXPIRED + UNTRUSTED + PURPOSE + NO_TLS,
                    "connect", address(good, "127.0.0.1"), address(other_host), address(expired), address(self_signed),
                    address(client_only), address(no_tls), trust=AUTHORITY, env=env)
                # On Windows net.tls_connect trusts the system alone (decision 0035).
                ask(f"{title}: net.tls_connect", client,
                    "refused\n" if os.name == "nt" else "sent true\nHTTP/1.1 403 Forbidden\nwrong name -1\n",
                    "net", str(good.port), str(other_host.port), trust=AUTHORITY, env=env)
                # And without SSL_CERT_FILE none of them.
                ask(f"{title}: no authority named", client, UNTRUSTED * 2, "connect", address(good),
                    address(self_signed), trust=None, env=env)
                ask(f"{title}: a file without certificates", client, UNTRUSTED, "connect", address(good),
                    trust=str(HERE / "client.lm"), env=env)
    print(f"RESULT: {report.passed} passed, {report.failed} failed")
    return 1 if report.failed else 0


if __name__ == "__main__":
    sys.exit(main())
