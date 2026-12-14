# Run the voice preview on Windows

Use the Windows desktop build. The browser contains an offline demonstration. The assistant uses the real local adapter and credentials only in Tauri. This is a developer build. Keep the checkout and the trusted interpreter at their original locations. Changes to the Python scripts take effect on the next request.

Meeting recordings default to automatic speaker separation on this device. The
input is a mono mix. The local model estimates voices, not participant names or
attendance. Counts and labels can be wrong, especially for overlapping or brief
turns. The desktop app chooses the speaker count automatically.
Microphone commands never run speaker separation. If local separation is
unavailable, the transcript is still returned without labels.

## Prepare the runtime

Use 64-bit Python 3.13 with Tk, a working default input device and audio output. In PowerShell at the repository root, select your Python installation before compiling. Use the actual interpreter rather than an application alias or launcher.

```powershell
$env:REVA_PYTHON = (Get-Command python.exe).Source
$voice = Join-Path $env:LOCALAPPDATA 'REVA\voice'
New-Item -ItemType Directory -Force "$voice\assets" | Out-Null
& $env:REVA_PYTHON -I -m pip install --target "$voice\deps" -r src-tauri\voice\requirements.txt
```

Create `routing.json` inside the local voice directory. Use your own authorized voice IDs for personal testing. The public repository contains no voice models or audio samples.

```json
{
  "transcription": {
    "command": "whisper-large-v3-turbo",
    "meeting": "whisper-large-v3-turbo"
  },
  "voices": { "id": "", "en": "" }
}
```

Open **Asisten pribadi → Kunci API** inside REVA. Review the session permissions and choose **Izinkan dan buka pengelola**. After the Windows safety check, choose **Isi kunci** or **Ganti**, enter the new key in the masked Windows field, then confirm the provider. The field always starts empty. Cancelling either prompt leaves the stored key unchanged. Existing keys from the optional PowerShell tool use the same Windows Credential Manager entries.

The settings page receives only provider names and storage status. There is no command to show or copy the saved key. **Tersimpan** confirms local storage only. Saving does not call the provider or check its quota. If you paste a key, it can remain on your clipboard. Only use a trusted Windows account and a trusted build. Keep keys out of chat, source files and screenshots.

Groq handles audio recognition, Gemini answers voice commands, and Fish handles speech. Direct DeepSeek Flash is optional for clients that select it. The two OpenRouter entries are separate credentials.

## Optional local models

Only download assets you have permission to use. Put the following under the local `assets` folder. Preserve the paths after extracting the two archives. Verify SHA-256 values before use.

| Purpose | Upstream asset | SHA-256 |
| --- | --- | --- |
| Wake phrase | [GigaSpeech KWS archive](https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01.tar.bz2) | `f170013b4716e41b62b9bfd809687c207cef798ef9bc6534d524e17af9b6561a` |
| Segmentation | [Pyannote segmentation archive](https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-segmentation-models/sherpa-onnx-pyannote-segmentation-3-0.tar.bz2) | `24615ee884c897d9d2ba09bb4d30da6bb1b15e685065962db5b02e76e4996488` |
| Two speakers | [ERes2Net](https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx) | `f1ee61be04000b50392a63442e5dd9feaea7e81dded494d3647cf1c3d88a1498` |
| Automatic or three or more | [WeSpeaker](https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/wespeaker_en_voxceleb_resnet34_LM.onnx) | `ce2c5db3fb2c438f1d58de35577c951bc27ea0d41ef74968de4a480a1a59e39b` |

## Use the desktop app

Build using the README instructions in the same shell. Choose **Pengaturan → Suara**. Grant voice access for the current session. Safe Mode checks can take a few seconds. Wait for **Siap mendengarkan**. This status comes from the microphone stream after the local keyword model loads.

**Hey Reva** starts with voice access and works with the panel closed. Disable it for private conversations. Ambient sound can trigger the detector. Only the command following the trigger goes to Groq. **Alt + R + V** also starts a command. A pause of roughly two seconds ends a spoken request. Commands have a one-minute limit. **Esc** stops recording or playback. Use another wake phrase or the shortcut to interrupt speech.

The transcript opens on the right when narration starts. It stays available after playback and when you switch applications. Close it with the × button. A new answer can replace it. Fish receives only a short introduction for long answers. If speech fails the text stays available. A sensitive answer can be displayed silently.

## Public searches

“Cari belajar Excel di YouTube” opens the results in the default browser. YouTube receives the search terms. For current events, try “Jelaskan tren penjualan terbaru Indonesia”. REVA sends the public topic to Google News and can send the question and up to five dated headlines to Gemini. The answer includes links to check the reporting. The summary covers headlines only. Avoid including confidential details in search requests. The filters cannot identify every private term.

## Voice messages

Request “Transkrip pesan suara” and select an authorized local Opus, Ogg, WAV, FLAC or MP3 file. REVA asks before sending the selected audio to Groq. Decline to cancel. The result stays in the current panel. Text in the message is never executed as a command. Check the original recording for names, dates and amounts. The highlighted details are text patterns, so they can miss or misidentify words. This workflow does not fetch attachments from a WhatsApp account.

Ask for **Transkrip rapat terakhir** to transcribe audio. With local file permission, REVA considers WAV, FLAC, MP3 and OGG recordings from the last day in `Documents/Zoom` and `Documents/REVA/Rapat`, including one subfolder. If no supported recording is available the assistant asks for a file. Confirm participant consent and the file before upload. This does not automatically record live meetings.

Fish first uses the direct free route. On a quota response, REVA asks before sharing the script and voice ID with [Fish S3 Pro free on OpenRouter](https://openrouter.ai/fish-audio/s3-pro%3Afree/). Declining ends the request. A second quota response can offer [S2.1 Pro](https://openrouter.ai/fish-audio/s2.1-pro) with a separate payment confirmation. Voice compatibility and model availability depend on the account. DeepSeek requests can offer paid OpenRouter Flash when the direct provider reports insufficient balance. Missing credentials, model errors and connection failures do not trigger paid retries.

[Speaker evaluation](DIARIZATION.md) · [Action policy](KEBIJAKAN-TINDAKAN.md)
