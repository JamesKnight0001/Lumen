#!/usr/bin/env python3
"""Database journey: examples/database used by Redis protocol clients (APP-08).

The commands run on the interpreter, the VM and a native build. The native
build must also keep every change that it confirmed when it is killed in the
middle of writing, drop a record that was cut off at any byte, refuse a log
that is damaged before good records, and serve many clients at once without
growing.

Set LUMEN_BIN to choose the compiler.
"""
from __future__ import annotations

import random
import shutil
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from service import EXE, ROOT, Failed, Service, environment, lumen_bin, run


class Database(Service):
    READY = r"listening on 127\.0\.0\.1:(\d+)"

    def client(self):
        return Client(self.connect())


class Client:
    """One connection. Errors come back as ReplyError values."""

    def __init__(self, sock):
        self.sock = sock
        self.file = sock.makefile("rb")

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.file.close()
        self.sock.close()

    @staticmethod
    def encode(words):
        out = [b"*%d\r\n" % len(words)]
        for w in words:
            w = w if isinstance(w, bytes) else str(w).encode("utf-8", "surrogateescape")
            out.append(b"$%d\r\n%s\r\n" % (len(w), w))
        return b"".join(out)

    def reply(self):
        line = self.file.readline()
        if not line.endswith(b"\r\n"):
            raise ConnectionError("the server closed the connection")
        kind, rest = line[:1], line[1:-2]
        if kind == b"+":
            return rest.decode()
        if kind == b"-":
            return ReplyError(rest.decode())
        if kind == b":":
            return int(rest)
        if kind == b"$":
            if rest == b"-1":
                return None
            data = self.file.read(int(rest) + 2)
            if len(data) != int(rest) + 2:
                raise ConnectionError("the server closed the connection")
            return data[:-2].decode("utf-8", "surrogateescape")
        if kind == b"*":
            return [self.reply() for _ in range(int(rest))]
        raise Failed(f"not a reply: {line!r}")

    def __call__(self, *words):
        self.sock.sendall(self.encode(words))
        return self.reply()

    def many(self, commands):
        self.sock.sendall(b"".join(self.encode(c) for c in commands))
        return [self.reply() for _ in commands]


class ReplyError(str):
    pass


def same(got, want, what):
    if got != want or isinstance(got, ReplyError) != isinstance(want, ReplyError):
        raise Failed(f"{what}: got {got!r}, not {want!r}")


