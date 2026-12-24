#!/usr/bin/env python3
"""`net.tls_*` against a TLS server on loopback, on every engine of the system,
with the optimizer on and off.

    python tests/tls/net_client.py [--engine vm,interp,llvm,asm]

On Linux a program trusts the authority of the test because SSL_CERT_FILE names
its file. On Windows net.tls_connect trusts the system alone (decision 0035), so
there the test only sees that the server is refused; `ws_client.py` covers the
same code with `ws.connect`.
"""
from __future__ import annotations

import argparse
import os
import ssl
import sys
import tempfile
import threading
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from ws_client import AUTHORITY, CERTIFICATES, Report, commands, environment, run  # noqa: E402
from ws_server import listen  # noqa: E402

TALK = """\
open true
11
none 0
longest 100
bytes 10000 wrong 0
after the end 0
closed -1 0
longest 7000
big 3000000
bye 0
send fails true
-1 -1 0
done
"""
THREADS = "received 400000\nwoken 0\n"


def serve(raw, context: ssl.SSLContext) -> None:
    try:
        with context.wrap_socket(raw, server_side=True) as sock:
            line = b""
            while not line.endswith(b"\n"):
                byte = sock.recv(1)
                if not byte:
                    return
                line += byte
            word, _, count = line.decode().strip().partition(" ")
            if word == "send":
                data = bytes(97 + i for i in range(26)) * (int(count) // 26 + 1)
                sock.sendall(data[:int(count)])
                sock.unwrap()
            while word == "echo":
                data = sock.recv(16384)
                if not data:
                    return
                sock.sendall(data)
    except OSError:
        pass   # a client that was refused, or went away


def accept(listener, context: ssl.SSLContext) -> None:
    while True:
        try:
            raw, _ = listener.accept()
        except OSError:
            return
        threading.Thread(target=serve, args=(raw, context), daemon=True).start()


def main() -> int:
    parser = argparse.ArgumentParser()
    # The ASM backend builds programs for Windows only.
    parser.add_argument("--engine", default="vm,interp,llvm,asm" if os.name == "nt" else "vm,interp,llvm")
    engines = parser.parse_args().engine.split(",")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(str(CERTIFICATES / "good.pem"))
    port, listeners = listen()
    for listener in listeners:
        threading.Thread(target=accept, args=(listener, context), daemon=True).start()
    report = Report()
    with tempfile.TemporaryDirectory(prefix="lumen_tls_", ignore_cleanup_errors=True) as folder:
        for engine in engines:
            for optimizer in ("on", "off"):
                env = environment(LUMEN_RUN_NATIVE="0", LUMEN_VM_STRICT="1")
                if optimizer == "off":
                    env["LUMEN_NO_OPT"] = "1"
                programs = commands(engine, folder, env, "net_talk", "net_threads")
                title = f"{engine}, optimizer {optimizer}"
                if os.name != "nt":
                    report.check(f"{title}: talk",
                                 run(programs["client"], "talk", str(port), trust=AUTHORITY, env=env), TALK)
                    if "threads" in programs:
                        report.check(f"{title}: threads",
                                     run(programs["threads"], "threads", str(port), trust=AUTHORITY, env=env), THREADS)
                report.check(f"{title}: an authority that nobody trusts",
                             run(programs["client"], "refused", str(port), trust=None, env=env), "-1\n")
    print(f"RESULT: {report.passed} passed, {report.failed} failed")
    return 1 if report.failed else 0


if __name__ == "__main__":
    sys.exit(main())
