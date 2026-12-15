"""Interactive local tools. File paths only come from native user choices."""
import csv
import io
import json
import math
import os
from pathlib import Path
import re
import sys
from datetime import datetime
import uuid
import zipfile

ROOT = Path(os.environ["LOCALAPPDATA"]) / "REVA"
sys.path.append(str(ROOT / "voice" / "island-libs"))
sys.path.append(str(ROOT / "voice" / "deps"))
import win32crypt
BOOK = ROOT / "island-notes"
MAX_BYTES = 12 * 1024 * 1024
LIMIT = 60_000
MAX_ROWS = 500
MAX_COLS = 40
NOTE_ID = re.compile(r"[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}")
ENTROPY = b"REVA/island-note/v1"


class Message(Exception):
    pass


def note_path(identity):
    if not NOTE_ID.fullmatch(identity):
        raise Message("Catatan tidak dikenali.")
    return BOOK / (identity + ".bin")


def load(path):
    if not path.exists():
        return None
    if path.stat().st_size > 150000:
        raise Message("Berkas catatan tidak valid.")
    _, raw = win32crypt.CryptUnprotectData(path.read_bytes(), ENTROPY, None, None, 1)
    value = json.loads(raw)
    if value["id"] != path.stem:
        raise Message("Identitas catatan berbeda.")
    return value


SCOPES={"memory":"REVA:memory:v1","order":"REVA:order:v1"}


def _deadlines(row):
    """Project unfulfilled deadlines only. Keep the customer and proofs in the order book."""
    try:
        order = json.loads(row["text"])
        if not isinstance(order, dict):
            return None
        pending = {}
        for at, proof in (("contact", "contacted"), ("due", "receipt")):
            evidence = order.get(proof, "")
            if not isinstance(evidence, str) or evidence.strip():
                continue
            stamp = order.get(at)
            if isinstance(stamp, str) and re.fullmatch(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}", stamp):
                try:
                    datetime.strptime(stamp, "%Y-%m-%dT%H:%M")
                except ValueError:
                    continue
                pending[at] = stamp
        if pending:
            return {"id": row["id"], "day": "", "pending": pending}
    except (ValueError, TypeError, KeyError, RecursionError):
        pass
    return None


def notes(req):
    scope=SCOPES.get(req.get("scope"))
    def visible(row):
        if not row:
            return False
        marker=row.get("link")
        return marker==scope if scope else marker not in SCOPES.values()

    identity = req.get("id", "")
    if req["op"] in ("list", "timeline"):
        if identity:
            result=load(note_path(identity))
            return [result] if visible(result) else []
        if not BOOK.is_dir():
            return []
        paths = sorted(BOOK.glob("*.bin"), key=lambda p: p.stat().st_mtime_ns, reverse=True)
        if req["op"] == "timeline":
            result = []
            for path in paths:
                if not NOTE_ID.fullmatch(path.stem) or not (row := load(path)):
                    continue
                if row.get("link") == SCOPES["order"]:
                    if task := _deadlines(row):
                        result.append(task)
                elif visible(row) and row.get("day"):
                    result.append(row)
            return result
        return [row for p in paths if NOTE_ID.fullmatch(p.stem)
                and visible(row:=load(p))]
    path = note_path(identity)
    current = load(path)
    if (current or {}).get("revision", "") != req["revision"]:
        raise Message("Catatan sudah diubah di tempat lain. Muat versi baru sebelum menyimpan.")
    if req["op"]=="forget":
        if (not current or current.get("link")!=SCOPES["memory"] or current.get("day")
                or json.loads(current["text"]).get("kind") not in {"Preferensi","Keputusan"}):
            raise Message("Ingatan tidak dikenali.")
        path.unlink()
        return True
    if not visible(req) or (current and not visible(current)) or (scope and req["day"]):
        raise Message("Pilih catatan yang sesuai dengan ruang ini.")
    text = req["text"].strip()
    if not text or len(text) > 16000 or len(req["link"]) > 140 or req["color"] not in ("lilac", "amber", "blue", "rose"):
        raise Message("Periksa isi, warna, dan panjang catatan.")
    if req["day"]:
        datetime.strptime(req["day"], "%Y-%m-%d")
    record = dict(id=identity, text=text, color=req["color"], day=req["day"], link=req["link"],
                  pinned=bool(req["pinned"]), updated=int(datetime.now().timestamp()*1000), revision=str(uuid.uuid4()))
    raw = json.dumps(record, ensure_ascii=False).encode()
    sealed = win32crypt.CryptProtectData(raw, "REVA", ENTROPY, None, None, 1)
    BOOK.mkdir(exist_ok=True, parents=True)
    stage = path.with_suffix("." + record["revision"] + ".tmp")
    try:
        with stage.open("xb") as output:
            output.write(sealed)
        os.replace(stage, path)
    finally:
        stage.unlink(missing_ok=True)
    return record


