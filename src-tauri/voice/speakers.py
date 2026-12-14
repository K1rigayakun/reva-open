"""Speaker segmentation and clustering only see 16 kHz mono."""
from pathlib import Path
import os
import numpy as np
import sherpa_onnx as sr

BASE = Path(os.environ["LOCALAPPDATA"]) / "REVA" / "voice"

def engine(speakers=-1,threshold=0.7,step=0.4,encoder="wespeaker"):
    if speakers != -1 and not 1 <= speakers <= 24:
        raise ValueError("invalid number of speakers")
    segmentation = BASE / "assets/sherpa-onnx-pyannote-segmentation-3-0/model.onnx"
    embedding = BASE / "assets/3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx"
    if encoder=="wespeaker":
        embedding=BASE / "assets/wespeaker_en_voxceleb_resnet34_LM.onnx"
    config=sr.OfflineSpeakerDiarizationConfig(
        segmentation=sr.OfflineSpeakerSegmentationModelConfig(
           pyannote=sr.OfflineSpeakerSegmentationPyannoteModelConfig(
             model=str(segmentation),window_shift_ratio=step),num_threads=1,provider="cpu"),
        embedding=sr.SpeakerEmbeddingExtractorConfig(model=str(embedding),num_threads=1,provider="cpu"),
        clustering=sr.FastClusteringConfig(num_clusters=speakers,threshold=threshold),
        min_duration_on=0.3, min_duration_off=0.5)
    if not config.validate():
        raise ValueError("speaker models unavailable")
    return sr.OfflineSpeakerDiarization(config)

def process(model,wave):
    if wave.ndim!=1 or not wave.size or not np.isfinite(wave).all():
        raise ValueError("expected finite mono audio")
    out=model.process(np.ascontiguousarray(wave,dtype=np.float32)).sort_by_start_time()
    return [{"speaker":int(r.speaker),"start":float(r.start),"end":float(r.end)} for r in out]
