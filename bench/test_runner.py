"""Tests for bench/run_bench.py: every sample is checked, failures fail.

Run: python -m unittest discover -s Lumen/bench -p "test_runner.py"
Commands are faked, so these tests need no compiler and time nothing real.
"""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run_bench as rb  # noqa: E402

EXPECTED = rb.WORKLOADS["fib"]["smoke"][1]


class FakeRunner:
    """Answers each command from a script of (rc, stdout) per engine call."""

    def __init__(self, outputs=None, build_rc=0, timeout_on=None):
        self.outputs = outputs or {}
        self.build_rc = build_rc
        self.timeout_on = timeout_on
        self.calls = []

    def __call__(self, cmd, env, timeout):
        self.calls.append((list(cmd), dict(env)))
        if "build" in cmd:
            Path(cmd[cmd.index("-o") + 1]).write_bytes(b"")
            return self.build_rc, "", "link failed" if self.build_rc else "", 0.0
        engine = self.engine_of(cmd)
        if engine == self.timeout_on:
            return None, "", f"timed out after {timeout}s", float(timeout)
        script = self.outputs.get(engine)
        out = script.pop(0) if script else EXPECTED
        return 0, out, "", 0.01

    @staticmethod
    def engine_of(cmd):
        if "--vm" in cmd:
            return "vm"
        if "--interp" in cmd:
            return "interp"
        return Path(cmd[-1]).stem.split("_")[-1] if cmd[-1].endswith(rb.EXE or "x") else "native"


def bench(engines, runner, rounds=2):
    return rb.bench(["fib"], "smoke", engines, Path("lumen"), rounds=rounds, run=runner)


class EverySampleIsChecked(unittest.TestCase):
    def test_a_wrong_warm_up_fails_even_if_later_samples_are_right(self):
        runner = FakeRunner(outputs={"vm": ["999\n"]})
        with self.assertRaisesRegex(rb.BenchError, r"fib/vm sample warm-up: output '999\\n'"):
            bench(["vm"], runner)

    def test_a_wrong_middle_sample_names_its_round(self):
        runner = FakeRunner(outputs={"interp": [EXPECTED, EXPECTED, "0\n"]})
        with self.assertRaisesRegex(rb.BenchError, r"fib/interp sample 2"):
            bench(["interp"], runner)

    def test_a_timeout_fails_the_run(self):
        with self.assertRaisesRegex(rb.BenchError, r"fib/vm sample warm-up: timed out"):
            bench(["vm"], FakeRunner(timeout_on="vm"))

    def test_a_failed_build_fails_the_run(self):
        if not rb.shutil.which("clang"):
            self.skipTest("clang not on PATH, so the LLVM build is skipped instead")
        with self.assertRaisesRegex(rb.BenchError, r"fib/llvm: build failed: link failed"):
            bench(["llvm"], FakeRunner(build_rc=1))


class EnginesAreWhatTheyClaim(unittest.TestCase):
    def test_vm_runs_strict_in_process_and_interp_is_the_tree_walker(self):
        runner = FakeRunner()
        bench(["vm", "interp"], runner, rounds=1)
        vm = [(c, e) for c, e in runner.calls if "--vm" in c]
        interp = [(c, e) for c, e in runner.calls if "--interp" in c]
        self.assertTrue(vm and interp)
        self.assertEqual(vm[0][1]["LUMEN_VM_STRICT"], "1")
        self.assertEqual(vm[0][1]["LUMEN_RUN_NATIVE"], "0")
        self.assertEqual(interp[0][1]["LUMEN_RUN_NATIVE"], "0")
        self.assertNotIn("LUMEN_VM_STRICT", interp[0][1])

    def test_inherited_engine_overrides_are_cleared(self):
        rb.os.environ["LUMEN_NO_OPT"] = "1"
        try:
            runner = FakeRunner()
            bench(["vm"], runner, rounds=1)
        finally:
            del rb.os.environ["LUMEN_NO_OPT"]
        self.assertTrue(all("LUMEN_NO_OPT" not in env for _, env in runner.calls))


class MissingReferencesAreSkippedWithAReason(unittest.TestCase):
    def test_a_workload_without_c_source_reports_a_skip_and_no_ratio(self):
        res = rb.bench(["mapstr"], "smoke", ["c", "vm"], Path("lumen"), rounds=1,
                       run=FakeRunner(outputs={"vm": [rb.WORKLOADS["mapstr"]["smoke"][1]] * 2}))
        c = res["mapstr"]["engines"]["c"]
        self.assertEqual(c["status"], "skipped")
        self.assertIn("no C reference", c["reason"])
        self.assertNotIn("ratio_to_ref", res["mapstr"]["engines"]["vm"])

    def test_every_sample_is_recorded_and_the_median_reported(self):
        res = bench(["vm"], FakeRunner(), rounds=5)
        vm = res["fib"]["engines"]["vm"]
        self.assertEqual(len(vm["samples_s"]), 5)
        self.assertAlmostEqual(vm["median_s"], 0.01)


if __name__ == "__main__":
    unittest.main()
