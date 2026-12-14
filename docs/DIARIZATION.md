# Indonesian speaker labels

A local CPU model estimates two speakers from a single 16 kHz mix. A second pass extends turns into nearby high-energy speech by at most 820 ms. It skips long silences, overlap and ambiguous boundaries. The transcript marks words touching these extensions as **perkiraan**. A speaker number is local to the recording and conveys no identity.

## Evaluation

The evaluation used the first 180 seconds of each of eight [DataHive Indonesian Conversations sample](https://huggingface.co/datasets/datahiveai/indonesian-conversations-sample) files under CC BY 4.0. Only scoring had access to the original separate channels. Reference labels are estimates from channel-wise WebRTC VAD mode 2 at 20 ms with an energy cutoff of −50 dBFS. Labels are matched to the reference by maximum overlap per recording. No collar was applied. These are estimates on a small set of recordings, not human-verified transcripts.

| Split | Correct single-speaker time | Correct when one label was returned | Diarization error including overlap |
| --- | --- | --- | --- |
| 1–4 development, original | 61.96% | 88.83% | 45.25% |
| 1–4 with extensions | 72.39% | 85.01% | 38.87% |
| 5–8 held out, original | 70.03% | 90.64% | 38.78% |
| 5–8 with extensions | 78.13% | 86.32% | 33.26% |

The main measure counts an unlabeled frame as a miss whenever exactly one reference speaker is active. The second measure excludes those misses. Recovering speech increases coverage while reducing precision, so review estimated labels before using them in meeting minutes. Numbers describe speaker time, not word recognition. Recordings with more than two speakers use the original model without turn extensions.
