"""Persistent, serial JSONL OCR process. stdout is reserved for protocol messages."""
import contextlib
import gc
import json
import sys
import time
import traceback
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from importlib.metadata import version
from backends import MANGA, MODELS, PADDLES, download_source, load_backend, vl_options
from detector import TextDetector, read_all, together

sys.stdin.reconfigure(encoding="utf-8")
sys.stdout.reconfigure(encoding="utf-8", line_buffering=True)
protocol = sys.stdout
sys.stdout = sys.stderr
engine = None
detector = None
info = None
decoders = ThreadPoolExecutor(4)


def picture(path):
    from PIL import Image
    with Image.open(path) as image:
        image.load()
        return image


def dispatch(req):
    global engine, detector, info
    op = req["op"]
    if op == "shutdown":
        return {"shutdown": True}
    if op == "init":
        model_id = req.get("model", MANGA)
        if model_id not in MODELS:
            raise ValueError(f"Unsupported OCR model: {model_id}")
        if model_id in PADDLES:
            vl_options(req)
        import torch
        from transformers.utils import logging as hf_logging
        from huggingface_hub import snapshot_download
        hf_logging.set_verbosity_error()
        want = req.get("device", "auto")
        if want not in ("auto", "cuda", "cpu"):
            raise ValueError("device must be auto, cuda or cpu")
        available = torch.cuda.is_available()
        if want == "cuda" and not available:
            raise RuntimeError(f"CUDA requested but unavailable: torch={torch.__version__}, CUDA build={torch.version.cuda}")
        device = "cuda" if available and want != "cpu" else "cpu"
        engine = None
        detector = None
        info = None
        gc.collect()
        if available:
            torch.cuda.empty_cache()
        revision, patterns = download_source(model_id, req.get("revision", "main"))
        local = snapshot_download(model_id, revision=revision, allow_patterns=patterns)
        engine = load_backend(model_id, local, device, req)
        outlined = bool(req.get("outlined_only"))
        detector = TextDetector(outlined) if outlined or req.get("detect") or engine.needs_detection else None
        actual = str(next(engine.model.parameters()).device)
        if device == "cuda" and not actual.startswith("cuda"):
            raise RuntimeError(f"Expected CUDA model, got {actual}")
        info = {"model": model_id, "revision": Path(local).name,
                "device": actual, "cuda_available": available,
                "torch_cuda": torch.version.cuda, "torch_version": torch.__version__,
                "transformers_version": version("transformers"),
                "gpu": torch.cuda.get_device_name(0) if available else "CPU",
                "inference": {**engine.inference, "torch": torch.__version__,
                              "transformers": version("transformers"),
                              **({"detector": detector.identity} if detector else {})},
                "capabilities": {"input": "cropped_text_image", "gpu": True,
                    "confidence": False, "max_concurrency": 1,
                    "together": together(engine, detector),
                    "internal_grayscale": model_id == MANGA,
                    "multiline_input": model_id != MANGA or engine.needs_detection,
                    "multiline_reliable": False}}
        return info
    if op == "ocr":
        if engine is None or info is None:
            raise RuntimeError("Initialize worker first")
        import torch
        cuda = info["device"].startswith("cuda")
        if cuda:
            torch.cuda.synchronize()
            torch.cuda.reset_peak_memory_stats()
        start = time.perf_counter()
        images = list(decoders.map(picture, req["images"]))
        with torch.inference_mode():
            texts = read_all(engine, detector, images)
        if cuda:
            torch.cuda.synchronize()
        elapsed = (time.perf_counter()-start)*1000
        return {"texts": texts, "elapsed_ms": elapsed/len(texts),
                "confidence": None,
                "peak_vram_mb": torch.cuda.max_memory_allocated()/1024**2 if cuda else None,
                **info}
    raise ValueError(f"Unknown operation: {op}")


for line in sys.stdin:
    req = {}
    try:
        req = json.loads(line)
        with contextlib.redirect_stdout(sys.stderr):
            result = dispatch(req)
        print(json.dumps({"id": req["id"], "ok": True, "result": result}, ensure_ascii=False), file=protocol)
        if req["op"] == "shutdown":
            break
    except Exception as exc:
        traceback.print_exc(file=sys.stderr)
        print(json.dumps({"id": req.get("id"), "ok": False,
                          "error": f"{type(exc).__name__}: {exc}"}, ensure_ascii=False), file=protocol)
