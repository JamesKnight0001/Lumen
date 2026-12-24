#!/usr/bin/env python3
"""Debugs a Lumen program built with `-g` as a person would.

Breakpoints by file and line, steps, the frames of the callers and locals, in
the entry file and in an imported one. On Windows it runs the engine of WinDbg
on the .pdb file. Where gdb is installed, it runs that on the DWARF data.

    python tests/toolchain/debugger.py [--lumen PATH]
"""
import argparse
import ctypes
import os
import re
import shutil
import subprocess
import sys
import tempfile
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
SOURCE = HERE / "debug"
OUTPUT = "99 7 [2, 4] 12"


def marks():
    """Each mark `#@name` of the sources: (file, line)."""
    found = {}
    for path in sorted(SOURCE.glob("*.lm")):
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            mark = re.search(r"#@([\w-]+)", line)
            if mark:
                found[mark.group(1)] = (path.name, number)
    return found


class Failed(Exception):
    pass


def check(what, got, wanted):
    if got != wanted:
        raise Failed(f"{what}: got {got!r}, wanted {wanted!r}")


class WinDbg:
    """A session of dbgeng.dll, the engine of WinDbg, which is a part of Windows."""

    CLIENT, CONTROL = "27fe5639-8407-4f47-8364-ee118fb08ac8", "5182e668-105e-416e-ad92-24ef800424ba"

    def __init__(self, program):
        self.log = tempfile.mktemp(suffix=".log", dir=os.path.dirname(program))
        self.client, self.control = ctypes.c_void_p(), ctypes.c_void_p()
        client, control = (ctypes.create_string_buffer(uuid.UUID(i).bytes_le, 16) for i in (self.CLIENT, self.CONTROL))
        if ctypes.WinDLL("dbgeng").DebugCreate(client, ctypes.byref(self.client)) < 0:
            raise Failed("the debugger engine does not start")
        self._call(self.client, 0, ctypes.cast(control, ctypes.c_void_p), ctypes.pointer(self.control))
        self._call(self.control, 54, ctypes.c_uint32(0x20))  # stop when the process starts
        if program.endswith(".exe"):
            self._call(self.client, 13, ctypes.c_uint64(0), program.encode(), ctypes.c_uint32(2))
        else:
            self._call(self.client, 19, program.encode())  # only look at the file
        self._wait()
        for command in (f".sympath {os.path.dirname(program)}", ".lines -e", "l+t"):
            self.run(command)

    def _call(self, object_, index, *args):
        """Calls the method `index` of a COM object."""
        table = ctypes.cast(object_, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
        types = [ctypes.c_char_p if isinstance(a, bytes) else type(a) for a in args]
        return ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, *types)(table[index])(object_, *args)

    def _wait(self):
        if self._call(self.control, 93, ctypes.c_uint32(0), ctypes.c_uint32(20000)) != 0:
            raise Failed("the program does not stop within 20 seconds")

    def run(self, command):
        """What the engine prints for a command."""
        for each in (f".logopen /u {self.log}", command):
            self._call(self.control, 66, ctypes.c_uint32(1), each.encode(), ctypes.c_uint32(0))
        if command in ("g", "p"):
            self._wait()
        self._call(self.control, 66, ctypes.c_uint32(1), b".logclose", ctypes.c_uint32(0))
        text = Path(self.log).read_text(encoding="utf-16-le")
        echo = (command, ".logclose")
        return "\n".join(line for line in text.splitlines() if "log file" not in line and line not in echo)

    def break_at(self, place):
        self.run("bc *")
        self.run(f"bp `main!{place[0]}:{place[1]}`")

    def frames(self):
        """The calls of the program itself, innermost first: (function, (file, line))."""
        found = re.findall(r"main!(\S+?)(?:\+0x\w+)? \[.*?([\w-]+\.lm) @ (\d+)\]", self.run("k"))
        return [(name, (file, int(line))) for name, file, line in found]

    def locals(self):
        found = re.findall(r"^ *(\S+) = (.*)$", self.run("dv"), re.M)
        return {name: value.replace("0n", "") for name, value in found}

    def close(self):
        self._call(self.client, 24)  # end the process
        self._call(self.client, 26, ctypes.c_uint32(0))


def driver_symbols(lumen, folder):
    """Names and lines of a kernel driver, which has the target of MSVC."""
    def driver_names_and_lines():
        source, driver = os.path.join(folder, "driver.lm"), os.path.join(folder, "driver.sys")
        Path(source).write_text("fn clear(at: *u8):\n    at[0] = 7\n\n"
                                "export fn DriverEntry(driver: *u8, path: *u8) -> i32:\n"
                                "    clear(path)\n    return 0\n", encoding="utf-8")
        target = ("--kind", "freestanding", "--target", "x86_64-pc-windows-msvc")
        subprocess.run([lumen, "build", source, *target, "-g", "-o", driver], check=True, capture_output=True)
        debugger = WinDbg(driver)
        try:
            debugger.run(".reload /f")
            names = debugger.run("x driver!*")
            places = [debugger.run(f"u {at} L1") for at in ("`driver!driver.lm:2`", "driver!DriverEntry")]
        finally:
            debugger.close()
        found = re.findall(r"driver!(\S+) \[.*?([\w-]+\.lm) @ (\d+)\]", "\n".join(places))
        wanted = [("clear", "driver.lm", "2"), ("DriverEntry", "driver.lm", "4")]
        check("places", [found[0], found[-1]] if found else [], wanted)
        # LLVM put `clear` into its caller, and WinDbg knows.
        if not re.search(r"driver!clear = +\(inline caller\) driver!DriverEntry\+", names):
            raise Failed(f"no trace of the call inside DriverEntry: {names}")
    return driver_names_and_lines


