# Sales report

`report.py` is a small data script: it reads a CSV with quoted fields, groups
the orders by region, sorts them, computes mean and median, prints a table and
writes JSON. `main.lm` is its port.

```
python -X utf8 report.py sales.csv report.json
lumen run main.lm sales.csv report.json
```

It writes its JSON with the encoder of the [`json.tool` port](../json_tool),
which `lumen.toml` names as a path dependency: `import json_tool.pyjson`.

What differs from the Python script:

- `csv.parse_records` gives a map for each row, so `field` asks with a default.
- `len` counts bytes, so `width_of` counts the characters of a column.
- There is no `statistics` module; `median` is written out.
- A comprehension takes one name: `for pair in groups.items()`.
- A quantity that does not fit in 64 bits skips its record.

`tests/ports/run_ports_test.py` compares what both print and write.
