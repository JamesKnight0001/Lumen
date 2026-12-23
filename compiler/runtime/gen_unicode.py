"""Write lumen_rt/unicode.c, the general category of every code point.

    python compiler/runtime/gen_unicode.py

The tables come from Python's `unicodedata`, so a newer Python brings a newer
Unicode. The C runtime uses the file as it is; regex_engine.rs reads the same
numbers from its text, so both sides always agree.
"""
import os
import unicodedata

CATEGORIES = "Lu Ll Lt Lm Lo Mn Mc Me Nd Nl No Pc Pd Ps Pe Pi Pf Po Sm Sc Sk So Zs Zl Zp Cc Cf Cs Co Cn".split()
PATH = os.path.join(os.path.dirname(os.path.abspath(__file__)), "lumen_rt", "unicode.c")


def main():
    runs, before = [], None
    for code in range(0x110000):
        category = CATEGORIES.index(unicodedata.category(chr(code)))
        if category != before:
            runs.append(f"0x{code << 5 | category:x}")
            before = category
    lines = ["    " + ",".join(runs[i:i + 12]) + "," for i in range(0, len(runs), 12)]
    with open(PATH, "w", encoding="utf-8", newline="\n") as out:
        out.write(f"""
/* Written by gen_unicode.py from Unicode {unicodedata.unidata_version}; do not edit.
   Each number starts a run of code points of one general category: the first
   code point, times 32, plus the place of the category in this list:
   {" ".join(CATEGORIES)} */
static const uint32_t rt_unicode_runs[] = {{
""" + "\n".join(lines) + "\n};\n")


if __name__ == "__main__":
    main()