def on_windows(program, at):
    names = {place: name for name, place in at.items()}

    def session(test):
        def run():
            debugger = WinDbg(program)
            try:
                test(debugger)
            finally:
                debugger.close()
        run.__name__ = test.__name__
        return run

    def breakpoints_frames_and_locals(d):
        d.break_at(at["area"])
        for w in (7, 3):
            d.run("g")
            check("frames", d.frames(), [("area", at["area"]), ("total", at["call"]), ("main", at["answer"])])
            seen = d.locals()
            check("parameters", (seen.get("w"), seen.get("h")), (str(w), "10"))
            d.run("p")
            check("one step", d.frames()[0], ("area", at["area-return"]))
            check("result", d.locals().get("result"), str(w * 10))

    def steps_visit_every_line(d):
        d.break_at(at["sum"])
        d.run("g")
        seen = ["sum"]
        while seen[-1] != "answer" and len(seen) < 30:
            d.run("p")
            place = d.frames()[0][1]
            seen.append(names.get(place, str(place)))
        check("steps", " ".join(seen), "sum label loop call add loop call add loop if then return answer")

    def every_marked_line_takes_a_breakpoint(d):
        for name, place in at.items():
            d.break_at(place)
            listed = re.findall(r"\[.*?([\w-]+\.lm) @ (\d+)\]", d.run("bl"))
            check(f"breakpoint at {name}", listed, [(place[0], str(place[1]))])

    def methods_and_values(d):
        d.break_at(at["grow"])
        d.run("g")
        check("frames", d.frames(), [("Box.grow", at["grow"]), ("main", at["grown"])])
        check("locals", sorted(d.locals()), ["by", "self"])
        d.break_at(at["values"])
        d.run("g")
        seen = d.locals()
        # The engine leaves out the closing quote after text that is not ASCII.
        wanted = {"text": '"a "q""', "word": '"h\u00e9', "yes": "true", "no": "false", "nothing": "nil", "half": 0.5,
                  "big": "4611686018427387904", "less": "-3", "items": "list of 3", "pairs": "map of 1",
                  "box": "Box", "own": "Own"}
        seen["half"] = float(seen["half"])
        check("values", {name: seen.get(name) for name in wanted}, wanted)
        inside = re.findall(r"^ +\[\"?(\w+)\"?\] +: (.*?) \[Type: any\]", d.run("dx box") + "\n" + d.run("dx items"), re.M)
        check("fields and items", inside, [("name", '"b"'), ("size", "3"), ("0", "1"), ("1", '"two"'), ("2", "list of 0")])

    return [session(t) for t in (breakpoints_frames_and_locals, steps_visit_every_line,
                                 every_marked_line_takes_a_breakpoint, methods_and_values)]


def with_gdb(program, at):
    def session():
        area, add = (":".join(map(str, at[name])) for name in ("area", "add"))
        commands = ["set breakpoint pending off", f"break {area}", "run", "bt", "info args", "next", "info locals",
                    "delete", f"break {add}", "continue", "bt 1", "delete", "continue"]
        # From a file: the gdb of a hosted Windows runner is a script that takes
        # an argument apart at its spaces.
        script = f"{program}.gdb"
        with open(script, "w", encoding="utf-8") as f:
            f.write("\n".join(commands) + "\n")
        done = subprocess.run(["gdb", "-batch", "-nx", "-x", script, program], capture_output=True, text=True, timeout=120)
        text = done.stdout
        # gdb shows a value whose type is known when the program runs as its 64 bits.
        for wanted in (rf" area \(w=.*, h=.*\) at .*{area}", rf" total \(boxes=.*\) at .*main.lm:{at['call'][1]}",
                       rf"result = {{bits = {0x7FF9 << 48 | 70}}}", rf"total \(.*\) at .*{add}", re.escape(OUTPUT)):
            if not re.search(wanted, text):
                raise Failed(f"gdb: no {wanted!r} in\n{text}{done.stderr}")
    session.__name__ = "gdb_session"
    return [session]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--lumen", default=os.environ.get("LUMEN_BIN"))
    options = parser.parse_args()
    built_here = HERE.parents[1] / "compiler/target/debug" / ("lumen.exe" if os.name == "nt" else "lumen")
    lumen = options.lumen or str(built_here)
    at = marks()
    passed = failed = 0
    with tempfile.TemporaryDirectory(prefix="lumen-debug-", ignore_cleanup_errors=True) as folder:
        for path in SOURCE.glob("*.lm"):
            shutil.copy(path, folder)
        program = os.path.join(folder, "main.exe" if os.name == "nt" else "main")
        built = subprocess.run([lumen, "build", "--backend", "llvm", "-g", "main.lm", "-o", program], cwd=folder,
                               capture_output=True, text=True)
        if built.returncode != 0:
            print("FAIL build\n" + built.stdout + built.stderr)
            return 1
        tests = [*on_windows(program, at), driver_symbols(lumen, folder)] if os.name == "nt" else []
        if shutil.which("gdb"):
            tests += with_gdb(program, at)
        elif tests:
            print("note: gdb is not installed, so nothing here reads the DWARF data")
        else:
            print("SKIP no debugger: gdb is not installed")
            return 0
        for test in tests:
            try:
                test()
                passed += 1
                print("PASS", test.__name__)
            except (Failed, OSError, subprocess.TimeoutExpired) as error:
                failed += 1
                print("FAIL", test.__name__, "-", error)
    print(f"RESULT: {passed} passed, {failed} failed")
    return 1 if failed or not passed else 0


if __name__ == "__main__":
    sys.exit(main())
