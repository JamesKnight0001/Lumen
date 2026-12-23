"""Sales by region: reads a CSV, prints a table and writes the figures as JSON.

    python report.py sales.csv [report.json]
"""
import csv
import io
import json
import statistics
import sys

COLUMNS = ["order", "region", "rep", "product", "quantity", "unit_price", "note"]


def read_orders(path):
    """The orders of the file and the numbers of the records that are not one."""
    with open(path, encoding="utf-8-sig", newline="") as source:
        text = source.read()
    orders, bad = [], []
    reader = csv.DictReader(io.StringIO(text))
    for number, row in enumerate(reader, start=1):
        try:
            quantity = int(row["quantity"])
            price = float(row["unit_price"])
        except (KeyError, TypeError, ValueError):
            bad.append(number)
            continue
        region = (row.get("region") or "").strip() or "(none)"
        orders.append({
            "order": row.get("order") or "",
            "region": region,
            "rep": (row.get("rep") or "").strip(),
            "product": row.get("product") or "",
            "value": quantity * price,
            "note": row.get("note") or "",
        })
    return orders, bad


def summarize(region, orders):
    values = [o["value"] for o in orders]
    by_rep = {}
    for o in orders:
        by_rep[o["rep"]] = by_rep.get(o["rep"], 0.0) + o["value"]
    best = sorted(by_rep.items(), key=lambda item: (-item[1], item[0]))[0]
    largest = max(orders, key=lambda o: o["value"])
    return {
        "region": region,
        "orders": len(orders),
        "total": sum(values),
        "mean": sum(values) / len(values),
        "median": statistics.median(values),
        "best_rep": best[0],
        "largest": {"order": largest["order"], "product": largest["product"], "note": largest["note"]},
        "products": sorted({o["product"] for o in orders}),
    }


def table(rows):
    headers = ["Region", "Orders", "Total", "Mean", "Median", "Best rep"]
    cells = [[r["region"], str(r["orders"]), f"{r['total']:,.2f}", f"{r['mean']:,.2f}",
              f"{r['median']:,.2f}", r["best_rep"]] for r in rows]
    widths = [max(len(line[i]) for line in [headers] + cells) for i in range(len(headers))]
    right = [False, True, True, True, True, False]
    out = []
    for line in [headers, ["-" * w for w in widths]] + cells:
        parts = [f"{text:>{w}}" if r else f"{text:<{w}}" for text, w, r in zip(line, widths, right)]
        out.append("  ".join(parts).rstrip())
    return "\n".join(out)


def main(argv):
    if len(argv) not in (1, 2):
        print("usage: report.py sales.csv [report.json]", file=sys.stderr)
        return 2
    try:
        orders, bad = read_orders(argv[0])
    except OSError:
        print(f"cannot read {argv[0]}", file=sys.stderr)
        return 1
    groups = {}
    for order in orders:
        groups.setdefault(order["region"], []).append(order)
    rows = [summarize(region, group) for region, group in groups.items()]
    rows.sort(key=lambda r: (-r["total"], r["region"]))
    if rows:
        print(table(rows))
    else:
        print("no orders")
    for number in bad:
        print(f"skipped record {number}: quantity or price is not a number", file=sys.stderr)
    if len(argv) == 2:
        report = {"orders": len(orders), "skipped": bad, "regions": rows}
        with open(argv[1], "w", encoding="utf-8") as target:
            json.dump(report, target, indent=2, ensure_ascii=False)
            target.write("\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