def use(cmd, cwd, env, log):
    """Every command, over one connection and split packets, and a restart."""
    with Database([*cmd, log, "0"], cwd, env) as s, s.client() as c:
        for words, want in [
            (["PING"], "PONG"), (["ping", "hi"], "hi"), (["ECHO", "a b"], "a b"),
            (["GET", "a"], None), (["SET", "a", "1"], "OK"), (["GET", "a"], "1"),
            (["SET", "a", "2", "NX"], None), (["SET", "b", "2", "XX"], None), (["SET", "a", "2", "xx"], "OK"),
            (["INCR", "a"], 3), (["INCRBY", "a", "-10"], -7), (["DECR", "n"], -1),
            (["SET", "text", "Grüße, 世界\r\n$5\r\n"], "OK"), (["GET", "text"], "Grüße, 世界\r\n$5\r\n"),
            (["SET", "", ""], "OK"), (["GET", ""], ""),
            (["INCR", "text"], ReplyError("ERR value is not an integer or out of range")),
            (["SET", "big", "9223372036854775807"], "OK"),
            (["INCR", "big"], ReplyError("ERR increment or decrement would overflow")),
            (["INCRBY", "a", "9223372036854775808"], ReplyError("ERR value is not an integer or out of range")),
            (["SET", "a", "1", "EX", "0"], ReplyError("ERR invalid expire time in 'set' command")),
            (["SET", "a", "1", "NOPE"], ReplyError("ERR syntax error")),
            (["MSET", "x1", "1", "x2", "2"], "OK"), (["MSET", "x1"], ReplyError("ERR wrong number of arguments for 'mset' command")),
            (["MGET", "x1", "none", "x2"], ["1", None, "2"]),
            (["KEYS", "x?"], ["x1", "x2"]), (["KEYS", "*i*"], ["big"]), (["EXISTS", "x1", "x1", "none"], 2),
            (["DEL", "x1", "none", "x2"], 2), (["DBSIZE"], 5),
            (["EXPIRE", "none", "5"], 0), (["TTL", "none"], -2), (["TTL", "a"], -1),
            (["EXPIRE", "a", "100"], 1), (["INCR", "a"], -6), (["TTL", "a"], 100), (["PERSIST", "a"], 1), (["PERSIST", "a"], 0),
            (["SET", "short", "x", "PX", "150"], "OK"), (["EXISTS", "short"], 1),
            (["EXPIRE", "n", "-1"], 1), (["EXISTS", "n"], 0),
            (["GET"], ReplyError("ERR wrong number of arguments for 'get' command")),
            (["DELETE", "a"], ReplyError("ERR unknown command 'DELETE'")),
            (["EXEC"], ReplyError("ERR EXEC without MULTI")),
            (["MULTI"], "OK"), (["INCR", "a"], "QUEUED"), (["GET", "a"], "QUEUED"),
            (["MULTI"], ReplyError("ERR MULTI calls can not be nested")), (["EXEC"], [-5, "-5"]),
            (["MULTI"], "OK"), (["SET", "a", "0"], "QUEUED"), (["DISCARD"], "OK"), (["GET", "a"], "-5"),
            (["MULTI"], "OK"), (["SET", "a", "0"], "QUEUED"),
            (["NOPE"], ReplyError("ERR unknown command 'NOPE'")),
            (["EXEC"], ReplyError("EXECABORT Transaction discarded because of previous errors.")), (["GET", "a"], "-5"),
        ]:
            same(c(*words), want, " ".join(words))
        time.sleep(0.2)
        same(c("GET", "short"), None, "GET after the time")
        # A command that arrives byte by byte, several at once, and by hand.
        slow = bytes(range(256)).decode("utf-8", "surrogateescape") + "é😀"
        for b in Client.encode(["SET", "slow", slow]):
            c.sock.sendall(bytes([b]))
        same(c.reply(), "OK", "a slow SET")
        same(c("GET", "slow"), slow, "its value")
        same(c.many([["SET", f"p{i}", i] for i in range(200)] + [["GET", "p199"]])[-1], "199", "a pipeline")
        c.sock.sendall(b"get  p7\r\n\r\nPING\r\n")
        same([c.reply(), c.reply()], ["7", "PONG"], "typed commands")
        with s.client() as other:
            for junk in [b"*1\r\n:5\r\n", b"*x\r\n", b"*1\r\n$-5\r\n", b"*1\r\n$2\r\nabcd\r\n"]:
                with s.client() as bad:
                    bad.sock.sendall(junk)
                    if not isinstance(bad.reply(), ReplyError) or bad.file.read(1) != b"":
                        raise Failed(f"{junk!r} was not refused")
            same(other("QUIT"), "OK", "QUIT")
            same(other.file.read(1), b"", "the end after QUIT")
        before = {k: c("GET", k) for k in c("KEYS", "*")}
        if len(before) != 205:
            raise Failed(f"{len(before)} keys, not 205")
    for rewrite in (False, True):
        with Database([*cmd, log, "0"], cwd, env) as s, s.client() as c:
            same({k: c("GET", k) for k in c("KEYS", "*")}, before, "the data after a restart")
            if not rewrite:
                size = log.stat().st_size
                same(c("BGREWRITEAOF"), "OK", "BGREWRITEAOF")
                if log.stat().st_size >= size:
                    raise Failed("a rewrite did not make the log shorter")
                same(c("SET", "p0", "after"), "OK", "SET after a rewrite")
                before["p0"] = "after"


