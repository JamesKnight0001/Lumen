"""Planted-fault tests for the differential runner's engine matrix (TEST-08).

check_case() runs a case through a fake engine runner that returns a wrong
exit status, wrong output or a failed build for one engine and optimizer
setting; each must fail the case and name the combination. run_engine()
must pin the engine it claims to run.

    python -m unittest discover -s tests -p test_run_tests.py
"""
import os
import shutil
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import run_tests as rt  # noqa: E402

BOTH = next(f for f, mode, _ in rt.CASES if mode == "both" and rt.load_expected(f) is not None)
GOLDEN = rt.load_expected(BOTH)
unittest.addModuleCleanup(shutil.rmtree, rt._EXE_DIR, ignore_errors=True)
ERROR_CASE = next((f, e) for f, mode, e in rt.CASES if mode == "error_line")


def fake(golden=GOLDEN, bad=None, rc=0, err=""):
    """A runner that answers `golden` everywhere except the (engine, optimize)
    pair `bad`, which gets `bad_result`."""
    calls = []

    def runner(path, engine, optimize=True, stdin=None):
        calls.append((engine, optimize))
        if bad and (engine, optimize) == bad[0]:
            return bad[1]
        return rc, golden, err
    runner.calls = calls
    return runner


class EngineMatrix(unittest.TestCase):
    def test_agreeing_engines_pass_and_every_combination_runs(self):
        runner = fake()
        ok, label, problems, records = rt.check_case(BOTH, "both", None, runner)
        self.assertTrue(ok, problems)
        want = {(e, o) for e in rt.engines_for("both") for o in (True, False)}
        self.assertEqual(set(runner.calls), want)
        self.assertEqual(len(records), len(want))
        self.assertIn("vm", rt.engines_for("both"))
        self.assertIn("interp", rt.engines_for("both"))
        self.assertIn("llvm", rt.engines_for("both"))
        if rt.IS_WIN:
            self.assertIn("asm", rt.engines_for("both"))

    def test_wrong_status_on_one_combination_fails_and_names_it(self):
        runner = fake(bad=(("interp", False), (3, GOLDEN, "boom")))
        ok, _, problems, _ = rt.check_case(BOTH, "both", None, runner)
        self.assertFalse(ok)
        self.assertTrue(any(p.startswith("interp no-opt: exit 3") for p in problems), problems)

    def test_wrong_output_on_one_combination_fails_and_names_it(self):
        runner = fake(bad=(("llvm", True), (0, GOLDEN + "extra\n", "")))
        ok, _, problems, _ = rt.check_case(BOTH, "both", None, runner)
        self.assertFalse(ok)
        self.assertTrue(any(p.startswith("llvm: got") for p in problems), problems)

    def test_failed_build_fails_the_case(self):
        runner = fake(bad=(("llvm", False), (None, "", "BUILD FAILED:\nlink error")))
        ok, _, problems, _ = rt.check_case(BOTH, "both", None, runner)
        self.assertFalse(ok)
        self.assertTrue(any("BUILD FAILED" in p for p in problems), problems)

    def test_vm_output_differing_from_golden_fails(self):
        runner = fake(bad=(("vm", True), (0, "", "")))
        ok, _, problems, _ = rt.check_case(BOTH, "both", None, runner)
        self.assertFalse(ok)

    def test_missing_golden_fails(self):
        with mock.patch.object(rt, "load_expected", lambda f: None):
            ok, _, problems, _ = rt.check_case(BOTH, "both", None, fake())
        self.assertFalse(ok)
        self.assertTrue(any("MISSING golden" in p for p in problems))

    def test_expected_fault_must_fail_at_its_line_on_every_engine(self):
        fname, line = ERROR_CASE
        err = f"runtime error\n  --> line {line}\n"
        ok, _, problems, _ = rt.check_case(fname, "error_line", line, fake("", rc=1, err=err))
        self.assertTrue(ok, problems)
        exits_zero = fake("", rc=1, err=err, bad=(("asm" if rt.IS_WIN else "llvm", True), (0, "", "")))
        ok, _, problems, _ = rt.check_case(fname, "error_line", line, exits_zero)
        self.assertFalse(ok)
        self.assertTrue(any("exit 0, expected a runtime error" in p for p in problems), problems)
        wrong_line = fake("", rc=1, err=err, bad=(("vm", False), (1, "", "  --> line 999\n")))
        ok, _, problems, _ = rt.check_case(fname, "error_line", line, wrong_line)
        self.assertFalse(ok)

    def test_stdin_cases_must_agree_across_engines(self):
        runner = fake("a\n", bad=(("interp", True), (0, "b\n", "")))
        ok, _, problems, _ = rt.check_case(BOTH, "both_stdin", None, runner)
        self.assertFalse(ok)


