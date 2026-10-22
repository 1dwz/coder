#!/usr/bin/env python3
"""Read-only SQLite query helper for the e2e harness.

Usage: python e2e/db-query.py <data.db> "SELECT ..." [json]

Reads with `mode=ro`; never writes. Outputs a JSON array of objects (or the raw
string when the query returns exactly one text column and `raw` is requested).
"""
import json
import sqlite3
import sys
from pathlib import Path

db = Path(sys.argv[1]).resolve()
sql = sys.argv[2]
con = sqlite3.connect(f"file:{db.as_posix()}?mode=ro", uri=True)
con.row_factory = sqlite3.Row
try:
    rows = [dict(r) for r in con.execute(sql)]
finally:
    con.close()
print(json.dumps(rows, ensure_ascii=False, default=str))
