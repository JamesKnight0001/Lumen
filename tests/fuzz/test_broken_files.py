"""The checks of the generators of forms and of damaged files find mistakes."""
import pathlib
import random
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import broken_files
import forms

ERROR = "parse error[E0002]: line 1: `x`\n  --> p.lm:1:5\n     1 | let a\n"


class Judge(unittest.TestCase):
    def judge(self, code, output, name=None, text="let a", at=4):
        return broken_files.judge("missing", text, at, name, code, output)

    def test_one_error_at_a_place_passes(self):
        self.assertIsNone(self.judge(1, ERROR))

    def test_a_crash_two_errors_and_a_missing_place_fail(self):
        self.assertEqual(self.judge(101, "thread 'main' panicked"), "exit code 101")
        self.assertEqual(self.judge("timeout", ""), "exit code timeout")
        self.assertEqual(self.judge(1, ERROR + ERROR), "2 errors")
        self.assertEqual(self.judge(1, "parse error[E0002]: x\n"), "no place")
        self.assertIn("is not in the file", self.judge(1, ERROR, text="let"))

    def test_a_character_has_to_be_named_at_its_place(self):
        self.assertIn("no error", self.judge(0, "", "U+00A0"))
        self.assertIn("expected U+00A0", self.judge(1, ERROR, "U+00A0"))
        self.assertIsNone(self.judge(1, ERROR.replace("`x`", "(U+00A0)"), "U+00A0"))
        self.assertIn("(1, 6)", self.judge(1, ERROR.replace("`x`", "(U+00A0)"), "U+00A0", at=5))


class Damage(unittest.TestCase):
    def test_each_kind_of_damage_changes_the_program(self):
        program, seen = forms.program([forms.Forms(1).case(0)]), set()
        for seed in range(200):
            what, text, at, _ = broken_files.damage(program, random.Random(seed))
            seen.add(what)
            self.assertNotEqual(text, program)
            self.assertEqual(text[:at], program[:at])
        self.assertEqual(seen, {"ends early", "missing", "twice", "character", "unknown name"})


if __name__ == "__main__":
    unittest.main()