def choose(ext=None, title=None):
    import threading
    import ctypes
    from ctypes import wintypes
    import tkinter as tk
    from tkinter import filedialog
    def watch_parent():
        # The native picker must not linger if the host exits during a dialog.
        api = ctypes.WinDLL("kernel32", use_last_error=True)
        api.OpenProcess.restype = wintypes.HANDLE
        api.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        api.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
        api.CloseHandle.argtypes = [wintypes.HANDLE]
        pid = os.getppid()
        handle = api.OpenProcess(0x00100000, False, pid)
        if handle:
            code = api.WaitForSingleObject(handle, 0xffffffff)
            api.CloseHandle(handle)
            if code == 0:
                os._exit(2)
    threading.Thread(target=watch_parent, daemon=True).start()
    root = tk.Tk()
    root.withdraw()
    root.attributes("-topmost", True)
    try:
        if ext=="inbox":
            selected=filedialog.askopenfilenames(parent=root,title="Buka ekspor WhatsApp atau email",
                         filetypes=[("WhatsApp dan email","*.txt *.eml")])
            if not selected:
                raise Message("Dibatalkan.")
            return selected
        if ext=="google":
            dest=filedialog.askopenfilename(parent=root, title=title,
                filetypes=[("Klien OAuth Google Desktop", "*.json")])
        elif ext:
            dest = filedialog.asksaveasfilename(parent=root, title="Simpan salinan REVA",
                defaultextension="."+ext, filetypes=[(ext.upper(), "*."+ext)], confirmoverwrite=True)
        else:
            dest = filedialog.askopenfilename(parent=root, title=title or "Pilih dokumen untuk REVA",
                filetypes=[("Dokumen", "*.pdf *.txt *.md *.csv *.tsv *.docx *.xlsx *.pptx")])
    finally:
        root.destroy()
    if not dest:
        raise Message("Dibatalkan.")
    file = Path(dest)
    if not file.is_absolute() or file.drive.startswith("\\") or ":" in file.name or file.is_symlink():
        raise Message("Pilih berkas lokal biasa.")
    if ext=="google":
        if file.suffix.lower()!=".json" or any(p.is_junction() or p.is_symlink() for p in file.parents):
            raise Message("google/client")
        return file
    if ext and (file.suffix.lower() != "."+ext or file.exists()):
        raise Message("Gunakan nama baru dengan akhiran ."+ext+". Berkas asli tetap utuh.")
    return file


def read_document(file):
    if file.stat().st_size > MAX_BYTES:
        raise Message("Pilih dokumen di bawah 12 MB.")
    ext = file.suffix.lower()
    raw = file.read_bytes()
    if len(raw) > MAX_BYTES:
        raise Message("Dokumen terlalu besar.")
    rows, text, source, clipped = [], "", "", False
    details = {"readAt": int(datetime.now().timestamp() * 1000)}
    if ext in {".xlsx", ".docx", ".pptx"}:
        from defusedxml import ElementTree
        with zipfile.ZipFile(io.BytesIO(raw)) as archive:
            if len(archive.infolist()) > 2500 or sum(i.file_size for i in archive.infolist()) > 48*1024*1024:
                raise Message("Isi dokumen terlalu besar untuk dipratinjau.")
            if ext == ".docx":
                doc = ElementTree.fromstring(archive.read("word/document.xml"))
                text = "\n".join("".join(t.text or "" for t in p.iterfind(".//{*}t"))
                                 for p in doc.iterfind(".//{*}p"))
                table = doc.find(".//{*}tbl")
                if table is not None:
                    rows = [["".join(t.text or "" for t in cell.iterfind(".//{*}t"))
                             for cell in row.findall("{*}tc")] for row in table.findall("{*}tr")]
                source = "Paragraf" + (" · tabel pertama" if rows else "")
            elif ext == ".pptx":
                names = sorted((n for n in archive.namelist() if re.fullmatch(r"ppt/slides/slide\d+\.xml", n)),
                               key=lambda n:int(re.search(r"\d+", n)[0]))
                details["slideCount"] = len(names)
                text = "\n".join("Slide "+str(i)+" · "+" ".join((t.text or "").replace("\n", " ").replace("\r", " ") for t in
                    ElementTree.fromstring(archive.read(n)).iterfind(".//{*}t")) for i,n in enumerate(names[:60],1))
                source, clipped = "Teks slide", len(names)>60
            else:
                import openpyxl
                book = openpyxl.load_workbook(io.BytesIO(raw), read_only=True, data_only=True, keep_links=False)
                try:
                    sheet = book.active
                    source = "Lembar "+sheet.title
                    details["sheetCount"] = len(book.sheetnames)
                    for row in sheet.iter_rows(max_row=MAX_ROWS+1, max_col=MAX_COLS+1, values_only=True):
                        values = ["" if v is None else str(v) for v in row]
                        while values and not values[-1]:
                            values.pop()
                        rows.append(values)
                    while rows and not rows[-1]:
                        rows.pop()
                    clipped = (sheet.max_row or 0)>MAX_ROWS or (sheet.max_column or 0)>MAX_COLS
                finally:
                    book.close()
    elif ext == ".pdf":
        from pypdf import PdfReader
        pdf = PdfReader(io.BytesIO(raw))
        if pdf.is_encrypted:
            raise Message("Pilih PDF tanpa sandi.")
        source = "PDF · halaman"
        chunks = []
        details["pageCount"] = len(pdf.pages)
        details["blankPages"] = []
        details["pageLines"] = []
        next_line = 1
        for page in pdf.pages[:40]:
            details["pagesScanned"] = page.page_number+1
            body = (page.extract_text() or "").replace("\r\n", "\n").replace("\r", "\n")
            if body.strip():
                details["pageLines"].append([next_line, page.page_number+1])
                next_line += body.count("\n")+1
                chunks.append("Hal. "+str(page.page_number+1)+" · "+body)
            else:
                details["blankPages"].append(page.page_number+1)
            if sum(map(len,chunks))+len(chunks)-1>LIMIT:
                break
        text, clipped = "\n".join(chunks),len(pdf.pages)>40
    elif ext in {".csv",".tsv",".txt",".md"}:
        text = raw.decode("utf-8-sig")
        source = "Baris"
        if ext in {".csv",".tsv"}:
            delimiter = "\t" if ext==".tsv" else max(",;\t",key=text.partition("\n")[0].count)
            for row in csv.reader(io.StringIO(text),delimiter=delimiter):
                rows.append(row)
                if len(rows)>MAX_ROWS:
                    break
            text=""
    else:
        raise Message("Format ini belum didukung.")
    clean = []
    n=0
    for row in rows[:MAX_ROWS]:
        clipped |= len(row)>MAX_COLS
        row = row[:MAX_COLS]
        n+=sum(map(len,row))
        if n>LIMIT:
            clipped=True
            break
        clean.append(row)
    if not text.strip() and not any(any(r) for r in clean):
        raise Message("Tidak ada teks atau tabel terbaca. PDF pindaian perlu OCR.")
    return dict(name=file.name, text=text[:LIMIT], rows=clean, source=source, details=details,
                truncated=clipped or len(rows)>MAX_ROWS or len(text)>LIMIT)