def kill_it(exe, work):
    """Kill the server while eight clients write. What it confirmed is there."""
    log = work / "crash.log"
    confirmed = [0] * 8
    rng = random.Random(8)
    for round in range(8):
        with Database([exe, log, "0"], work, environment()) as s:
            with s.client() as c:
                for i, n in enumerate(confirmed):
                    got = int(c("GET", f"count{i}") or 0)
                    pair = int(c("GET", f"pair{i}") or 0)
                    # The change after the last reply may have reached the disk.
                    if got not in (n, n + 1) or pair != got:
                        raise Failed(f"round {round}: client {i} had {n} confirmed, found {got} and {pair}")
                    confirmed[i] = got

            def write(i):
                try:
                    with s.client() as c:
                        while True:
                            replies = c.many([["MULTI"], ["INCR", f"count{i}"], ["INCR", f"pair{i}"], ["EXEC"]])
                            confirmed[i] = replies[-1][0]
                except (OSError, ConnectionError):
                    pass

            threads = [threading.Thread(target=write, args=(i,)) for i in range(8)]
            for t in threads:
                t.start()
            time.sleep(0.2 + rng.random() * 0.3)
            s.p.kill()
            for t in threads:
                t.join()
    if min(confirmed) < 8:
        raise Failed(f"too few changes to mean something: {confirmed}")
    return f"{sum(confirmed)} changes kept over 8 kills"


def second_server(lumen, exe, source, work):
    """Two servers never share a log, also when only one of them is native."""
    log = work / "shared.log"
    vm = [lumen, "run", "--vm", "main.lm"]
    for first, first_dir, second, second_dir in (
        (vm, source, [exe], work), ([exe], work, vm, source), (vm, source, vm, source),
    ):
        env = environment(LUMEN_RUN_NATIVE="0")
        with Database([*first, log, "0"], first_dir, env):
            try:
                run([*second, log, "0"], second_dir, env)
                raise Failed("two servers used one log")
            except Failed as e:
                if "another server uses" not in str(e):
                    raise


