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


def run(job):
    if job["op"] in ("savenote", "journal", "showjournal"):
        return local_journal(job)
    from providers import answer, synthesize, UserError
    from speech import audio_file, transcribe, voice_reference
    import soundfile as sf
    import numpy as np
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
        if op == "record":
            import sounddevice as sd
            if not island and not messagebox.askyesno("REVA · Mikrofon",
                    "Rekam 6 detik mulai sekarang dan kirim audio ke Groq untuk ditranskrip?",
                    parent=root, default=messagebox.NO):
                raise UserError("Dibatalkan.")
            banner = tk.Toplevel(root)
            if island:
                banner.withdraw()
            banner.title("REVA · Mikrofon")
            banner.attributes("-topmost", True)
            stage = tk.Label(banner, text="Merekam…", font=("Segoe UI", 14), padx=32, pady=15)
            stage.pack()
            banner.update()
            try:
                with sd.RawInputStream(channels=1, samplerate=16000, dtype="int16") as stream:
                    if island:
                        sys.stdout.buffer.write(b'!listening\n')
                        sys.stdout.buffer.flush()
                    buf = bytearray()
                    for step in range(60):
                        stage.config(text=f"Merekam · {6-step//10} dtk")
                        banner.update()
                        chunk, lost = stream.read(1600)
                        if lost:
                            raise UserError("Audio terputus. Silakan ulangi.")
                        buf.extend(chunk)
            finally:
                banner.destroy()
            sound = np.frombuffer(buf, dtype="<i2").astype("float32") / 32768
            return reply("Groq · Periksa teks sebelum melanjutkan.",
                         transcribe(sound, "command", lang, 0, True))
        if op == "meeting":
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
            notes = []
            text = transcribe(sound, "meeting", lang, job["people"], True, notes.append)
            result = "Groq · Periksa nama pembicara dan bagian perkiraan."
            if notes and "gagal" in notes[-1]:
                result = notes[-1]
            elif not job["people"]:
                result = "Groq · Tanpa pemisahan pembicara."
            return reply(result, text)
        if op in ("speak", "read"):
            data, provider = synthesize(job["text"], voice_reference(lang), confirm)
            with sf.SoundFile(io.BytesIO(data)) as source:
                if (source.format not in ("WAV", "MP3") or source.channels not in (1, 2)
                        or not 8000 <= source.samplerate <= 96000
                        or not 0 < len(source) <= source.samplerate * 300):
                    raise UserError("Format atau durasi suara tidak valid.")
                audio = io.BytesIO()
                with wave.open(audio, "wb") as out:
                    out.setparams((source.channels, 2, source.samplerate, 0, "NONE", ""))
                    out.writeframes(source.read(dtype="int16").tobytes())
            winsound.PlaySound(audio.getvalue(), winsound.SND_MEMORY | winsound.SND_NODEFAULT)
            return reply(provider + " · Selesai diputar.")
        if op in ("answer", "gemini", "deepseek"):
            from calendar_id import date_answer
            local = date_answer(job["text"])
            if local:
                return reply("Kalender Windows", local)
        if op == "answer":
            text, _ = answer("Gemini", job["text"], confirm, spoken=True)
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
