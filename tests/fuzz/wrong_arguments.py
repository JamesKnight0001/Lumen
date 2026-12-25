"""Call every library function and every method with wrong arguments (LIB-24).

    python tests/fuzz/wrong_arguments.py [--engines vm,interp,llvm,asm]
                                         [--module NAME] [--write FILE]

The functions come from the tables of docs/syntax/library.md, which a compiler
test keeps complete. Each one gets each value of VALUES in each place, inside
`try`. A call may give a value or raise an error. It fails the check if it ends
the program or hangs: the program is then started again after that call, so one
fault does not hide the next. --write keeps the list of faults, one per line,
to compare two compilers.

Every engine must also give the same value or the same error text for a call,
except for the functions in VARIES (LANG-102). If an argument of a method has a
wrong type, the text names the method as the program wrote it, what it takes and
what it got: TAKES says what each argument must be (LANG-98).

Left out are functions that are made to end the program, wait for somebody or
reach other programs, and functions that take an address and trust it.
"""
import argparse
import concurrent.futures
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
VALUES = ["nil", "-1", "0", "1", "9223372036854775807", "-9223372036854775807 - 1", "1.5", "true", '""', '"x"',
          "[]", '[nil, "a"]', "{}", '{"a": 1}', "nothing"]
GOOD = ["1", '"x"', "[1, 2]"]
CHUNK = 40
AT_END = "after the last call"

# A function with one of these parameters reads, writes or calls an address
# that it has to trust, or reaches another computer.
TRUSTED = {"address", "dst", "src", "url", "host"}
UNSAFE_MODULES = {"mem", "cffi", "arena", "simd"}
LEFT_OUT = {
    "os.exit", "os.system", "os.exec", "proc.spawn", "proc.kill", "proc.wait",
    "time.sleep", "thread.sleep_ms", "async.sleep_ms",
    # They wait for another thread or for a connection, which never comes here.
    "sync.mutex_lock", "sync.spinlock_lock", "sync.barrier_wait", "sync.channel_recv",
    # They run while the program is compiled.
    "fs.embed_text", "fs.embed_bytes",
    # A number is the address of the function that they call.
    "tensor.from_ptr", "gpu.launch", "thread.spawn",
}
METHODS = {
    "[3, 1, 2]": {"push": 1, "pop": 1, "insert": 2, "index": 1, "count": 1, "contains": 1, "sort": 0, "join": 1,
                  "map": 1, "filter": 1, "reduce": 2, "flat_map": 1, "any": 1, "all": 1, "sort_by": 1, "chunk": 1,
                  "group_by": 1, "zip": 1, "extend": 1, "remove": 1},
    # A list has no `repeat`, which is a compile error where the type is known.
    "hidden([3, 1, 2])": {"repeat": 1},
    '"a-b"': {"ljust": 1, "rjust": 1, "center": 1, "zfill": 1, "contains": 1, "count": 1, "find": 1, "rfind": 1,
              "replace": 2, "starts_with": 1, "ends_with": 1, "split": 1, "join": 1, "repeat": 1, "rsplit": 2,
              "partition": 1, "rpartition": 1, "startswith": 1, "endswith": 1, "strip": 1, "trim": 1, "lstrip": 1,
              "rstrip": 1},
    '{"a": 1}': {"has": 1, "get": 2, "contains": 1, "remove": 1, "pop": 2, "setdefault": 2, "update": 1},
}
# The value that these give depends on the machine or on the run: only its type
# is compared, and if it is a failure, and errors in full.
RANDOM, ADDRESS, SOCKET, GPU = "random", "an address in memory", "the number of a socket", "the GPU of the machine"
VARIES = {
    "crypto.random_bytes": RANDOM,
    "crypto.random_hex": RANDOM,
    "fs.mkstemp": RANDOM,
    "fs.stat": "the time of the change",
    "gpu.alloc": GPU,
    "gpu.alloc_managed": GPU,
    "gpu.alloc_pinned": GPU,
    "gpu.device_name": GPU,
    "gpu.init": GPU,
    "gpu.set_device": GPU,
    "gpu.stream_sync": GPU,
    "net.unix_connect": SOCKET,
    "net.unix_listen": SOCKET,
    "sync.barrier_new": ADDRESS,
    "sync.channel_new": ADDRESS,
    "tensor.from_list": ADDRESS,
    "tensor.full": ADDRESS,
    "tensor.ones": ADDRESS,
    "tensor.zeros": ADDRESS,
}
# The type of each argument, for methods that do not take every value.
FUNCTION, NUMBER, TEXT = "a function", "an int", "a string"
TAKES = {
    "[3, 1, 2]": {"pop": [NUMBER], "insert": [NUMBER, None], "join": [TEXT], "map": [FUNCTION], "filter": [FUNCTION],
                  "reduce": [None, FUNCTION], "flat_map": [FUNCTION], "any": [FUNCTION], "all": [FUNCTION],
                  "sort_by": [FUNCTION], "group_by": [FUNCTION], "chunk": [NUMBER], "zip": ["a list"],
                  "extend": ["a list"]},
    '"a-b"': {"ljust": [NUMBER], "rjust": [NUMBER], "center": [NUMBER], "zfill": [NUMBER], "contains": [TEXT],
              "count": [TEXT], "find": [TEXT, NUMBER], "rfind": [TEXT], "replace": [TEXT, TEXT],
              "starts_with": [TEXT], "ends_with": [TEXT], "startswith": [TEXT], "endswith": [TEXT],
              "split": [TEXT, NUMBER], "rsplit": [TEXT, NUMBER], "join": ["a list"], "repeat": [NUMBER],
              "partition": [TEXT], "rpartition": [TEXT], "strip": [TEXT], "trim": [TEXT], "lstrip": [TEXT],
              "rstrip": [TEXT]},
    '{"a": 1}': {"update": ["a map"]},
}


