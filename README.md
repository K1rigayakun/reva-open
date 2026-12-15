# REVA for Windows

REVA is a Windows 11 desktop assistant in development. This repository starts with the native Tauri host, Svelte interface, layout engine, motion library and feature registry. Registry entries describe the planned product. They do not imply that a feature is available.

## Voice preview

[Set up voice and Alt + R + V](docs/VOICE.md) before compiling to enable the native voice adapter. The optional local wake phrase is Hey Reva. See [how the assistant handles consent](docs/KEBIJAKAN-TINDAKAN.md).

## Windows island

Click the capsule to open the wheel, scroll to rotate it, and click the thin top strip to pin the expanded view. Choose **Pengaturan** to manage appearance, session permissions, API keys and voice. Screen colour sampling is opt-in. Windows process checks must complete before protected features become available.

**Kaca** draws a translucent surface with a curved rim and highlights that respond to the pointer. It works without screen capture. The highlights simulate the appearance of a lens. They cannot refract the windows behind the island. The optical effects in [Shu Ding's demo](https://github.com/shuding/liquid-glass) and [Kucukkanat's implementation](https://github.com/kucukkanat/liquid-glass) informed this design. **Bunglon** uses a sampled colour only when you allow it for the session.

**Catatan** opens a quick note. Type and drag the dotted handle to your desktop or select **Tempel**. The paper saves edits automatically. **Lipat catatan** closes the paper and keeps the original. Start a dated note from the calendar. Local notes use Windows account encryption. Exported text, Markdown and Excel files are ordinary unencrypted copies.

## Local assistant tools

Open **Tanya** and try these requests.

| Request | What happens |
| --- | --- |
| “Cek jadwal besok” | See dated notes, recurring entries and possible timing conflicts. This view uses local entries. |
| “Riwayat keputusan” | Review saved decisions and preferences, their context and links. Check the proposed change before confirming it. |
| “Pesanan” | Review customer requests, missing details, deadlines and handovers. Saving an order sends no message. |
| “Rangkum kotak masuk” | Select a WhatsApp text export or an email file (`.eml`). These are snapshots. No account is connected, no read receipts are sent and replies stay in draft. |
| “Siapkan draf email untuk dokumen” | Review one email address, subject and message. Select the final document, approve the attachment and save a new, unencrypted `.eml` draft. The draft contains the entire original file, including its metadata. No email is sent. |
| “Cari dokumen laporan” | Search supported file names in the chosen location. The search has entry and time limits, so a missing result does not prove a file is absent. |

Combine up to six supported checks in **Tanya**. Try “Cek jadwal besok, siapkan rapat jam 2 siang, jangan kirim”. Review the local calendar, start time and suggested duration. “Kalau besoknya?” uses the last date discussed for up to 15 minutes while the panel stays open.

For one meeting, add “ingatkan aku jam 1” to keep the reminder at 13.00 when moving an afternoon meeting, or “ingatkan aku 10 menit sebelumnya” to follow its start time. Each new draft defaults to five minutes before the start. Select **Simpan di kalender** to check for conflicts again and save the local event and its reminder. This creates no conferencing link or invitation.

The island bell shows reminders while REVA is running with local calendar access. On resuming before the meeting starts, the bell can still show a missed reminder. Reminders expire at the start time. A meeting, its end and its reminder must share the same local date.

“Cek biaya dan lihat pesanan” uses the open table and local orders. The amount check requires a single Biaya or Pengeluaran column in a complete table. Review the rows for subtotals and mixed currencies before using the result.

**Pesanan** tracks the promised customer update and delivery separately. The island checks pending deadlines each minute while the app is running with local access. The bell groups items due within 30 minutes and flags overdue items. Open a group to check the order book. Recording evidence of a customer update leaves the delivery deadline active, and vice versa. The app relies on the evidence you enter. It never messages a customer automatically.

In **Pengaturan → Agenda**, opt in to a morning summary or an afternoon recap. Choose local times and, optionally, a quiet interval. REVA uses the island bell while the app is running and has access to local notes. Opening a summary takes you to the current agenda. It does not read your inbox or join a call.

The summary uses the first 50 characters of each dated note's first line. Include a time range and a meeting keyword such as “14.00–14.30 Rapat” for automatic deferral. This setting pauses the daily summaries only. If you miss a window, REVA shows the current summary instead of stacking old ones. Open an afternoon recap to see pending decisions and move to the next day's agenda.

For expiry reminders, put a phrase such as “Masa berlaku”, “Garansi” or “Batas pembatalan” at the start of a dated calendar note. The bell groups upcoming dates within a week, tomorrow and today. It shows counts without the titles. Open the group to inspect the list. Mark an entry with [x] when finished or include “tanpa pengingat” in the first 50 characters to suppress its alert. No subscription is changed.

Choose **Tanya** or use a voice command to request a document. Try “buka dokumen”, “ringkas yang tadi”, “tampilkan diagram lingkaran” and “jadikan Excel”. Select the file in the Windows dialog. Summaries extract passages or numeric extremes locally. Charts need categories followed by numeric data. The Gemini tool can request a view only. It receives the question through the configured assistant, never the selected file from this tool. Review the preview and select a new file name to export.

Use the Python setup above for the local tools as well. Supported inputs are UTF-8 TXT, Markdown, CSV, TSV, searchable PDF, DOCX, PPTX and XLSX. The preview is limited to 12 MiB, 60,000 characters, 500 rows and 40 columns. It reads up to 40 PDF pages, 60 slides, the active workbook sheet or the first Word table. Scans require OCR. The original document is unchanged.

Check the selected columns and source rows before relying on any comparisons or financial estimates. Editing creates a preview of changed text or values. Exporting that preview does not preserve workbook formulas or original formatting.

For **Cek stok**, provide Stok, Pemakaian harian and Waktu pengadaan (days). Use Satuan stok and Satuan pemakaian for different units, or Satuan for a common unit. REVA can convert kg, g and mg within mass, and liters and ml within volume. Missing unit columns imply matching units. Incompatible units require review. Items at or below the lead time appear first and retain their original row numbers.

For **Perubahan kinerja pendapatan**, provide a Durasi hari column or both Tanggal mulai and Tanggal selesai as inclusive YYYY-MM-DD dates. REVA withholds the change for incompatible or incomplete durations. With no duration fields it compares rows in file order and asks you to verify comparability. **Pendapatan di atas 500 ribu** checks the open file once and identifies matching cells.

## One-time Google reads (development)

Use **Cek Gmail** or **Lihat Kalender Google** in **Tanya**. REVA opens a connection panel. Nothing is fetched until you select the connect button, choose your own desktop client JSON in the Windows picker and authorize the requested service with Google.

1. Follow the [Python setup](docs/VOICE.md) before compiling. The reader uses the same interpreter and the dependencies in `src-tauri/voice/requirements.txt`. It needs no voice model or Gemini key.
2. Use your own Google Cloud project with the Gmail API or Google Calendar API enabled. Set up the consent screen and a [Desktop app OAuth client](https://developers.google.com/identity/protocols/oauth2/native-app). Keep its downloaded JSON outside the repository. Only choose credentials from a project you trust.
3. Enable the session's credential manager in **Pengaturan → Kunci API**. Check the account and requested permission in the browser. Close the panel to cancel the local request. You can also revoke Google access in your Google account.

Gmail uses [metadata access](https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/get) for up to 12 inbox entries. REVA displays sender, subject, received time and unread state. The [calendar reader](https://developers.google.com/workspace/calendar/api/v3/reference/events/list) shows the titles and times of up to 60 primary calendar events over seven local dates, starting today. These are separate read-only requests. The helper does not persist tokens. The panel discards the list when closed. There is no synchronization to local notes, email delivery or meeting creation. Live authorization and results still need verification with a consenting account.

## Run from source

Use Windows 11, WebView2, Visual Studio Build Tools with the Windows SDK and C++ tools, a current stable Rust MSVC toolchain, Node.js and the pnpm version pinned in package.json.

```powershell
pnpm install --frozen-lockfile
pnpm check
pnpm exec vitest run
pnpm build
cd src-tauri
cargo test --locked
cargo run --locked --release
```

The release build embeds the local frontend. The Windows host is required for native window behavior. A browser preview cannot establish Windows behavior.

## Project status and rights

This is a development snapshot. It contains no personal credentials, meeting recordings or private workspace history. Use synthetic data when evaluating new features.

Copyright © 2026 REVA contributors. No public license has been granted for this code yet. Third-party components retain their respective licenses. The application uses [Tauri](https://tauri.app), [Svelte](https://svelte.dev), [Vite](https://vite.dev) and [Anime.js](https://animejs.com). Dependency versions are recorded in the lockfiles.
