#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["duckdb==2.0.1"]
# ///
"""Propose entries for crates.json from the local dump; no network or writes."""
import argparse
import csv
import json
import re
from pathlib import Path

from refresh import candidates


def scan(root, *, ranked=False):
    import duckdb

    data = next((p for p in [root, root / "data", *sorted(root.glob("*/data"), reverse=True)]
                 if (p / "default_versions.csv").is_file()), None)
    if not data:
        raise ValueError(f"no extracted dump under {root}")
    with duckdb.connect(config={"threads": 12, "preserve_insertion_order": False}) as db:
        tables = ["crates", "default_versions", "versions"]
        if ranked:
            tables.append("crate_downloads")
        for table in tables:
            db.read_csv(str(data / f"{table}.csv"), header=True, all_varchar=True,
                        delimiter=",", quotechar='"', escapechar='"',
                        max_line_size=8388608, buffer_size=33554432).create_view(table)
        popularity = "LEFT JOIN crate_downloads x ON c.id=x.crate_id" if ranked else ""
        order = "x.downloads::BIGINT DESC, c.name" if ranked else "c.name"
        return db.execute(f"""
            SELECT c.name, v.bin_names, coalesce(nullif(trim(v.repository), ''), c.repository)
            FROM default_versions d
            JOIN versions v ON v.crate_id=d.crate_id AND v.id=d.version_id
            JOIN crates c ON c.id=d.crate_id
            {popularity}
            WHERE NOT v.yanked::boolean AND v.bin_names <> '{{}}'
            ORDER BY {order}
        """).fetchall()


def propose(rows, names, harvest):
    result = {}
    for crate, raw, url in rows:
        if names and crate not in names:
            continue
        match = re.match(r"^(?:(?:git\+)?(?:https?|git|ssh)://)?(?:git@)?(?:www\.)?github\.com[/:]([\w-]+/[\w.-]+)(?:[/?#]|$)",
                         (url or "").strip(), re.I | re.ASCII)
        if not match:
            continue
        repo = re.sub(r"\.git$", "", match[1], flags=re.I)
        if repo.lower().startswith("orgs/"):
            continue
        bins = next(csv.reader([raw[1:-1]], escapechar="\\"))
        entry = {"repo": repo, "bins": bins}
        if harvest is not None:
            releases = harvest.get(repo.lower(), {})
            prefix = next((alias for alias in [crate, *bins]
                           if any(has_archive(alias, tag, files) for tag, files in releases.items())), None)
            if not prefix:
                continue
            if prefix != crate:
                entry["prefix"] = prefix
        result[crate] = entry
    return result


def has_archive(prefix, tag, files):
    try:
        return bool(candidates(prefix, tag, files))
    except ValueError:
        return False


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("names", nargs="*", help="optional crate names")
    parser.add_argument("--dump", type=Path, default=Path.home() / "Downloads/db-dump")
    parser.add_argument("--harvest", nargs="+", type=Path, help="limit to matching harvest JSONL evidence")
    args = parser.parse_args()
    harvest = {} if args.harvest else None
    for path in args.harvest or []:
        with path.open() as f:
            for line in f:
                row = json.loads(line)
                harvest.setdefault(row["repo"].lower(), {}).setdefault(row["tag"], set()).add(row["name"])
    print(json.dumps(propose(scan(args.dump), set(args.names), harvest), indent=2))
