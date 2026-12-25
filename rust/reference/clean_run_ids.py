#!/usr/bin/env python3
"""Gives rows that the app created during a capture a name that is the same in every capture.

Usage: clean_run_ids.py <capture folder> < output of input_rows.sql

The app creates a budget, and its budget categories, when somebody first opens that month. Their ids are random,
so they are renamed after their content: a budget after its month, a budget category after its month and category.
Rows that were already in the input keep their real id, and so does everything else.
"""
import csv
import json
import re
import sys
from datetime import datetime, timezone
from pathlib import Path

UUID = re.compile(rb"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")


def objects(value):
    """Every object in a JSON value: an account also holds its loan, credit card and so on."""
    if isinstance(value, dict):
        yield value
        value = list(value.values())
    if isinstance(value, list):
        for item in value:
            yield from objects(item)


def utc(stamp):
    return datetime.fromisoformat(stamp).astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3]


def names_of_new_rows(rows, input_rows):
    months = {r["data"]["id"]: r["data"]["start_date"] for r in rows if r["type"] == "Budget"}
    names = {}
    for data in (r["data"] for r in rows if r["type"] in ("Budget", "BudgetCategory")):
        if data["id"] in input_rows:
            continue
        if data["id"] in months:
            names[data["id"]] = f"budget_{months[data['id']]}"
        else:
            names[data["id"]] = f"budget-category_{months[data['budget_id']]}_{data['category_id']}"
    if len(set(names.values())) != len(names):
        sys.exit("error: two new budget rows would get the same name")
    return months, names


def clean_export(lines, rows, months, input_rows):
    # Timestamps written during the capture differ every time. A row that still has the timestamp from the input
    # keeps it, so a row that is touched without a reason still shows up.
    for i, row in enumerate(rows):
        for item in objects(row["data"]):
            # A valuation is listed with its own id, but with the timestamps of its entry.
            created, updated = input_rows.get(item["entry_id"] if row["type"] == "Valuation" else item.get("id"), (None, None))
            for key, before in (("created_at", created), ("updated_at", updated)):
                stamp = item.get(key)
                if stamp and utc(stamp) != before:
                    lines[i] = lines[i].replace(f'"{key}":"{stamp}"', f'"{key}":"DURING_CAPTURE"')

    # The export sorts by id, so random ids also shuffle these two kinds. They are sorted by content instead.
    by_content = {
        "Budget": lambda data: data["start_date"],
        "BudgetCategory": lambda data: (months[data["budget_id"]], data["category_id"]),
    }
    for kind, key in by_content.items():
        places = [i for i, row in enumerate(rows) if row["type"] == kind]
        ordered = [lines[i] for i in sorted(places, key=lambda i: key(rows[i]["data"]))]
        for place, line in zip(places, ordered):
            lines[place] = line
    return lines


def main():
    folder = Path(sys.argv[1])
    input_rows = {id: (created, updated) for id, created, updated in csv.reader(sys.stdin)}

    for export in sorted(folder.glob("export/*/all.ndjson")):
        lines = export.read_bytes().decode().split("\n")
        rows = [json.loads(line) for line in lines]
        months, names = names_of_new_rows(rows, input_rows)
        export.write_bytes("\n".join(clean_export(lines, rows, months, input_rows)).encode())

        # The same ids are in the pages, and in the names of the files of pages about one budget category.
        def rename(content):
            return UUID.sub(lambda match: names.get(match[0].decode(), match[0].decode()).encode(), content)

        family = export.parent.name
        for file in [f for f in folder.glob(f"*/{family}/**/*") if f.is_file()]:
            content = file.read_bytes()
            if (renamed := rename(content)) != content:
                file.write_bytes(renamed)
            name = rename(file.name.encode()).decode()
            if name != file.name:
                file.rename(file.with_name(name))
        print(f"{family}: {len(names)} new budget rows named after their content")


main()
