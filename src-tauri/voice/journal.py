"""Private Windows journal. No provider imports or model-generated commands."""
from contextlib import closing
from datetime import datetime, timedelta
import json
import os
from pathlib import Path
import sqlite3

import win32crypt

DB = Path(os.environ["LOCALAPPDATA"]) / "REVA" / "journal" / "entries.sqlite3"
KINDS = ("Catatan", "Keputusan", "Kegiatan")
ENTROPY = b"REVA/journal/v1"
NO_UI = 1
MAX_RESULTS = 30


def save(entry):
    """The host has shown and approved the exact single-line entry."""
    kind, sep, body = entry.partition(": ")
    if (kind not in KINDS or not sep or not body.strip() or not body.isprintable()
            or len(entry.encode("utf8")) > 512):
        raise ValueError("invalid journal entry")
    stamp = datetime.now().astimezone().isoformat(timespec="seconds")
    raw = json.dumps([stamp, kind, body], ensure_ascii=False).encode("utf8")
    sealed = win32crypt.CryptProtectData(raw, "REVA", ENTROPY, None, None, NO_UI)
    DB.parent.mkdir(parents=True, exist_ok=True)
    with closing(sqlite3.connect(DB, timeout=3)) as db, db:
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("CREATE TABLE IF NOT EXISTS entries(id INTEGER PRIMARY KEY, data BLOB NOT NULL)")
        db.execute("INSERT INTO entries(data) VALUES (?)", (sealed,))
    return f"{kind} tersimpan di laptop."


def _entries(db):
    db.execute("PRAGMA trusted_schema=OFF")
    db.execute("PRAGMA query_only=ON")
    for (data,) in db.execute("SELECT data FROM entries ORDER BY id DESC"):
        if not isinstance(data, bytes) or len(data) > 8192:
            raise ValueError("invalid record")
        _, raw = win32crypt.CryptUnprotectData(data, ENTROPY, None, None, NO_UI)
        stamp, kind, body = json.loads(raw)
        if kind not in KINDS or not isinstance(body, str) or not body.isprintable():
            raise ValueError("invalid record")
        yield datetime.fromisoformat(stamp), kind, body


def find(query):
    """Search the local journal. Keep the recorded local date even after travel."""
    words = query.casefold().strip(" .,!?").split()
    today = datetime.now().astimezone().date()
    period = None
    if "kemarin" in words:
        period = today - timedelta(days=1)
    elif "hari ini" in " ".join(words):
        period = today
    selected = next((k for k in KINDS[1:] if k.casefold() in words), None)
    skip = {"catatan", "kegiatan", "keputusan", "saya", "aku", "tentang", "terkait",
            "untuk", "yang", "apa", "saja", "aja", "semua", "dong"}
    if period:
        skip.update(("hari", "ini", "kemarin"))
    terms = [w for w in words if w not in skip]
    if not DB.is_file():
        return "Belum ada catatan di laptop ini."
    rows = []
    counts = dict.fromkeys(KINDS, 0)
    with closing(sqlite3.connect(DB.as_uri() + "?mode=ro", uri=True, timeout=3)) as db:
        for when, kind, body in _entries(db):
            if (period and when.date() != period) or (selected and kind != selected):
                continue
            if not all(term in body.casefold() for term in terms):
                continue
            counts[kind] += 1
            if len(rows) < MAX_RESULTS:
                rows.append(f"{when:%d/%m/%Y · %H:%M}  ·  {kind}\n{body}")
    if not rows:
        return "Tidak ada catatan yang cocok."
    summary = "  ·  ".join(f"{n} {k.lower()}" for k, n in counts.items() if n)
    if sum(counts.values()) > len(rows):
        summary += f"\nMenampilkan {MAX_RESULTS} terbaru."
    return "\n\n".join([summary, *rows])


def run(op, text):
    if op == "savenote":
        return save(text), None
    if op not in ("journal", "showjournal"):
        raise ValueError("invalid journal action")
    return "Catatan lokal", find(text)