def excel(rows):
    import openpyxl
    if not rows or len(rows)>1000 or any(len(row)>MAX_COLS for row in rows):
        raise Message("Tabel tidak dapat diekspor.")
    book = openpyxl.Workbook()
    ws = book.active
    ws.title="REVA"
    ws.freeze_panes="A2"
    for i,row in enumerate(rows,1):
        for j,v in enumerate(row,1):
            if not isinstance(v,str) or len(v)>32767:
                raise Message("Isi sel terlalu panjang.")
            cell = ws.cell(i,j)
            if i>1 and re.fullmatch(r"-?(0|[1-9]\d{0,13})(\.\d+)?",v) and math.isfinite(float(v)):
                cell.value=float(v)
            else:
                cell.value=v
                cell.data_type="s"
            if i==1:
                cell.font=openpyxl.styles.Font(bold=True,color="FFFFFF")
                cell.fill=openpyxl.styles.PatternFill("solid", fgColor="4D3C6D")
    for col in ws.columns:
        ws.column_dimensions[col[0].column_letter].width=min(55,max(15,max(len(str(c.value)) for c in col)+3))
    stream=io.BytesIO()
    book.save(stream)
    return stream.getvalue()


def main(req):
    op=req["op"]
    if op=="google-read":
        import google_reader
        try:
            return google_reader.read(req["service"], choose)
        except google_reader.Unavailable as exc:
            raise Message(str(exc)) from None
    if op in {"list","save","forget","timeline"}:
        return notes(req)
    if op=="inbox":
        import mail_import
        return mail_import.read(choose("inbox"))
    if op=="maildraft":
        import mail_draft
        return mail_draft.export(req, choose, MAX_BYTES, Message)
    if op=="choose":
        return read_document(choose())
    if op=="folder":
        import tkinter as tk
        from tkinter import filedialog
        root=tk.Tk()
        root.withdraw()
        root.attributes("-topmost",True)
        try:
            folder=filedialog.askdirectory(parent=root,title="Cari dalam folder",mustexist=True)
        finally:
            root.destroy()
        if not folder or not Path(folder).is_absolute() or folder.startswith("\\"):
            raise Message("Dibatalkan.")
        return folder
    if op=="selected":
        # Only the Rust search handle resolver may submit this operation.
        source=Path(req["source"])
        if (not source.is_absolute() or source.drive.startswith("\\") or
                any(p.is_symlink() or p.is_junction() for p in (source,*source.parents))):
            raise Message("Berkas tidak tersedia.")
        return read_document(source)
    if op in {"txt","md","xlsx"}:
        data=excel(req["rows"]) if op=="xlsx" else req["text"].encode("utf-8")
        file=choose(op)
        with file.open("xb") as stream:
            stream.write(data)
        return "Tersimpan sebagai "+file.name
    raise Message("Perintah tidak tersedia.")


if __name__=="__main__":
    sys.path.insert(0,str(Path(__file__).resolve().parent))
    try:
        print(json.dumps({"value":main(json.load(sys.stdin))}, ensure_ascii=False))
    except Message as exc:
        print(json.dumps({"error":str(exc)}))
    except Exception:
        print(json.dumps({"error":"Periksa izin, format, atau isi berkas."}))
