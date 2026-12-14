"""Answer Indonesian time questions using the user's current Windows time zone."""
from datetime import datetime, timedelta
import re

DAY = ("Senin", "Selasa", "Rabu", "Kamis", "Jumat", "Sabtu", "Minggu")
MONTH = ("Januari", "Februari", "Maret", "April", "Mei", "Juni", "Juli",
         "Agustus", "September", "Oktober", "November", "Desember")


def question(text):
    raw = re.sub(r"[^\w]+", " ", text.lower()).strip()
    return re.sub(r"^(?:(?:hei|hey|hai|hi|halo|oke|ok|haii|heyreva|heireva|reva|refa|riva|"
                  r"coba|tolong|sebutkan|jawab|kasih tahu|beri tahu|beritahu|aku mau tanya|"
                  r"saya mau tanya|tanya|cek|dong|katakan|kamu tahu|kamu tau) )+", "", raw)


def fix_date(text):
    # Require a time question. Leave legitimate mentions of hands alone.
    if re.fullmatch(r"(?:sekarang|hari ini) tangan berapa(?: ya)?|tangan berapa (?:sekarang|hari ini)(?: ya)?",
                    question(text)):
        return re.sub(r"\btangan\b", "tanggal", text, flags=re.I)
    return text


def local_now():
    return datetime.now().astimezone()


def date_text(current):
    return f"{DAY[current.weekday()]}, {current.day} {MONTH[current.month-1]} {current.year}"


def local_context():
    clock = local_now()
    return f"Jam Windows pengguna menunjukkan {date_text(clock)}, pukul {clock:%H:%M:%S} UTC{clock:%z}."


def date_answer(text, now=None):
    raw = question(fix_date(text))
    if not re.search(r"\b(apa|berapa|apakah|berapakah|keberapa|apaan|brp|bulan|waktu|pukul|jam)\b", raw):
        return None
    clock = now if now is not None else local_now()
    words = re.sub(r"\b(?:hari ini|pada saat ini|saat ini|sekarang|skrg|ini|ya|yah|sih|dong|deh|nih|"
                   r"tuh|lah|kan|kita|sudah|udah|lagi|masuk|di|waktu lokal|waktu setempat|"
                   r"waktu indonesia barat|wib|dan|serta|nama|yang|tepatnya|sekarangnya|adalah)\b", " ", raw)
    words = re.sub(r"\b(?:apa|berapa|apakah|berapakah|keberapa|apaan|brp|ke)\b", " ", words)
    words = re.sub(r"\b(hari|tanggal|bulan|tahun|jam|pukul|waktu)nya\b", r"\1", words)
    fields = set(words.split())
    offsets = {"kemarin": -1, "besok": 1, "lusa": 2}
    days = fields.intersection(offsets)
    if len(days) > 1:
        return None
    offset = next(iter(days), None)
    fields -= days
    if not fields and "hari ini" in raw and re.search(r"\bhari ini (?:hari )?apa\b",raw):
        fields.add("hari")
    if not fields or not fields <= {"hari", "tanggal", "bulan", "tahun", "jam", "pukul", "waktu"}:
        return None
    if not re.search(r"\b(apa|berapa|apakah|berapakah|keberapa|apaan|brp|sekarang|ini|besok|kemarin|lusa)\b", raw):
        return None
    time_requested = bool(fields & {"jam", "pukul", "waktu"})
    if time_requested and offset:
        return None
    date = clock + timedelta(days=offsets.get(offset,0))
    prefix = offset.capitalize() if offset else "Hari ini"
    parts = []
    if "tanggal" in fields or "hari" in fields:
        parts.append(f"{prefix} {date_text(date)}")
    elif "bulan" in fields:
        label = f"Bulan {MONTH[date.month-1]} {date.year}"
        if re.search(r"\b(?:ke|keberapa|berapa|berapakah)\b", raw):
            label += f", bulan ke-{date.month}"
        parts.append(label)
    elif "tahun" in fields:
        parts.append(f"Tahun {date.year}")
    if time_requested:
        parts.append(f"sekarang pukul {clock:%H:%M}")
    return ". ".join(part[0].upper() + part[1:] for part in parts) + "." if parts else None
