"""Exact date requests. Use the user's Windows clock and time zone."""
from datetime import datetime
import re

DAY = ("Senin", "Selasa", "Rabu", "Kamis", "Jumat", "Sabtu", "Minggu")
MONTH = ("Januari", "Februari", "Maret", "April", "Mei", "Juni", "Juli",
         "Agustus", "September", "Oktober", "November", "Desember")


def question(text):
    return re.sub(r"^(?:(?:hei|hey|hai|halo) (?:reva|refa|riva) )?(?:(?:coba|tolong|sebutkan|kasih tahu) )*",
                  "", re.sub(r"[^\w]+", " ", text.lower()).strip())


def fix_date(text):
    # An isolated reference to a hand is ambiguous. Require the full time question.
    if re.fullmatch(r"(?:sekarang|hari ini) tangan berapa(?: ya)?|tangan berapa (?:sekarang|hari ini)(?: ya)?",
                    question(text)):
        return re.sub(r"\btangan\b", "tanggal", text, flags=re.I)
    return text


def date_answer(text, now=None):
    if not re.fullmatch(r"(?:(?:sekarang|hari ini) )?(?:tanggal berapa|berapa tanggal(?:nya)?|hari apa)"
                        r"(?: sekarang| hari ini)?(?: ya)?", question(fix_date(text))):
        return None
    current = now or datetime.now().astimezone()
    return f"Hari ini {DAY[current.weekday()]}, {current.day} {MONTH[current.month-1]} {current.year}."
