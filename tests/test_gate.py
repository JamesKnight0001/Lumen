"""Contract tests for tests/gate.py (TEST-07).

Each test replaces gate.suites() with small child processes that pass,
fail, hang, print SKIP or report no cases, then checks the exit status, the
console lines and the JSON report. Logs and reports go to a temp directory.

    python -m unittest discover -s tests -p test_gate.py
"""
import contextlib
import io
import json
import os
import sys
import tempfile
import time
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import gate  # noqa: E402
import touched  # noqa: E402

PY = sys.executable


def child(code):
    """A suite command that runs `code` in a fresh Python."""
    return [PY, "-c", code]


def suite(name, code, level="fast", **kw):
    return gate.Suite(name, child(code), level=level, min_cases=kw.pop("min_cases", 0), **kw)


class GateContract(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="lumen_gate_test_")
        self.report = os.path.join(self.tmp.name, "report.json")
        patches = [
            mock.patch.object(gate, "HERE", self.tmp.name),
            mock.patch.object(gate, "git_head", lambda repo: {"head": "test", "dirty": False}),
        ]
        for p in patches:
            p.start()
            self.addCleanup(p.stop)
        self.addCleanup(self.tmp.cleanup)

    def run_gate(self, plan, *args, level="fast"):
        """Run gate.main() over `plan`; return (exit code, console, report)."""
        out = io.StringIO()
        argv = ["gate.py", level, "--report", self.report] + list(args)
        with mock.patch.object(gate, "suites", lambda: plan), mock.patch.object(sys, "argv", argv), \
                contextlib.redirect_stdout(out):
            try:
                gate.main()
                code = 0
            except SystemExit as e:
                code = e.code if isinstance(e.code, int) else 2
        with open(self.report, encoding="utf-8") as fh:
            return code, out.getvalue(), json.load(fh)

    def rec(self, report, name):
        return next(r for r in report["suites"] if r["suite"] == name)

    def test_all_passing_suites_exit_zero(self):
        code, out, rep = self.run_gate([suite("build", "pass"), suite("a", "print('ok')")])
        self.assertEqual(code, 0)
        self.assertEqual(rep["status"], "PASS")
        self.assertIn("GATE PASS: 2 pass, 0 fail, 0 skip", out)

    def test_failing_suite_fails_the_gate_with_its_first_failure_line(self):
        code = "print('[PASS] one'); print('[FAIL] two: wrong output'); raise SystemExit(1)"
        rc, out, rep = self.run_gate([suite("build", "pass"), suite("bad", code)])
        self.assertEqual(rc, 1)
        self.assertEqual(rep["status"], "FAIL")
        r = self.rec(rep, "bad")
        self.assertEqual(r["status"], "FAIL")
        self.assertIn("[FAIL] two: wrong output", r["reason"])
        self.assertNotIn("[PASS] one", r["reason"])
        self.assertIn("FAIL bad", out)

    def test_failing_suite_is_annotated_on_github_only(self):
        plan = [suite("bad", "print('FAIL case_7: 100% wrong'); raise SystemExit(1)"),
                suite("good", "print('error: expected by the test')")]
        for on_github in ("true", ""):
            with mock.patch.dict(os.environ, {"GITHUB_ACTIONS": on_github}):
                _, out, _ = self.run_gate(plan)
            notes = [ln for ln in out.splitlines() if ln.startswith("::error")]
            self.assertEqual(len(notes), 1 if on_github else 0)
            if on_github:
                self.assertIn("title=gate bad::", notes[0])
                self.assertIn("FAIL case_7: 100%25 wrong%0A", notes[0])

    def test_timeout_is_a_failure(self):
        hang = suite("hang", "import time; time.sleep(30)", timeout=1)
        rc, _, rep = self.run_gate([suite("build", "pass"), hang])
        self.assertEqual(rc, 1)
        self.assertEqual(self.rec(rep, "hang")["reason"], "timed out after 1s")

    def test_timeout_ends_programs_that_the_suite_started(self):
        code = "import subprocess, sys; subprocess.run([sys.executable, '-c', 'import time; time.sleep(20)'])"
        start = time.monotonic()
        rc, _, rep = self.run_gate([suite("build", "pass"), suite("hang", code, timeout=2)])
        self.assertEqual(rc, 1)
        self.assertEqual(self.rec(rep, "hang")["reason"], "timed out after 2s")
        self.assertLess(time.monotonic() - start, 15)

    def test_missing_required_input_is_a_failure(self):
        gone = os.path.join(self.tmp.name, "no_such_runner.py")
        rc, _, rep = self.run_gate([suite("build", "pass"), suite("needs", "pass", needs=[gone])])
        self.assertEqual(rc, 1)
        r = self.rec(rep, "needs")
        self.assertEqual(r["status"], "FAIL")
        self.assertIn("missing required input", r["reason"])

    def test_absent_tool_is_a_failure(self):
        tool = gate.Suite("tool", ["lumen-gate-test-no-such-tool"], level="fast", min_cases=0)
        rc, _, rep = self.run_gate([suite("build", "pass"), tool])
        self.assertEqual(rc, 1)
        r = self.rec(rep, "tool")
        self.assertEqual(r["status"], "FAIL")
        self.assertIn("cannot start", r["reason"])

    def test_zero_collected_cases_is_a_failure(self):
        empty = suite("empty", "print('RESULT: 0 passed, 0 failed')", counter=gate.count_runner,
                      min_cases=1)
        rc, _, rep = self.run_gate([suite("build", "pass"), empty])
        self.assertEqual(rc, 1)
        self.assertEqual(self.rec(rep, "empty")["reason"], "ran 0 cases, expected at least 1")

    def test_failed_cases_fail_even_when_the_child_exits_zero(self):
        lying = suite("lying", "print('RESULT: 5 passed, 2 failed')", counter=gate.count_runner)
        rc, _, rep = self.run_gate([suite("build", "pass"), lying])
        self.assertEqual(rc, 1)
        self.assertEqual(self.rec(rep, "lying")["reason"], "2 failed")

    def test_child_that_prints_skip_is_a_skip_with_its_reason(self):
        sk = suite("sk", "print('SKIP no gcc on PATH')")
        rc, out, rep = self.run_gate([suite("build", "pass"), sk])
        self.assertEqual(rc, 0)
        r = self.rec(rep, "sk")
        self.assertEqual(r["status"], "SKIP")
        self.assertIn("no gcc on PATH", r["reason"])
        self.assertIn("SKIP sk", out)
        self.assertNotIn("PASS sk", out)

    def test_skip_line_does_not_hide_a_nonzero_exit(self):
        bad = suite("bad", "print('SKIP partly'); raise SystemExit(3)")
        rc, _, rep = self.run_gate([suite("build", "pass"), bad])
        self.assertEqual(rc, 1)
        self.assertEqual(self.rec(rep, "bad")["status"], "FAIL")

    def test_build_failure_fails_every_later_suite(self):
        plan = [suite("build", "raise SystemExit(1)"), suite("a", "pass")]
        rc, _, rep = self.run_gate(plan)
        self.assertEqual(rc, 1)
        self.assertEqual(self.rec(rep, "a")["status"], "FAIL")
        self.assertEqual(self.rec(rep, "a")["reason"], "build failed")

    def test_stale_report_is_replaced_before_any_suite_runs(self):
        with open(self.report, "w", encoding="utf-8") as fh:
            json.dump({"status": "PASS", "run_id": "old"}, fh)
        # The first suite reads the report while it runs, before any per-suite save.
        peek = gate.Suite("peek", child("import json,sys; print('seen', json.load(open(sys.argv[1]))"
                                        "['status'])") + [self.report], level="fast", min_cases=0)
        rc, _, rep = self.run_gate([peek, suite("build", "pass")])
        self.assertEqual(rc, 0)
        self.assertNotEqual(rep["run_id"], "old")
        log = os.path.join(rep["log_dir"], "peek.log")
        with open(log, encoding="utf-8") as fh:
            self.assertIn("seen running", fh.read())

    def test_checkout_scope_skips_sibling_suites_with_a_reason(self):
        ws = suite("sibling", "raise SystemExit(1)", workspace=True)
        rc, _, rep = self.run_gate([suite("build", "pass"), ws], "--scope", "checkout")
        self.assertEqual(rc, 0)
        self.assertEqual(rep["scope"], "checkout")
        r = self.rec(rep, "sibling")
        self.assertEqual(r["status"], "SKIP")
        self.assertIn("checkout scope", r["reason"])

    def test_workspace_scope_requires_the_sibling(self):
        gone = os.path.join(self.tmp.name, "NoSuchSibling")
        ws = suite("sibling", "pass", workspace=True, needs=[gone])
        rc, _, rep = self.run_gate([suite("build", "pass"), ws], "--scope", "workspace")
        self.assertEqual(rc, 1)
        self.assertIn("missing required input", self.rec(rep, "sibling")["reason"])

    def test_windows_only_suite_skips_elsewhere_with_a_reason(self):
        win = suite("win", "raise SystemExit(1)", windows_only=True)
        with mock.patch.object(gate, "IS_WIN", False):
            rc, _, rep = self.run_gate([suite("build", "pass"), win])
        self.assertEqual(rc, 0)
        self.assertEqual(self.rec(rep, "win")["reason"], "Windows-only suite")

    def test_only_records_unselected_suites_as_skipped(self):
        plan = [suite("build", "pass"), suite("a", "raise SystemExit(1)")]
        rc, _, rep = self.run_gate(plan, "--only", "build")
        self.assertEqual(rc, 0)
        self.assertEqual(self.rec(rep, "a")["reason"], "not selected by --only")

    def test_unknown_only_name_is_an_error(self):
        out = io.StringIO()
        argv = ["gate.py", "fast", "--report", self.report, "--only", "nope"]
        with mock.patch.object(gate, "suites", lambda: [suite("build", "pass")]), \
                mock.patch.object(sys, "argv", argv), contextlib.redirect_stdout(out):
            with self.assertRaises(SystemExit) as cm:
                gate.main()
        self.assertIn("unknown suite", str(cm.exception.code))

    def test_real_plan_builds_first_and_full_contains_fast(self):
        names = [s.name for s in gate.suites()]
        self.assertEqual(names[0], "build")
        fast = [s.name for s in gate.suites() if s.level == "fast"]
        self.assertTrue(set(fast) <= set(names))
        self.assertIn("differential", fast)

    def test_nightly_seed_comes_from_the_environment(self):
        def command():
            return next(s.cmd for s in gate.suites() if s.name == "fuzz-nightly")

        with mock.patch.dict(os.environ, {"LUMEN_FUZZ_FIRST_SEED": "42001"}):
            self.assertEqual(command()[-1], "42001")
        with mock.patch.dict(os.environ, {"LUMEN_FUZZ_FIRST_SEED": "1; rm"}):
            with self.assertRaises(SystemExit):
                command()



