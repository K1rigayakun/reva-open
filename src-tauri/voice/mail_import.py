"""Read only a user's selected local exports. Never load links or attachments."""
import re
from datetime import datetime
from email import policy
from email.parser import BytesParser
from email.utils import parsedate_to_datetime
from pathlib import Path

HEADER=re.compile(
    r"^\[?(\d{1,2}[/.-]\d{1,2}[/.-]\d{2,4}),?\s+(\d{1,2})[:.](\d{2})(?:[:.](?P<seconds>\d\d))?\s*(?P<period>AM|PM)?\]?"
    r"\s+(?:[-–]\s+)?(?P<sender>[^:\n]{1,100}):\s?(?P<body>.*)$",re.I)


def chat_time(match):
    day,month,year=map(int,re.split(r"[./-]",match[1]))
    if month>12 and day<=12:
        day,month=month,day
    hour=int(match[2])
    if match["period"]:
        hour=hour%12+(12 if match["period"].upper()=="PM" else 0)
    try:
        return datetime(year+(2000 if year<100 else 0),month,day,hour,int(match[3]),
                        int(match["seconds"] or 0)).isoformat()
    except ValueError:
        return ""


def chats(raw,name):
    messages=[]
    for line in raw.decode("utf-8-sig",errors="replace").splitlines():
        clean=re.sub("[\u200e\u200f\u202a-\u202e]","",line).replace("\u202f"," ")
        matched=HEADER.match(clean)
        if matched:
            messages.append({"source":"WhatsApp","origin":name,"subject":"","time":chat_time(matched),
                             "from":matched["sender"].strip(),"to":"","body":matched["body"][:3200],"attachments":[]})
        elif messages and len(messages[-1]["body"])<3200:
            messages[-1]["body"]=(messages[-1]["body"]+"\n"+clean)[:3200]
    return messages[-300:]


def mail(raw,name):
    message=BytesParser(policy=policy.default).parsebytes(raw)
    try:
        stamp=parsedate_to_datetime(str(message["Date"])).astimezone().isoformat()
    except (ValueError,TypeError,OverflowError):
        stamp=""
    part=message.get_body(preferencelist=("plain",))
    body=part.get_content() if part else "[Email tanpa teks biasa. Lihat isi di aplikasi email.]"
    files=[str(p.get_filename() or "Lampiran")[:160] for p in message.iter_attachments()][:24]
    return {"source":"Email","origin":name,"subject":str(message.get("subject",""))[:420],
            "from":str(message.get("from",""))[:200],"to":str(message.get("to",""))[:400],
            "body":str(body)[:6000],"time":stamp,"attachments":files}


def read(paths):
    result=[]
    origins=set()
    if not paths or len(paths)>30:
        raise ValueError("selection")
    for item in paths:
        source=Path(item)
        if source.name.casefold() in origins:
            raise ValueError("ambiguous source")
        origins.add(source.name.casefold())
        if (not source.is_absolute() or source.drive.startswith("\\") or
                any(p.is_symlink() or p.is_junction() for p in (source,*source.parents))
                or not source.is_file() or source.stat().st_size>4*1024*1024):
            raise ValueError("invalid selection")
        raw=source.read_bytes()
        if source.suffix.lower()==".txt":
            result.extend(chats(raw,source.name))
        elif source.suffix.lower()==".eml":
            result.append(mail(raw,source.name))
        else:
            raise ValueError("invalid type")
    return result[-500:]
