"""A single user-initiated read. No token cache or user-provided endpoints."""
from datetime import date, datetime, time, timedelta
from email.header import decode_header, make_header
import json
import re
import sys

SCOPES = {
    "gmail": "https://www.googleapis.com/auth/gmail.metadata",
    "calendar": "https://www.googleapis.com/auth/calendar.events.readonly",
}
MAIL = "https://gmail.googleapis.com/gmail/v1/users/me/messages"
CALENDAR = "https://www.googleapis.com/calendar/v3/calendars/primary/events"


class Unavailable(Exception):
    """Only fixed display codes may leave the reader."""


def _client(path):
    try:
        if not path.is_file() or path.is_symlink() or path.is_junction():
            raise ValueError
        with path.open("rb") as stream:
            raw = stream.read(32769)
        if len(raw) > 32768:
            raise ValueError
        installed = json.loads(raw)["installed"]
        identity, secret = installed["client_id"], installed["client_secret"]
        if not re.fullmatch(r"[0-9]{1,32}-[A-Za-z0-9_-]{1,160}\.apps\.googleusercontent\.com", identity):
            raise ValueError
        if not re.fullmatch(r"[A-Za-z0-9_-]{10,256}", secret):
            raise ValueError
    except (TypeError, KeyError, OSError, ValueError, RecursionError):
        raise Unavailable("google/client") from None
    return {"installed": {
        "client_id": identity, "client_secret": secret,
        "auth_uri": "https://accounts.google.com/o/oauth2/v2/auth",
        "token_uri": "https://oauth2.googleapis.com/token",
        "redirect_uris": ["http://localhost"],
    }}


def _text(value, limit=260):
    if not isinstance(value, str):
        return ""
    return " ".join(re.sub(r"[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]", " ", value).split())[:limit]


def _header(value):
    try:
        return _text(str(make_header(decode_header(value))))
    except (ValueError, LookupError, UnicodeError):
        return _text(value)


def _gmail(get):
    index = get(MAIL, {"labelIds": "INBOX", "maxResults": 12, "fields": "messages/id,nextPageToken"})
    items = []
    more = bool(index.get("nextPageToken"))
    for entry in index.get("messages", [])[:12]:
        identity = entry["id"]
        if not re.fullmatch("[a-fA-F0-9]{1,64}", identity):
            raise Unavailable("google/request")
        row = get(MAIL + "/" + identity, {
            "format": "metadata", "metadataHeaders": ["From", "Subject"],
            "fields": "internalDate,labelIds,payload/headers",
        })
        if "INBOX" not in row.get("labelIds", []):
            more = True
            continue
        headers = {v["name"].lower(): v["value"] for v in row["payload"].get("headers", [])}
        received = datetime.fromtimestamp(int(row["internalDate"]) / 1000)
        items.append({
            "from": _header(headers.get("from", "")) or "Pengirim tidak tersedia",
            "title": _header(headers.get("subject", "")) or "Tanpa subjek",
            "when": received.strftime("%d/%m/%Y · %H.%M"),
            "unread": "UNREAD" in row["labelIds"],
        })
    return {"items": items, "more": more}


def _calendar(get):
    start = datetime.combine(date.today(), time.min)
    rows = get(CALENDAR, {
        "timeMin": start.astimezone().isoformat(),
        "timeMax": (start + timedelta(days=7)).astimezone().isoformat(),
        "orderBy": "startTime", "singleEvents": "true", "showDeleted": "false",
        "maxResults": 60, "fields": "nextPageToken,items(summary,start,end,status)",
    })
    items = []
    for entry in rows.get("items", [])[:60]:
        if entry.get("status") == "cancelled":
            continue
        begin, end = entry["start"], entry["end"]
        if "date" in begin:
            first = date.fromisoformat(begin["date"])
            last = date.fromisoformat(end["date"]) - timedelta(days=1)
            span = first.strftime("%d/%m/%Y")
            if last > first:
                span += last.strftime(" – %d/%m/%Y")
            span += " · Sepanjang hari"
        else:
            a, b = (datetime.fromisoformat(v["dateTime"]).astimezone() for v in (begin, end))
            span = a.strftime("%d/%m/%Y · %H.%M") + b.strftime(
                "–%H.%M" if b.date() == a.date() else " – %d/%m/%Y · %H.%M")
        title = _text(entry.get("summary")) or "Acara tanpa judul"
        items.append({"title": title, "when": span})
    return {"items": items, "more": bool(rows.get("nextPageToken"))}


def read(service, choose, root):
    if service not in SCOPES:
        raise Unavailable("google/request")
    label = "Gmail" if service == "gmail" else "Kalender Google"
    config = _client(choose("google", "Hubungkan " + label + " · Pilih klien OAuth Desktop"))
    sys.path.insert(0, str(root / "voice" / "google-libs"))
    try:
        from google_auth_oauthlib.flow import InstalledAppFlow, WSGITimeoutError
        from requests import Session
    except ImportError:
        raise Unavailable("google/setup") from None

    scope = SCOPES[service]
    try:
        flow = InstalledAppFlow.from_client_config(
            config, scopes=[scope], autogenerate_code_verifier=True)
        flow.oauth2session.trust_env = False
        with flow.oauth2session:
            approval = flow.run_local_server(
                host="127.0.0.1", port=0, timeout_seconds=120,
                authorization_prompt_message=None, access_type="online",
                include_granted_scopes="false", prompt="select_account consent",
                success_message="Kembali ke REVA untuk melihat hasil permintaan.")
        if not approval.token or (approval.granted_scopes and set(approval.granted_scopes) != {scope}):
            raise Unavailable("google/denied")
    except WSGITimeoutError:
        raise Unavailable("google/timeout") from None
    except Unavailable:
        raise
    except Exception:
        raise Unavailable("google/consent") from None

    with Session() as session:
        session.trust_env = False

        def get(endpoint, params):
            headers = {"Authorization": "Bearer " + approval.token}
            with session.get(endpoint, params=params, headers=headers, stream=True,
                             allow_redirects=False, timeout=(5, 12)) as response:
                if response.status_code in (401, 403):
                    raise Unavailable("google/denied")
                if response.status_code != 200:
                    raise Unavailable("google/request")
                body = bytearray()
                for chunk in response.iter_content(chunk_size=8192):
                    body.extend(chunk)
                    if len(body) > 512_000:
                        raise Unavailable("google/request")
                return json.loads(body)

        try:
            return _gmail(get) if service == "gmail" else _calendar(get)
        except Unavailable:
            raise
        except Exception:
            raise Unavailable("google/request") from None
