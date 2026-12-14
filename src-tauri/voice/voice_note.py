"""Highlight details that a listener should verify. Never execute message content."""
import re


DETAILS = (
    ("Nama", re.compile(
        r"\b(?:Pak|Bu|Bapak|Ibu|Mas|Mbak|Kak|Saudara|Saudari|nama(?:nya)?|bernama)\s+"
        r"[A-Za-zÀ-ž][\w'’-]{1,39}", re.I)),
    ("Tanggal dan waktu", re.compile(
        r"\b(?:hari ini|besok|lusa|kemarin|senin|selasa|rabu|kamis|jum'?at|sabtu|minggu"
        r"|(?:tanggal\s+)?\d{1,2}\s+(?:januari|februari|maret|april|mei|juni|juli|agustus|september|oktober|november|desember)(?:\s+\d{4})?"
        r"|\d{1,2}[/-]\d{1,2}(?:[/-]\d{2,4})?|(?:pukul|jam)\s+\d{1,2}(?:[.:]\d{2})?(?:\s+(?:pagi|siang|sore|malam|WIB|WITA|WIT))?)\b", re.I)),
    ("Angka", re.compile(
        r"\b(?:rp\.?\s*)?\d+(?:[.,]\d+)*(?:\s*(?:juta|ribu|miliar|rupiah|unit|buah|kotak|pcs|kg|liter)\b|%)?"
        r"|\b(?:satu|dua|tiga|empat|lima|enam|tujuh|delapan|sembilan|sepuluh|seratus|seribu|sejuta)"
        r"(?:\s+(?:puluh|ratus|ribu|juta|miliar|rupiah|unit|buah|kotak|pcs|kg|liter))+\b", re.I)),
)


def annotate(text):
    checks = []
    used = []
    for title, pattern in DETAILS:
        values = {}
        for match in pattern.finditer(text):
            if title == "Angka" and any(a <= match.start() < b for a, b in used):
                continue
            candidate = " ".join(match[0].split())
            values.setdefault(candidate.casefold(), candidate)
            if title == "Tanggal dan waktu":
                used.append(match.span())
            if len(values) >= 8:
                break
        if values:
            checks.append(title + " · " + ", ".join(values.values()))
    header = "Cocokkan dengan rekaman asli"
    if not checks:
        checks.append("Periksa kembali nama, angka dan waktu sebelum menindaklanjuti.")
    return header + "\n" + "\n".join(checks) + "\n\nPesan suara\n" + text.strip()
