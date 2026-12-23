# `python -m json.tool`

A port of CPython 3.11's JSON command line tool.

```
echo '{"json":"obj"}' | lumen run main.lm
lumen run main.lm --sort-keys --indent 2 data.json pretty.json
```

`main.lm` is the tool (`Lib/json/tool.py` and the part of `argparse` that it
uses). `pyjson.lm` is the part of the `json` package that the tool needs,
`Lib/json/decoder.py`, `scanner.py` and `encoder.py`, written again because
Lumen's `json` module has no indented output, keeps integers in 64 bits and does
not say what CPython says about broken input.

Derived from Python 3.11. Copyright (c) 2001-2023 Python Software Foundation;
All Rights Reserved. The [PSF License Agreement](../PSF-LICENSE.txt) applies.

## Changes from CPython

- The code is Lumen. The decoder and the encoder are one function per value
  type, without hooks, `cls`, `default` or C accelerators.
- Numbers are kept as the text that CPython would print.
- Both stop at deeply nested input. CPython prints a traceback after about 1,000
  levels; the port prints one line after 900.
- An input that is not UTF-8 gets the message of CPython's codec. For a lone
  surrogate with `--no-ensure-ascii`, the position counts from the start of the
  string, not of the piece that CPython was writing.
- Usage errors print the same last line. The help text is shorter.
- Output has `\n` line ends on every system. CPython writes `\r\n` on Windows.
- `BrokenPipeError` is not handled.
- A float prints the closest of the shortest digits that read back as the same
  number. `repr` can differ in the last digit for a few numbers next to a power
  of two.

`tests/ports/run_ports_test.py` compares the two, byte for byte.
