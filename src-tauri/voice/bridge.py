"""A single Windows job. Only a typed result is written to the host pipe."""
import io
import json
import os
from pathlib import Path
import sys
import threading
import tkinter as tk
from tkinter import filedialog, messagebox
import time
import wave
import winsound

LOCAL = Path(os.environ["LOCALAPPDATA"]) / "REVA" / "voice"
sys.path[:0] = [str(Path(__file__).resolve().parent), str(LOCAL / "deps")]
os.environ["OMP_NUM_THREADS"] = os.environ["OPENBLAS_NUM_THREADS"] = "1"


def watch_parent():
    # Never continue a recording or send a request after the host exits.
    import psutil
    parent = psutil.Process().parent()
    while parent and parent.is_running():
        time.sleep(0.25)
    os._exit(2)


def reply(message, text=None):
    sys.stdout.write(json.dumps(dict(message=message, text=text), ensure_ascii=False))


def local_journal(job):
    import journal, pywintypes
    try:
        message, result = journal.run(job["op"], job["text"])
    except (OSError, ValueError, journal.sqlite3.Error, pywintypes.error):
        return reply("Catatan tidak dapat diproses. Periksa penyimpanan dan akun Windows.")
    return reply(message, result)


def recent_meeting():
    # Only inspect dedicated recording folders for an explicit request. Never
    # guess among recordings from the rest of the user's home directory.
    documents = Path.home() / "Documents"
    candidates = []
    for folder in (documents / "REVA" / "Rapat", documents / "Zoom"):
        try:
            if not folder.is_dir() or folder.resolve() != folder.absolute():
                continue
            for pattern in ("*", "*/*"):
                for entry in folder.glob(pattern):
                    if (entry.suffix.lower() in {".wav", ".flac", ".mp3", ".ogg"}
                            and entry.is_file() and entry.resolve().is_relative_to(folder)):
                        stat = entry.stat()
                        if 0 < stat.st_size <= 512 * 1024 * 1024 and 5 <= time.time() - stat.st_mtime < 86400:
                            candidates.append((stat.st_mtime, entry))
        except OSError:
            continue
    return max(candidates)[1] if candidates else None


def narration(text):
    if len(text) <= 180 and "\n" not in text:
        return text
    if "Sumber · judul berita" in text:
        return "Ringkasan berita dan sumbernya ada di sebelah kanan."
    first = text.lstrip().lower()[:90]
    for phrase in ("ringkasan", "jadwal", "daftar", "laporan", "perbandingan"):
        if phrase in first:
            return f"Ini {phrase} yang kamu minta. Selengkapnya ada di sebelah kanan."
    return "Ini penjelasan yang kamu minta. Selengkapnya ada di sebelah kanan."


