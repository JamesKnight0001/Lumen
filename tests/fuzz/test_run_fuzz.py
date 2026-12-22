"""Tests for run_fuzz.py. The engines are faked, so no compiler runs.

Run: python -m unittest discover -s Lumen/tests/fuzz -p "test_run_fuzz.py"
"""
import io
import json
import os
import shlex
import sys
import tempfile
import unittest
from contextlib import redirect_stdout

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import run_fuzz  # noqa: E402


def read(path):
    with open(path, encoding="utf-8") as fh:
        return fh.read()


def fake_runner(native="ok", vm="ok", interp="ok"):
    """Every engine prints the same thing unless told otherwise. Native builds
    write the executable the run step then starts."""
    def run(cmd, env, cwd, timeout):
        if "build" in cmd:
            if native == "build fails":
                return 1, "", "error: clang failed\n"
            exe = cmd[cmd.index("-o") + 1]
            open(os.path.join(cwd, exe), "w").close()
            return 0, "built\n", ""
        if "--interp" in cmd:
            mode = interp
        elif "--vm" in cmd:
            mode = vm
        else:
            mode = native
        if mode == "timeout":
            return None, "", ""
        if mode == "silent":
            return 0, "", ""
        if mode == "differs":
            return 0, "1\n3\n", ""
        if mode == "error":
            return 1, "", "runtime error[E0006]: boom\n"
        return 0, "1\n2\n", ""
    return run


class Runs(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.out = os.path.join(self.tmp.name, "failures")
        self.lumen = os.path.join(self.tmp.name, "lumen.exe")
        open(self.lumen, "w").close()

    def tearDown(self):
        self.tmp.cleanup()

    def fuzz(self, runner, *extra):
        argv = ["--lumen", self.lumen, "--out", self.out, "--generators", "1", "--first-seed", "5",
                "--seeds", "2", "--native-every", "5", "--jobs", "1", *extra]
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = run_fuzz.main(argv, runner=runner)
        return rc, buf.getvalue()

    def flagged(self):
        return sorted(os.listdir(self.out)) if os.path.isdir(self.out) else []

    def test_agreeing_engines_pass_and_report_counts(self):
        rc, out = self.fuzz(fake_runner())
        self.assertEqual(rc, 0, out)
        self.assertIn("RESULT: 2 passed, 0 failed", out)
        self.assertIn("native builds on 1", out)
        self.assertEqual(self.flagged(), [])

    def test_a_divergence_is_flagged_with_source_outputs_and_metadata(self):
        rc, out = self.fuzz(fake_runner(vm="differs"))
        self.assertEqual(rc, 1)
        self.assertIn("vm: output differs from interp", out)
        self.assertEqual(self.flagged(), ["gen1-5", "gen1-6"])
        d = os.path.join(self.out, "gen1-5")
        for f in ("source.lm", "interp.stdout", "vm.stdout", "vm.stderr", "llvm.stdout", "meta.json"):
            self.assertTrue(os.path.exists(os.path.join(d, f)), f)
        meta = json.loads(read(os.path.join(d, "meta.json")))
        self.assertEqual((meta["generator"], meta["seed"]), ("gen.py", 5))
        self.assertEqual(meta["engines"]["vm"]["env"], {"LUMEN_VM_STRICT": "1", "LUMEN_RUN_NATIVE": "0"})
        self.assertEqual(read(os.path.join(d, "vm.stdout")), "1\n3\n")

    def test_a_timeout_is_flagged(self):
        rc, out = self.fuzz(fake_runner(native="timeout"))
        self.assertEqual(rc, 1)
        self.assertIn("llvm: timeout after", out)
        self.assertEqual(self.flagged(), ["gen1-5"])

    def test_a_failed_build_is_flagged_with_its_output(self):
        rc, out = self.fuzz(fake_runner(native="build fails"))
        self.assertEqual(rc, 1)
        self.assertIn("llvm: build failed", out)
        err = read(os.path.join(self.out, "gen1-5", "llvm.stderr"))
        self.assertIn("clang failed", err)

    def test_missing_output_is_flagged_even_when_engines_agree(self):
        rc, out = self.fuzz(fake_runner(native="silent", vm="silent", interp="silent"))
        self.assertEqual(rc, 1)
        self.assertIn("interp: no output", out)

    def test_an_error_in_the_reference_is_flagged(self):
        rc, out = self.fuzz(fake_runner(native="error", vm="error", interp="error"))
        self.assertEqual(rc, 1)
        self.assertIn("reference stopped on an error", out)

    def test_error_reports_are_compared_up_to_the_stack_trace(self):
        head = "runtime error[E0006]: boom\n  --> p.lm:3:5\n"
        head += "     3 |     go()\n       |     ^\n"
        want = run_fuzz.norm("", head + "stack trace:\n  #0 get\n  #1 main\n", 1)
        self.assertEqual(run_fuzz.norm("", head + "stack trace:\n  #0 main\n", 1), want)
        for other in (head.replace("runtime error[E0006]", "error"), head.replace(":3:5", ":4:5"),
                      head.replace("       |     ^\n", ""), head.replace("go()", "stop()"),
                      head + "  = help: go away\n"):
            self.assertNotEqual(run_fuzz.norm("", other, 1), want)

    def test_the_replay_line_reproduces_the_failure_in_an_empty_directory(self):
        self.fuzz(fake_runner(), "--plant", "vm")
        meta = json.loads(read(os.path.join(self.out, "gen1-5", "meta.json")))
        args = shlex.split(meta["replay"])
        self.assertEqual(args[:2], ["python", "Lumen/tests/fuzz/run_fuzz.py"])
        empty = tempfile.mkdtemp(dir=self.tmp.name)
        here = os.getcwd()
        os.chdir(empty)
        try:
            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = run_fuzz.main(args[2:] + ["--lumen", self.lumen, "--out", "again"], runner=fake_runner())
        finally:
            os.chdir(here)
        self.assertEqual(rc, 1, buf.getvalue())
        self.assertIn("gen1 seed 5: vm: output differs from interp", buf.getvalue())
        self.assertEqual(os.listdir(os.path.join(empty, "again")), ["gen1-5"])

    def test_a_hung_grandchild_times_out_instead_of_blocking(self):
        import time
        script = os.path.join(self.tmp.name, "hang.py")
        with open(script, "w", encoding="utf-8") as fh:
            fh.write("import subprocess, sys, time\n"
                     "subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\n"
                     "time.sleep(60)\n")
        t0 = time.time()
        code, _, _ = run_fuzz.run_cmd([sys.executable, script], None, self.tmp.name, 1)
        self.assertIsNone(code)
        self.assertLess(time.time() - t0, 20)

    def test_generation_is_deterministic(self):
        for g in run_fuzz.GENERATORS.values():
            self.assertEqual(g(42).program(), g(42).program())


if __name__ == "__main__":
    unittest.main()
