"""Tests for run_doc_blocks.py. The engine is faked, so no compiler runs.

Run: python -m unittest discover -s Lumen/tests/docs -p "test_doc_blocks.py"
"""
import io
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run_doc_blocks as rd  # noqa: E402

FENCE = "```"


def page(*blocks):
    return "\n\n".join(f"{FENCE}{info}\n{body}{FENCE}" for info, body in blocks) + "\n"


def fake_factory(outputs, seen=None):
    """Each run prints outputs[body-marker], found by substring."""
    def factory(lumen, engine, tmp):
        def go(path):
            src = path.read_text(encoding="utf-8")
            if seen is not None:
                seen.append((path, src, sorted(p.name for p in path.parent.iterdir())))
            for marker, result in outputs.items():
                if marker in src:
                    return result
            return 0, "", ""
        return go
    return factory


def check(text, outputs, seen=None, engines="vm"):
    with tempfile.TemporaryDirectory() as d:
        Path(d, "p.md").write_text(text, encoding="utf-8")
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = rd.main(["--docs", d, "--engines", engines], runner_factory=fake_factory(outputs, seen))
        return rc, buf.getvalue()


class Annotations(unittest.TestCase):
    def test_matching_annotations_pass_and_explanations_are_ignored(self):
        text = page(("lumen", 'print(1)  # 1\nprint("a")  # a  (a string)\n'))
        rc, out = check(text, {"print(1)": (0, "1\na\n", "")})
        self.assertEqual(rc, 0, out)
        self.assertIn("1 checked", out)

    def test_a_wrong_annotation_fails_and_names_page_and_line(self):
        text = page(("lumen", "print(2)  # 3\n"))
        rc, out = check(text, {"print(2)": (0, "2\n", "")})
        self.assertEqual(rc, 1)
        self.assertIn("p.md:1 [vm]: print 1 gave '2', the comment says '3'", out)

    def test_a_tilde_fence_is_a_problem(self):
        _, problems = rd.discover("p.md", "text\n\n~~~~lumen\nprint(1)\n~~~~\n")
        self.assertTrue(problems and "p.md:3" in problems[0])

    def test_a_print_inside_a_function_makes_the_block_run_only(self):
        self.assertIsNone(rd.expectations("fn f():\n    print(1)\nprint(2)  # 2\n"))

    def test_a_failing_block_fails_even_when_run_only(self):
        rc, out = check(page(("lumen", "boom()\n")), {"boom": (1, "", "undefined function 'boom'\n")})
        self.assertEqual(rc, 1)
        self.assertIn("exit 1: undefined function 'boom'", out)


class FenceOptions(unittest.TestCase):
    def test_no_run_without_a_reason_fails(self):
        rc, out = check(page(("lumen,no-run", "loop()\n")), {})
        self.assertEqual(rc, 1)
        self.assertIn("lumen,no-run needs a reason", out)

    def test_no_run_with_a_reason_is_counted_not_run(self):
        seen = []
        rc, out = check(page(("lumen,no-run: serves forever", "serve()\n")), {}, seen)
        self.assertEqual(rc, 0, out)
        self.assertEqual(seen, [])
        self.assertIn("1 no-run", out)

    def test_unknown_options_fail(self):
        rc, out = check(page(("lumen,skip", "x\n")), {})
        self.assertEqual(rc, 1)
        self.assertIn("unknown fence option", out)

    def test_native_blocks_run_only_as_native_programs(self):
        text = page(("lumen,native", "print(1)  # 1\n"))
        for engines, runs in (("vm", 0), ("llvm", 1), ("vm,llvm", 1)):
            seen = []
            rc, out = check(text, {"print(1)": (0, "1\n", "")}, seen, engines)
            self.assertEqual((rc, len(seen)), (0, runs), out)
        self.assertEqual(check(text, {"print(1)": (0, "2\n", "")}, None, "llvm")[0], 1)

    def test_after_previous_runs_the_earlier_block_first(self):
        seen = []
        text = page(("lumen", "let a = 1\n"), ("lumen,after-previous", "print(a)  # 1\n"))
        rc, out = check(text, {"print(a)": (0, "1\n", "")}, seen)
        self.assertEqual(rc, 0, out)
        self.assertTrue(any("let a = 1" in src and "print(a)" in src for _, src, _ in seen))

    def test_file_blocks_sit_beside_later_blocks(self):
        seen = []
        text = page(("lumen,file: greet.lm", "fn hi() = 1\n"), ("lumen", "import greet\n"))
        rc, out = check(text, {}, seen)
        self.assertEqual(rc, 0, out)
        self.assertEqual(seen[0][2], ["greet.lm", "main.lm"])
        self.assertIn("1 file", out)

    def test_error_blocks_must_fail_with_the_named_text(self):
        text = page(("lumen,error", "1 + nil\n# error: unsupported operands\n"))
        rc, _ = check(text, {"1 + nil": (1, "", "runtime error: unsupported operands for Add\n")})
        self.assertEqual(rc, 0)
        rc, out = check(text, {"1 + nil": (0, "", "")})
        self.assertEqual(rc, 1)
        self.assertIn("expected an error, but the block ran", out)


if __name__ == "__main__":
    unittest.main()