def run(job):
    if job["op"] in ("savenote", "journal", "showjournal"):
        return local_journal(job)
    from providers import answer, synthesize, UserError
    if job['op'] not in ('answer', 'assistant', 'gemini', 'deepseek'):
        from speech import audio_file, transcribe, voice_reference
        import soundfile as sf
    root = tk.Tk()
    root.withdraw()
    root.attributes("-topmost", True)

    def confirm(question, text):
        excerpt = text if len(text) <= 320 else text[:315] + " …"
        detail = f"{len(text.encode('utf8'))} byte\n{excerpt}"
        if not messagebox.askyesno("REVA · Konfirmasi", question, detail=detail,
                                   parent=root, default=messagebox.NO):
            raise UserError("Dibatalkan.")

    island = os.environ.get('REVA_ISLAND_V2') == '1'
    op, lang = job["op"], job["lang"]
    try:
        if op in ("shortcut", "wake", "standby"):
            from wake import capture
            sound = capture(root, op == "wake", op == "standby")
            if island:
                sys.stdout.buffer.write(b'!transcribing\n')
                sys.stdout.buffer.flush()
            prompt = transcribe(sound, "command", lang, 0, True)
            return reply("Perintah suara", prompt)
        if op == "meeting":
            if job["text"] == "voice-note":
                from voice_note import annotate
                path = filedialog.askopenfilename(parent=root, title="Pilih pesan suara yang diizinkan",
                    filetypes=[("Pesan suara", "*.opus *.ogg *.wav *.flac *.mp3")])
                if not path:
                    raise UserError("Dibatalkan.")
                sound = audio_file(path)
                if not messagebox.askyesno("REVA · Pesan suara",
                        "Kamu punya izin pemilik suara dan setuju mengirim rekaman ini ke Groq?",
                        detail=f"{Path(path).name} · {len(sound)/16000:.1f} detik\n"
                               "REVA hanya menyalin ucapan. Tidak ada pesan yang dibalas.",
                        parent=root, default=messagebox.NO):
                    raise UserError("Dibatalkan.")
                transcript = transcribe(sound, "meeting", "auto", 0, True)
                return reply("Pesan suara", annotate(transcript))
            path = recent_meeting() if job["text"] == "latest" else None
            if path is None:
                path = filedialog.askopenfilename(parent=root, title="Pilih rekaman yang diizinkan",
                    filetypes=[("Audio", "*.wav *.flac *.mp3 *.ogg")])
            if not path:
                raise UserError("Dibatalkan.")
            # Validate and hold the same samples the user authorizes for this request.
            sound = audio_file(path)
            if not messagebox.askyesno("REVA · Transkrip",
                    "Semua peserta mengizinkan pengiriman rekaman ini ke Groq?",
                    detail=f"{Path(path).name} · {len(sound)/16000:.1f} detik\n"
                           "Pemisahan pembicara dilakukan di komputer ini.",
                    parent=root, default=messagebox.NO):
                raise UserError("Dibatalkan.")
            notes = ["Groq · Transkrip tanpa label pembicara."]
            text = transcribe(sound, "meeting", "auto", -1, True,
                              speaker_status=notes.append)
            return reply(notes[-1], text)
        if op in ("speak", "read"):
            spoken = narration(job["text"]) if op == "read" else job["text"]
            data, provider = synthesize(spoken, voice_reference(lang), confirm)
            with sf.SoundFile(io.BytesIO(data)) as source:
                if (source.format not in ("WAV", "MP3") or source.channels not in (1, 2)
                        or not 8000 <= source.samplerate <= 96000
                        or not 0 < len(source) <= source.samplerate * 300):
                    raise UserError("Format atau durasi suara tidak valid.")
                audio = io.BytesIO()
                with wave.open(audio, "wb") as out:
                    out.setparams((source.channels, 2, source.samplerate, 0, "NONE", ""))
                    out.writeframes(source.read(dtype="int16").tobytes())
            # Acknowledge playback only after synthesis and decoding. Keep
            # the full answer on this device when narrating a short intro.
            def started():
                sys.stdout.buffer.write(b"!playing\n")
                sys.stdout.buffer.flush()

            notify = threading.Timer(0.12, started)
            if op == "read" and os.environ.get("REVA_VOICE_EVENTS") == "2":
                notify.start()
            try:
                winsound.PlaySound(audio.getvalue(), winsound.SND_MEMORY | winsound.SND_NODEFAULT)
            finally:
                notify.cancel()
                if notify.ident is not None:
                    notify.join()
            return reply(provider + " · Selesai diputar.")
        if op in ("answer", "assistant", "gemini", "deepseek"):
            compact = "".join(c for c in job["text"].casefold() if c.isalnum())
            if any(key in compact for key in ("gmail", "googlecalendar", "kalendergoogle")):
                return reply("Akses akun", "Gunakan cek Gmail atau lihat Kalender Google untuk membuka akun.")
            if op in ("answer", "assistant"):
                from lookups import youtube, public_topic, news
                video = youtube(job["text"])
                if video:
                    return reply("Pencarian YouTube", video)
                topic = public_topic(job["text"])
                if topic:
                    return reply("Berita", news(job["text"],topic))
            from calendar_id import date_answer
            local = date_answer(job["text"])
            if local:
                return reply("Kalender Windows", local)
        if op in ("answer", "assistant"):
            text, provider = answer("Gemini", job["text"], confirm, spoken=op=="answer", tools=True)
            if provider == "REVA_DOCUMENT":
                return reply(provider, text)
            from providers import display_only
            return reply("Tampilkan saja" if display_only(job["text"], text) else "Jawaban REVA", text)
        route = {"gemini": "Gemini", "deepseek": "DeepSeek"}[op]
        text, provider = answer(route, job["text"], confirm)
        from providers import display_only
        return reply("Tampilkan saja" if display_only(job["text"], text) else provider + " · Draf untuk ditinjau.", text)
    except UserError as exc:
        reply(str(exc))
    finally:
        root.destroy()


if __name__ == "__main__":
    try:
        import psutil
        threading.Thread(target=watch_parent, daemon=True).start()
        request = json.loads(sys.stdin.buffer.raw.readline(150000))
        run(request)
    except ImportError:
        reply("Komponen suara belum terpasang. Periksa petunjuk instalasi.")
    except Exception:
        reply("Gagal memproses masukan. Periksa berkas, perangkat dan model suara.")