def cut_log(exe, work):
    """A log cut anywhere in its last record gives the data before it."""
    log = work / "cut.log"
    with Database([exe, log, "0"], work, environment()) as s, s.client() as c:
        c("SET", "a", "old")
        whole = log.stat().st_size
        c.many([["MULTI"], ["SET", "a", "new"], ["SET", "b", "line\nline\n"], ["EXEC"]])
    data = log.read_bytes()
    damaged = work / "damaged.log"

    def start(content):
        damaged.write_bytes(content)
        with Database([exe, damaged, "0"], work, environment()) as s, s.client() as c:
            found = c("MGET", "a", "b")
            c("SET", "later", "1")
        with Database([exe, damaged, "0"], work, environment()) as s, s.client() as c:
            same(c("MGET", "a", "b", "later"), found + ["1"], "a second start")
        return found

    for end in range(whole, len(data) + 1, 3):
        same(start(data[:end]), ["old", None], f"a log of {end} bytes") if end < len(data) else None
    same(start(data), ["new", "line\nline\n"], "the whole log")
    same(start(data[:whole] + b"\0" * 4096), ["old", None], "a log that ends in zeros")
    changed = bytearray(data)
    changed[-4] ^= 1
    same(start(bytes(changed)), ["old", None], "a changed last record")
    changed = bytearray(data)
    changed[whole // 2] ^= 1
    damaged.write_bytes(bytes(changed))
    try:
        run([exe, damaged, "0"], work)
        raise Failed("the server used a log with damage in the middle")
    except Failed as e:
        if "is damaged at byte 0, and there are good records after it" not in str(e):
            raise
    same(damaged.read_bytes(), bytes(changed), "the damaged log")


def load(exe, work):
    """Fifty clients at once, one that never reads, and flat memory."""
    log = work / "load.log"
    with Database([exe, log, "0"], work, environment()) as s:
        def work_on(i, rounds, depth):
            with s.client() as c:
                for r in range(rounds):
                    replies = c.many([["SET", f"k{i}:{n}", f"{r}:{n}" * 8] for n in range(depth)]
                                     + [["GET", f"k{i}:{n}"] for n in range(depth)])
                    if replies != ["OK"] * depth + [f"{r}:{n}" * 8 for n in range(depth)]:
                        raise Failed(f"client {i} got other replies")

        def all_clients(rounds, depth):
            start = time.perf_counter()
            with ThreadPoolExecutor(50) as pool:
                list(pool.map(lambda i: work_on(i, rounds, depth), range(50)))
            return 50 * rounds * depth * 2 / (time.perf_counter() - start)

        single = all_clients(20, 1)
        all_clients(20, 20)
        before = s.memory()
        with s.client() as deaf, s.client() as c:
            c("SET", "blob", "x" * 1000000)
            deaf.sock.sendall(Client.encode(["GET", "blob"]) * 100)
            batches = all_clients(60, 20)
            same(c("PING"), "PONG", "PING next to a client that does not read")
            c("DEL", "blob")
        time.sleep(0.5)
        after = s.memory()
        # The runtime may keep up to the 64 MB that one client can have waiting.
        if before and after - before > 80 * 1024 * 1024:
            raise Failed(f"memory went from {before} to {after} bytes")
        for _ in range(3):
            all_clients(60, 20)
        last = s.memory()
        if before and last - after > 4 * 1024 * 1024:
            raise Failed(f"memory went from {after} to {last} bytes under the same load")
        s.ask_to_stop()
        if s.p.wait(20) != 0:
            raise Failed(f"exit {s.p.returncode} after a stop signal")
        s.reader.join(10)
        same(s.log[-1].strip(), "stopped", "the last line")
    mb = f"{last / 1048576:.1f} MB" if last else "unknown memory"
    return f"{single:,.0f} commands/s one at a time, {batches:,.0f}/s in groups of 40, {mb}"


def main() -> int:
    lumen = lumen_bin()
    if not lumen.is_file():
        print(f"FAIL no compiler at {lumen}\nRESULT: FAIL")
        return 1
    work = Path(tempfile.mkdtemp(prefix="lumen database "))
    source = work / "source"
    shutil.copytree(ROOT / "examples" / "database", source, ignore=shutil.ignore_patterns(".lumen_cache"))
    exe = work / f"database{EXE}"
    in_process = {"LUMEN_RUN_NATIVE": "0"}
    steps = [
        ("commands on the interpreter", lambda: use([lumen, "run", "--interp", "main.lm"], source,
                                                    environment(**in_process), work / "interp.log")),
        ("commands on the VM", lambda: use([lumen, "run", "--vm", "main.lm"], source,
                                           environment(LUMEN_VM_STRICT="1", **in_process), work / "vm.log")),
        ("native build", lambda: run([lumen, "build", "--backend", "llvm", "main.lm", "-o", exe], source) and None),
        ("commands in the native build", lambda: use([exe], work, environment(), work / "native.log")),
        ("killed while writing", lambda: kill_it(exe, work)),
        ("a second server on the same log", lambda: second_server(lumen, exe, source, work)),
        ("a log cut off or damaged", lambda: cut_log(exe, work)),
        ("many clients", lambda: load(exe, work)),
    ]
    failed = 0
    try:
        for name, step in steps:
            try:
                note = step()
                print(f"PASS {name}" + (f": {note}" if note else ""), flush=True)
            except Exception as e:  # a broken connection is a failure of the step, not of this script
                failed += 1
                print(f"FAIL {name}: {type(e).__name__}: {e}", flush=True)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print(f"RESULT: {len(steps) - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
