"""Puts the API keys of the demo data (see demo_data.rb) into an imported database of the Rust app. The import
leaves them out, because keys of the Rails app cannot be read without its secret.

    python3 -I demo_keys.py demo.sqlite3
"""

import hashlib
import sqlite3
import sys

KEYS = [
    ("demo-key-usd", "Demo key", "read_write", "email = 'user@maybe.local'"),
    ("demo-key-usd-read", "Read only", "read",
     "role = 'member' AND family_id = (SELECT family_id FROM users WHERE email = 'user@maybe.local')"),
    ("demo-key-idr", "Demo key", "read_write", "email = 'idr@maybe.local'"),
]

with sqlite3.connect(sys.argv[1]) as db:
    for key, name, scope, user in KEYS:
        db.execute(
            "INSERT INTO api_keys (user_id, name, scopes, display_key, source, created_at, updated_at) "
            "SELECT id, ?, json_array(?), ?, 'web', strftime('%Y-%m-%d %H:%M:%f', 'now'), '' FROM users "
            f"WHERE {user} LIMIT 1",
            (name, scope, "sha256:" + hashlib.sha256(key.encode()).hexdigest()),
        )
