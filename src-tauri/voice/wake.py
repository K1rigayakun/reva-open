"""Local wake phrase and command capture. No network or disk audio."""
import threading
import sys
from pathlib import Path
import os
import numpy as np

RATE = 16000
HOP = 800
MODEL = "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01"


class Listener:
    def __init__(self, threshold=0.09, boost=1.35):
        import sherpa_onnx as sr
        root = Path(os.environ["LOCALAPPDATA"]) / "REVA" / "voice" / "assets" / MODEL

        def path(role):
            return str(root / (role + "-epoch-12-avg-2-chunk-16-left-64.int8.onnx"))

        self.kws = sr.KeywordSpotter(
            tokens=str(root / "tokens.txt"), encoder=path("encoder"),
            decoder=path("decoder"), joiner=path("joiner"), num_threads=1,
            keywords_file=str(Path(__file__).with_name("hey-reva.txt")),
            keywords_score=boost, keywords_threshold=threshold, max_active_paths=8)
        self.stream = self.kws.create_stream()

    def feed(self, samples):
        self.stream.accept_waveform(RATE, samples)
        while self.kws.is_ready(self.stream):
            self.kws.decode_stream(self.stream)
            if self.kws.get_result(self.stream):
                self.kws.reset_stream(self.stream)
                return True
        return False


def capture(root, wake, standby=False):
    import tkinter as tk
    import sounddevice as sd
    import webrtcvad
    from providers import UserError

    listener = Listener() if wake else None
    # A separate popup provides a visible recording indicator even outside REVA.
    banner = tk.Toplevel(root)
    banner.withdraw()
    banner.title("REVA · Perintah suara")
    banner.attributes("-topmost", True)
    label = tk.Label(banner, font=("Segoe UI", 14), padx=24, pady=13,
                     bg="#146454", fg="white", text="Silakan bicara…")
    label.pack()
    stopped = False

    def stop():
        nonlocal stopped
        stopped = True

    banner.protocol("WM_DELETE_WINDOW", stop)
    banner.bind("<Escape>", lambda event: stop())
    tk.Button(banner, text="Batal", command=stop).pack(fill="x")
    vad = webrtcvad.Vad(2)
    samples = []
    shortcut = threading.Event()
    if standby and os.read(sys.stdin.fileno(), 1) != b"R":
        raise UserError("Dibatalkan.")
    if wake:
        def wait_for_shortcut():
            if os.read(sys.stdin.fileno(), 1) == b"R":
                shortcut.set()
        threading.Thread(target=wait_for_shortcut, daemon=True).start()
    try:
        with sd.RawInputStream(channels=1, samplerate=RATE, dtype="int16") as stream:
            if listener:
                if os.environ.get("REVA_VOICE_EVENTS") == "2":
                    sys.stdout.buffer.write(b"!armed\n")
                    sys.stdout.buffer.flush()
                while True:
                    chunk, lost = stream.read(320)
                    if lost:
                        listener.stream = listener.kws.create_stream()
                        if shortcut.is_set():
                            break
                        continue
                    block = np.frombuffer(chunk, dtype="<i2").astype("float32") / 32768
                    if shortcut.is_set() or listener.feed(block):
                        # Never forward the wake phrase or the rolling input buffer.
                        break
            if os.environ.get('REVA_ISLAND_V2') == '1':
                sys.stdout.buffer.write(b'!listening\n')
                sys.stdout.buffer.flush()
            else:
                banner.deiconify()
            banner.update()
            last = 0.0
            speech = 0
            consecutive = 0
            while not stopped:
                chunk, lost = stream.read(HOP)
                if lost:
                    raise UserError("Audio terputus. Silakan ulangi.")
                audio = bytes(chunk)
                block = np.frombuffer(audio, dtype="<i2").astype("float32") / 32768
                samples.append(block)
                elapsed = len(samples) * HOP / RATE
                active = sum(vad.is_speech(audio[j:j+320], RATE) for j in range(0,len(audio),320))
                if active >= 2 and float(np.max(np.abs(block))) > 0.006:
                    consecutive += 1
                    speech = max(speech, consecutive)
                    last = elapsed
                else:
                    consecutive = 0
                label.config(text=f"Mendengarkan · {elapsed:.1f} dtk")
                banner.update()
                if stopped:
                    break
                # Allow a thinking pause, then stop on silence, not elapsed wall time.
                if speech >= 4 and elapsed - last >= 2.25:
                    break
                if elapsed >= 10 and speech < 4:
                    break
                if elapsed >= 60:
                    if elapsed - last < 0.5:
                        raise UserError("Perintah melebihi satu menit. Coba bagi menjadi dua.")
                    break
            banner.update()
    finally:
        banner.destroy()
    if stopped or speech < 4:
        raise UserError("Tidak ada perintah." if not stopped else "Dibatalkan.")
    return np.concatenate(samples)