def type_of(value):
    """The name of the type of a value of VALUES or GOOD, as `type` gives it."""
    if value == "nil":
        return "nil"
    if value == "nothing":
        return "fn"
    if value == "true":
        return "bool"
    return {'"': "str", "[": "list", "{": "map"}.get(value[0], "f64" if "." in value else "i64")


def expected_text(receiver, name, arguments):
    """The error for the first argument of a wrong type, or None."""
    takes = {FUNCTION: "fn", NUMBER: "i64", TEXT: "str", "a list": "list", "a map": "map"}
    for argument, want in zip(arguments, TAKES.get(receiver, {}).get(name, [])):
        got = type_of(VALUES[int(argument[2:-1])] if argument.startswith("V[") else argument)
        if want and got != takes[want]:
            return f"{name}() takes {want}, got {got}"
    return None


def library_functions():
    text = (ROOT / "docs" / "syntax" / "library.md").read_text(encoding="utf-8")
    found = {}
    for module, name, params in re.findall(r"^\| `([a-z_0-9]+)\.([a-z_0-9]+)\(([^`]*)\)`", text, re.M):
        names = [p.split("=")[0].strip() for p in re.sub(r'"[^"]*"', "", params).split(",") if p.strip()]
        if module in UNSAFE_MODULES or f"{module}.{name}" in LEFT_OUT or TRUSTED & set(names):
            continue
        found.setdefault(module, []).append((name, len(names)))
    return found


def argument_lists(count):
    """Every value in every place, with each good value in the other places."""
    if count == 0:
        return []
    lists = []
    for place in range(count):
        for value in range(len(VALUES)):
            for good in GOOD if count > 1 else GOOD[:1]:
                lists.append([f"V[{value}]" if p == place else good for p in range(count)])
    for value in range(len(VALUES)):
        lists.append([f"V[{value}]"] * count)
    return [list(x) for x in dict.fromkeys(map(tuple, lists))]