class ExactErrors(unittest.TestCase):
    """check_error_exact() against a two-frame golden."""
    HEAD = "runtime error[E0006]: boom\n  --> f.lm:2:5\n"
    SOURCE = "     2 |     go()\n       |     ^\n"
    TRACE = "stack trace:\n  #0 get\n  #1 main\n"

    def wrong(self, engine, optimize, err, rc=1):
        return rt.check_error_exact(engine, optimize, rc, err, self.HEAD + self.SOURCE + self.TRACE)

    def test_hosted_engines_must_match_the_whole_golden(self):
        for engine in ("vm", "interp"):
            for opt in rt.OPT_SETTINGS:
                self.assertIsNone(self.wrong(engine, opt, self.HEAD + self.SOURCE + self.TRACE))
                self.assertIsNotNone(self.wrong(engine, opt, self.HEAD + self.TRACE))
                self.assertIsNotNone(self.wrong(engine, opt, self.HEAD + self.SOURCE + "stack trace:\n  #0 main\n"))

    def test_native_engines_must_print_the_source_lines(self):
        for engine in ("llvm", "asm"):
            self.assertIsNone(self.wrong(engine, False, self.HEAD + self.SOURCE + self.TRACE))
            self.assertIsNotNone(self.wrong(engine, False, self.HEAD + self.TRACE))
            self.assertIsNotNone(self.wrong(engine, False, self.HEAD.replace(":5", "") + self.SOURCE + self.TRACE))

    @unittest.skipUnless(rt.IS_WIN, "native traces have names on Windows only")
    def test_only_optimized_llvm_may_drop_inlined_frames(self):
        head = self.HEAD + self.SOURCE
        inlined = head + "stack trace:\n  #0 main\n"
        self.assertIsNone(self.wrong("llvm", True, inlined))
        self.assertIsNotNone(self.wrong("llvm", False, inlined))
        self.assertIsNotNone(self.wrong("asm", True, inlined))
        self.assertIsNotNone(self.wrong("llvm", True, head + "stack trace:\n  #0 get\n"))
        self.assertIsNotNone(self.wrong("llvm", True, head + "stack trace:\n  #0 other\n  #1 main\n"))

    def test_exit_status_must_be_one(self):
        self.assertIsNotNone(self.wrong("vm", True, self.HEAD + self.SOURCE + self.TRACE, rc=0))


class EngineSelection(unittest.TestCase):
    def test_a_program_that_never_ends_is_named(self):
        with tempfile.TemporaryDirectory() as td:
            hang = os.path.join(td, "hang.lm")
            with open(hang, "w") as fh:
                fh.write("print(\"before\")\nwhile true:\n    let x = 1\n")
            with mock.patch.object(rt, "TIME_LIMIT", 5):
                code, out, err = rt.run_engine(hang, "vm")
                ok, _, problems, _ = rt.check_case(hang, "build", None)
        self.assertIsNone(code)
        self.assertIn("no end after 5 s", err)
        self.assertFalse(ok)
        self.assertTrue(problems[0].startswith("llvm") and "no end after 5 s" in problems[0], problems)

    def test_a_program_that_does_not_start_fails_its_case_only(self):
        def run(cmd, **kw):
            if cmd[1:2] == ["build"]:
                return 0, "", ""
            raise OSError("blocked")
        with mock.patch.object(rt, "run_limited", run):
            ok, _, problems, _ = rt.check_case(BOTH, "build", None)
        self.assertFalse(ok)
        self.assertRegex(problems[0], r"^llvm: cannot start t\d+.*: blocked")

    def capture(self, engine, optimize=True):
        seen = []

        def run(cmd, **kw):
            seen.append((cmd, kw.get("env", {})))
            return 0, "", ""
        with mock.patch.object(rt, "run_limited", run), \
                mock.patch.dict(os.environ, {"LUMEN_VM_STRICT": "0", "LUMEN_NO_OPT": "1",
                                             "LUMEN_RUN_NATIVE": "1"}):
            rt.run_engine("case.lm", engine, optimize)
        return seen

    def test_vm_runs_strict_without_native_routing(self):
        (cmd, env), = self.capture("vm")
        self.assertEqual(cmd[1:3], ["run", "--vm"])
        self.assertEqual(env["LUMEN_VM_STRICT"], "1")
        self.assertEqual(env["LUMEN_RUN_NATIVE"], "0")
        self.assertNotIn("LUMEN_NO_OPT", env)

    def test_interp_runs_the_tree_interpreter_without_native_routing(self):
        (cmd, env), = self.capture("interp", optimize=False)
        self.assertEqual(cmd[1:3], ["run", "--interp"])
        self.assertEqual(env["LUMEN_RUN_NATIVE"], "0")
        self.assertNotIn("LUMEN_VM_STRICT", env)
        self.assertEqual(env["LUMEN_NO_OPT"], "1")

    def test_native_engines_build_with_their_backend(self):
        for engine in ("llvm", "asm"):
            build, run = self.capture(engine)
            self.assertEqual(build[0][1], "build")
            self.assertEqual(build[0][-2:], ["--backend", engine])
            self.assertTrue(run[0][0].startswith(rt._EXE_DIR))


if __name__ == "__main__":
    unittest.main()
