"""Transcribe audio by explicit request. Speaker labels are estimated on the CPU."""
import io, json, math, os, re, secrets, wave
from pathlib import Path
import numpy as np
import soundfile as sf
from providers import UserError, send

HERE = Path(os.environ["LOCALAPPDATA"]) / "REVA" / "voice"
RATE = 16000

def config():
    return json.loads((HERE/'routing.json').read_text(encoding="utf8"))

def voice_reference(lang):
    lang=lang.lower().split("-")[0]
    if lang not in ("id","en"):
        raise UserError("Bahasa suara belum didukung.")
    selected=config()["voices"].get(lang)
    if not selected or not re.fullmatch("[0-9a-f]{32}",selected):
        raise UserError("Atur ID suara pribadi di routing.json.")
    return selected

def wav(samples):
    dest=io.BytesIO()
    with wave.open(dest,"wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(RATE)
        w.writeframes((np.clip(samples,-1.,1.)*32767).astype("<i2").tobytes())
    return dest.getvalue()

def groq(samples,purpose,lang):
    if purpose not in ('meeting','command') or lang not in ('id','en','auto'):
        raise UserError("Mode transkrip tidak dikenali.")
    model=config()["transcription"][purpose]
    if model!="whisper-large-v3-turbo":raise UserError("Model di luar pilihan.")
    if not (RATE//4<=len(samples)<=600*RATE):
        raise UserError("Durasi bagian audio di luar batas.")
    boundary=secrets.token_hex(20)
    body=bytearray()
    def part(label,value):
        body.extend(f'--{boundary}\r\nContent-Disposition: form-data; name="{label}"\r\n\r\n{value}\r\n'.encode('ascii'))
    part("model",model)
    part("temperature","0")
    if purpose == "command" and lang == "id":
        part("prompt","Hei Reva. Tolong cek tanggal hari ini, jam, agenda, dan jadwal rapat.")
    if lang!="auto":part("language",lang)
    part("response_format","verbose_json" if purpose=="meeting" else "json")
    if purpose=="meeting":part("timestamp_granularities[]","word")
    body.extend(f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="audio.wav"\r\nContent-Type: audio/wav\r\n\r\n'.encode('ascii'))
    body.extend(wav(samples))
    body.extend(f"\r\n--{boundary}--\r\n".encode('ascii'))
    return json.loads(send("Groq",body,"multipart/form-data; boundary="+boundary))

def chunks(sound):
    offset=0
    while offset<len(sound):
        end=min(len(sound),offset+600*RATE)
        if end<len(sound):
            # Prefer a 100 ms silence near the boundary. No duplicate overlap uploads.
            a=end-5*RATE
            rms=np.mean(np.square(sound[a:end].reshape(-1,RATE//10)),axis=1)
            end=a+int(np.argmin(rms))*(RATE//10)+RATE//20
            if len(sound)-end < RATE//4:end-=RATE
        yield offset/RATE,sound[offset:end]
        offset=end

def label(words,spans):
    # Keep unassigned and overlapping speech explicit. Never infer an identity.
    names={}
    groups=[]
    pos=0
    for w in words:
        t=float(w['start']); end=max(t+.03,float(w['end']))
        if not math.isfinite(t+end) or t<0:raise UserError("Penanda waktu tidak valid.")
        while pos<len(spans) and spans[pos]['end']<=t:pos+=1
        ids=set()
        estimated=False
        for k in range(pos,len(spans)):
            s=spans[k]
            if s['start']>=end:break
            if s['end']>t:
                ids.add(s['speaker'])
                estimated |= bool(s.get('estimated'))
        if len(ids)==1:
            who=ids.pop()
            speaker=names.setdefault(who,'Pembicara '+str(len(names)+1))
            if estimated: speaker += ' (perkiraan)'
        else: speaker='Bersamaan / perlu dicek' if ids else 'Belum diketahui'
        if not groups or groups[-1]['speaker']!=speaker or t-groups[-1]['end']>2:
            groups.append(dict(start=t,speaker=speaker,text=""))
        groups[-1]['text']=(groups[-1]['text']+' '+w['word'].strip()).strip()
        groups[-1]['end']=end
    return groups

def audio_file(path):
    with sf.SoundFile(path) as f:
        if not 8000 <= f.samplerate <= 96000 or not 0.25<=len(f)/f.samplerate<=3600 or f.channels not in [1,2]:
            raise UserError("Pilih audio mono atau stereo berdurasi 0,25 detik sampai 60 menit.")
        rate=f.samplerate
        blocks=[]
        for data in f.blocks(blocksize=rate*20,dtype="float32",always_2d=True):
            mono=data.mean(axis=1)
            if rate!=RATE:
                from scipy.signal import resample_poly
                mono=resample_poly(mono,RATE,rate)
            blocks.append(mono)
        return np.concatenate(blocks)

def transcribe(sound, purpose, lang, speakers, grant, progress=lambda x:None,
               speaker_status=lambda message:None):
    if grant is not True:raise UserError("Konfirmasi pengiriman ke Groq diperlukan.")
    if purpose not in ("command","meeting"):raise UserError("Pilih tujuan transkripsi.")
    if sound.ndim!=1 or not np.isfinite(sound).all() or not 0.25<=len(sound)/RATE<=3600:
        raise UserError("Audio tidak valid.")
    if np.max(np.abs(sound))<.002:raise UserError("Audio hening. Cek mikrofon.")
    if purpose=='command':
        if len(sound)>60*RATE:raise UserError("Perintah maksimal satu menit.")
        progress("Mengubah ucapan menjadi teks di Groq…")
        text=groq(sound,purpose,lang).get('text','').strip()
        if not text:raise UserError("Groq tidak mengembalikan teks.")
        if lang == "id":
            from calendar_id import fix_date
            text = fix_date(text)
        return text
    words=[]
    for offset,clip in chunks(sound):
        progress(f"Transkripsi Groq mulai menit {int(offset/60)}…")
        data=groq(clip,purpose,lang)
        if not data.get("words") and data.get("text","").strip():
            words.append(dict(word=data['text'],start=offset,end=offset+len(clip)/RATE))
        for w in data.get("words") or []:
            words.append(dict(word=w["word"],start=w["start"]+offset,end=w["end"]+offset))
    if not words: raise UserError("Tidak ada ucapan yang terdeteksi.")
    spans=[]
    if speakers!=0:
        progress("Memisahkan pembicara secara lokal…")
        try:
            from speakers import diarize
            spans, count = diarize(sound, speakers)
            if not count:
                speaker_status("Suara belum bisa dibedakan. Transkrip tetap tersedia.")
            elif speakers == -1:
                speaker_status(f"Perkiraan REVA · {count} pembicara. Periksa label pada transkrip.")
            else:
                speaker_status("Periksa label pembicara dan bagian perkiraan.")
        except Exception:
            speaker_status("Pemisahan lokal gagal. Transkrip tetap tersedia.")
    if not spans:
        return ' '.join(w['word'].strip() for w in words)
    rows=label(words,spans)
    return '\n\n'.join(f"{int(r['start'])//60:02d}:{int(r['start'])%60:02d}  {r['speaker']}\n{r['text']}" for r in rows)