def method_calls():
    """Each call with the receiver written out and with one whose type the
    compiler does not know, and the error that it must give, or None."""
    for receiver, methods in METHODS.items():
        for name, count in methods.items():
            for arguments in argument_lists(count):
                want = expected_text(receiver, name, arguments)
                for shown in (receiver, f"hidden({receiver})"):
                    yield f"{shown}.{name}({', '.join(arguments)})", want


def calls_of(module, functions):
    if module == "methods":
        return [call for call, _ in method_calls()]
    return [f"{module}.{name}({', '.join(a)})" for name, count in functions for a in argument_lists(count)]


def program(module, calls):
    lines = ["import os", "import io"]
    if module not in ("methods", "os", "io"):
        lines.append(f"import {module}")
    lines.append("fn nothing(): return nil")
    parts = range(0, len(calls), CHUNK)
    for part in parts:
        lines.append(f"fn part_{part}(V, first):")
        for n, call in enumerate(calls[part:part + CHUNK], part):
            lines += [f"    if {n} >= first:", f'        io.eprintln("#{n}")', "        try:",
                      f"            shown({n}, {call})", "        catch e:", f'            print("#{n} error", one_line(e))']
    lines += ["fn one_line(v): return str(v).replace(chr(10), ' ').replace(chr(13), ' ')",
              "fn shown(n, v): print(f'#{n} value {type(v)} {one_line(v)}')", "fn hidden(v):", "    return v", "fn main():", "    let first = int(os.user_args()[0])",
              f"    let V = [{', '.join(VALUES)}]"]
    lines += [f"    part_{part}(V, first)" for part in parts]
    lines.append('    io.eprintln("#done")')
    return "\n".join(lines) + "\n"


def wrong_texts(texts):
    """The method calls whose error is not the expected one, as (call, what happened).
    `texts` has what each call gave, by its number."""
    faults = []
    for n, (call, want) in enumerate(method_calls()):
        got = texts.get(n)
        if want and got != f"error {want}":
            faults.append((call, f"expected the error {want!r}, got {got!r}"))
    return faults


def differences(calls, results):
    """The calls that do not have the same outcome on every engine, as (call,
    engine, what it gave, first engine, what that gave)."""
    first, base = results[0]
    found = []
    for engine, gave in results[1:]:
        for n, call in enumerate(calls):
            a, b = base.get(n), gave.get(n)
            if a and b and comparable(call, a) != comparable(call, b):
                found.append((call, engine, b, first, a))
    return found


def comparable(call, outcome):
    """The part of an outcome that is the same on every engine."""
    reason = VARIES.get(call.split("(")[0])
    if reason and outcome.startswith("value "):
        kind, value = outcome.split(" ", 2)[1:]
        # 0 and -1 are how a function says that it failed.
        return kind, reason in (ADDRESS, SOCKET) and value in ("0", "-1")
    # Native code does not know the names of functions.
    return re.sub(r"<fn \w+>", "<fn>", outcome)


def sweep(command, folder, calls, timeout):
    """The calls that end the program or hang, as (call, what happened), and what
    the other calls gave, by the number of the call."""
    faults, texts, first = [], {}, 0
    while first < len(calls):
        try:
            done = subprocess.run(command + [str(first)], cwd=folder, stdin=subprocess.DEVNULL,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout)
            text, shown, ended = done.stderr, done.stdout, f"exit code {done.returncode}"
        except subprocess.TimeoutExpired as e:
            text, shown, ended = e.stderr or b"", e.stdout or b"", "hangs"
        # On Linux a call such as net.close(1) ends the output within a line.
        for n, error in re.findall(rb"^#(\d+) ((?:value|error) .*?)\r?\n", shown, re.M):
            texts[int(n)] = error.decode("utf-8", "replace")
        marks = re.findall(rb"#(\d+|done)\r?$", text, re.M)
        if marks and marks[-1] == b"done" and ended != "hangs":
            if ended != "exit code 0":
                faults.append((AT_END, ended))
            break
        if not marks:
            faults.append(("the start of the program", f"{ended}: {text[-300:].decode('utf-8', 'replace')}"))
            break
        at = len(calls) if marks[-1] == b"done" else int(marks[-1])
        faults.append((calls[at] if at < len(calls) else AT_END, ended))
        first = at + 1
    return faults, texts