class Touched(unittest.TestCase):
    """The suites that `--changed` picks from the real plan."""

    def chosen(self, *files):
        return touched.suites_for(files, gate.suites())[0]

    def test_a_runtime_file_selects_the_c_and_threads_suites(self):
        chosen = self.chosen("compiler/runtime/lumen_rt/values.c")
        for name in ("threads", "c-warnings", "c-ordered-map", "c-alloc-accounting", "c-scratch-unwind",
                     "c-literal-race", "c-runtime-safety", "abi", "dll"):
            self.assertIn(name, chosen)
        self.assertNotIn("kernel-example", chosen)

    def test_every_change_selects_the_fast_level(self):
        fast = {s.name for s in gate.suites() if s.level == "fast"}
        self.assertLessEqual(fast, self.chosen("README.md"))
        self.assertIn("docs", self.chosen("docs/syntax/async.md"))
        self.assertNotIn("threads", self.chosen("docs/syntax/async.md"))

    def test_a_file_without_a_rule_selects_everything(self):
        self.assertEqual(self.chosen("compiler/src/brand_new_pass.rs"), {s.name for s in gate.suites()})
        self.assertEqual(self.chosen(), set())

    def test_the_file_of_a_suite_selects_that_suite(self):
        self.assertIn("threads", self.chosen("tests/concurrency/run_mt_test.py"))
        self.assertIn("encrypted-websockets", self.chosen("tests/tls/ws_server.py"))
        self.assertIn("examples", self.chosen("tests/examples.py"))

    def test_the_rules_name_real_suites(self):
        names = {s.name for s in gate.suites()}
        for pattern, wanted in touched.RULES:
            self.assertLessEqual(set(wanted.split()), names, pattern)


if __name__ == "__main__":
    unittest.main()
