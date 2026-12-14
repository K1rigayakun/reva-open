"""Build an unsent, single-recipient email using a local file chosen by its owner."""
from email.message import EmailMessage
from email.policy import SMTP
import hashlib
import re
import unicodedata

TYPES = {
    '.txt':'text/plain', '.md':'text/markdown', '.csv':'text/csv',
    '.tsv':'text/tab-separated-values', '.pdf':'application/pdf',
    '.docx':'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
    '.xlsx':'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
    '.pptx':'application/vnd.openxmlformats-officedocument.presentationml.presentation'
}
ADDRESS = re.compile(r"[a-z0-9_+-]+(?:\.[a-z0-9_+-]+)*@(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}", re.ASCII | re.I)


def visible(value):
    return isinstance(value, str) and all(c.isprintable() and unicodedata.category(c) != 'Cf' for c in value)


def build(req, name, suffix, raw):
    to, subject, body = (req.get(k) for k in ('to', 'subject', 'body'))
    if not (visible(to) and len(to) <= 254 and len(to.partition('@')[0]) <= 64 and ADDRESS.fullmatch(to)):
        raise ValueError('Periksa satu alamat email penerima.')
    if not visible(subject) or not 1 <= len(subject.strip()) <= 120:
        raise ValueError('Periksa subjek email.')
    if not isinstance(body, str) or not 1 <= len(body.strip()) <= 3000 or not visible(body.replace('\n', '')):
        raise ValueError('Periksa isi email.')
    if not visible(name) or suffix not in TYPES or not raw:
        raise ValueError('Pilih dokumen yang didukung dan tidak kosong.')
    email = EmailMessage(policy=SMTP)
    email['X-Unsent'] = '1'
    email['To'] = to
    email['Subject'] = subject.strip()
    email.set_content(body.strip(), charset='utf-8', cte='quoted-printable')
    kind, sub = TYPES[suffix].split('/')
    email.add_attachment(raw, maintype=kind, subtype=sub, filename=name, cte='base64')
    return email.as_bytes()


def export(req, choose, limit, error):
    from tkinter import Tk, messagebox
    path = choose(title='Pilih versi akhir dokumen untuk draf email')
    if any(p.is_symlink() or p.is_junction() for p in (path, *path.parents)) or not path.is_file():
        raise error('Pilih berkas lokal biasa.')
    with path.open('rb') as stream:
        raw = stream.read(limit + 1)
    if len(raw) > limit:
        raise error('Ukuran lampiran maksimal 12 MB.')
    try:
        data = build(req, path.name, path.suffix.lower(), raw)
    except ValueError as exc:
        raise error(str(exc)) from None
    # The attachment is held in memory. Never reopen a file after confirmation.
    digest = hashlib.sha256(raw).hexdigest()
    root = Tk()
    root.withdraw()
    root.attributes('-topmost', True)
    try:
        if not messagebox.askyesno('REVA · Draf email', 'Sertakan dokumen ini dalam draf lokal?',
            detail=f"{path.name} · {len(raw):,} byte\nKepada {req['to']}\n{req['subject']}\n\n"
                   "Draf menyimpan salinan lengkap beserta metadata. Berkas EML tidak terenkripsi. Belum ada email yang dikirim.",
            parent=root, default=messagebox.NO):
            raise error('Dibatalkan.')
    finally:
        root.destroy()
    target = choose('eml')
    if any(p.is_symlink() or p.is_junction() for p in target.parents):
        raise error('Pilih lokasi lokal biasa.')
    with target.open('xb') as stream:
        stream.write(data)
    return {'file':target.name, 'attachment':path.name, 'digest':digest, 'bytes':len(raw)}