def check(lumen, module, functions, engine, timeout):
    """What the calls of a module do on one engine: the module, the engine, the
    calls, the faults and what each call gave."""
    calls = calls_of(module, functions)
    with tempfile.TemporaryDirectory(prefix="lumen_wrong_", ignore_cleanup_errors=True) as folder:
        source = os.path.join(folder, "calls.lm")
        Path(source).write_text(program(module, calls), encoding="utf-8", newline="\n")
        work = os.path.join(folder, "work")
        os.mkdir(work)
        if engine in ("vm", "interp"):
            command = [lumen, "run", f"--{engine}", source]
        else:
            exe = os.path.join(folder, "calls.exe")
            built = subprocess.run([lumen, "build", "--backend", engine, source, "-o", exe],
                                   stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            if built.returncode != 0:
                return module, engine, calls, [("the build", built.stdout.decode("utf-8", "replace")[-400:])], {}
            command = [exe]
        faults, gave = sweep(command, work, calls, timeout)
        if module == "methods":
            faults += wrong_texts(gave)
        # Each engine works in a folder of its own.
        for name in {folder, os.path.realpath(folder)}:
            for shown in (name, name.replace("\\", "/")):
                gave = {n: text.replace(shown, "FOLDER") for n, text in gave.items()}
        return module, engine, calls, faults, gave


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--engines", default="vm,interp,llvm" + (",asm" if os.name == "nt" else ""))
    ap.add_argument("--module")
    ap.add_argument("--timeout", type=float, default=60)
    ap.add_argument("--write", metavar="FILE")
    args = ap.parse_args()
    name = "lumen.exe" if os.name == "nt" else "lumen"
    lumen = os.path.abspath(os.environ.get("LUMEN_BIN") or ROOT / "compiler" / "target" / "debug" / name)
    os.environ["LUMEN_RUN_NATIVE"] = "0"
    modules = library_functions()
    modules["methods"] = []
    jobs = [(m, f, e) for m, f in modules.items() if args.module in (None, m) for e in args.engines.split(",")]
    calls = failed = 0
    found, results = [], {}
    with concurrent.futures.ThreadPoolExecutor(max(2, (os.cpu_count() or 4) // 2)) as pool:
        waiting = [pool.submit(check, lumen, m, f, e, args.timeout) for m, f, e in jobs]
        for future in concurrent.futures.as_completed(waiting):
            module, engine, tried, faults, gave = future.result()
            results.setdefault(module, (tried, {}))[1][engine] = gave
            calls += len(tried)
            failed += bool(faults)
            for call, ended in faults:
                found.append(f"{engine}: {module}: {call}: {ended}")
                print(f"FAIL {found[-1]}", flush=True)
    faults = len(found)
    for module, (tried, gave) in sorted(results.items()):
        unequal = differences(tried, [(e, gave[e]) for e in args.engines.split(",")])
        failed += bool(unequal)
        for call, engine, got, first, wanted in unequal:
            found.append(f"DIFFERENT {module}: {call}: {engine} {got!r}, {first} {wanted!r}")
            if len(unequal) < 40 or args.module:
                print(found[-1], flush=True)
    if args.write:
        Path(args.write).write_text("\n".join(sorted(found)) + "\n", encoding="utf-8")
    print(f"{calls} calls, {faults} faults, {len(found) - faults} differences")
    print(f"RESULT: {len(jobs) + len(results) - failed} passed, {failed} failed")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
