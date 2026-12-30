"""Find text blocks inside the user's region (PP-OCRv6_manga detector, CPU) and read them."""
import re
import sys
from functools import lru_cache
from pathlib import Path

from backends import TokenLimitError

MODEL = "Kellenok/PP-OCRv6_manga"
REVISION = "d65838996a00ef6b1c73ca3a700d7a8c5fbbef8a"
FILE = "det/manga_det_fp16.onnx"
# Small classifier trained on rendered captions: white fill with a uniform colored outline.
OUTLINE_FILE = Path(__file__).resolve().parent / "outline.npz"
# Shown in the results table so a failed frame is reviewed instead of silently lost.
FAILED_TEXT = "[인식 실패]"
# Background patterns picked up by the detector read as stray Latin letters and symbols.
JAPANESE = re.compile("[ぁ-ゖァ-ヺｦ-ﾟ々㐀-䶿一-鿿]")


def group_blocks(boxes):
    """Merge neighbouring line boxes (x1, y1, x2, y2) into blocks, in reading order."""
    def thickness(box):
        return min(box[2] - box[0], box[3] - box[1])

    def near(a, b):
        gap = 0.8 * min(thickness(a), thickness(b))
        return a[0] - gap < b[2] and b[0] - gap < a[2] and a[1] - gap < b[3] and b[1] - gap < a[3]

    groups = []
    for box in boxes:
        joined = [g for g in groups if any(near(box, other) for other in g)]
        groups = [g for g in groups if g not in joined] + [sum(joined, []) + [box]]
    blocks = [(min(b[0] for b in g), min(b[1] for b in g), max(b[2] for b in g), max(b[3] for b in g))
              for g in groups]
    # Vertical Japanese is read right to left, horizontal top to bottom.
    vertical = sum(b[3] - b[1] > 1.5 * (b[2] - b[0]) for b in boxes) * 2 > len(boxes)
    return sorted(blocks, key=(lambda b: -b[2]) if vertical else (lambda b: (b[1], b[0])))


def is_vertical(lines):
    """Columns are tall and rows are wide; long lines outweigh stray dots."""
    return sum(b[3] - b[1] for b in lines) > sum(b[2] - b[0] for b in lines)


def sample_points(lines, count=6):
    """(x, y, thickness) of up to `count` characters spread evenly along the main lines."""
    def thickness(box):
        return min(box[2] - box[0], box[3] - box[1])

    lines = sorted(lines, key=lambda b: (b[0] - b[2]) * (b[3] - b[1]))
    points = []
    for x1, y1, x2, y2 in lines:
        w, h, t = x2 - x1, y2 - y1, thickness((x1, y1, x2, y2))
        if t < 0.5 * thickness(lines[0]):
            continue
        n = max(1, round(max(w, h) / t / 1.5))
        points += [((x1 + x2) / 2, y1 + h * (i + 0.5) / n, t) if h >= w
                   else (x1 + w * (i + 0.5) / n, (y1 + y2) / 2, t) for i in range(n)]
    step = (len(points) - 1) / max(1, min(count, len(points)) - 1)
    return [points[round(i * step)] for i in range(min(count, len(points)))]


def outline_score(weights, patches):
    """Mean logit of a four-layer CNN over (n, 96, 96, 3) RGB patches; positive means outlined."""
    import torch
    from torch.nn import functional
    w = {name: torch.from_numpy(value) for name, value in weights.items()}
    x = torch.from_numpy(patches).permute(0, 3, 1, 2) / 255
    for i in range(4):
        x = functional.max_pool2d(functional.conv2d(x, w[f"conv{i}"], w[f"bias{i}"], padding=1).relu(), 2)
    return float((x.mean((2, 3)) @ w["head"] + w["head_bias"]).mean())


class TextDetector:
    identity = f"{MODEL}@{REVISION[:8]}:blocks-v1"

    def __init__(self, outlined_only=False):
        try:
            import cv2
            import numpy
            import onnxruntime
            import pyclipper
        except ImportError as error:
            raise RuntimeError(f"Text detection needs onnxruntime, opencv-python-headless and pyclipper: {error}")
        from huggingface_hub import hf_hub_download
        self.cv2, self.np, self.pyclipper = cv2, numpy, pyclipper
        self.session = onnxruntime.InferenceSession(
            hf_hub_download(MODEL, FILE, revision=REVISION), providers=["CPUExecutionProvider"])
        self.outline = None
        if outlined_only:
            with numpy.load(OUTLINE_FILE) as weights:
                self.outline = dict(weights)
            self.identity += ":outlined-v1"

    def lines(self, image):
        """DB post-processing with the model card's thresholds."""
        cv2, np = self.cv2, self.np
        bgr = np.asarray(image.convert("RGB"))[:, :, ::-1]
        h, w = bgr.shape[:2]
        # Long strips get the pixel budget of a 3:4 page instead of a 960px long side.
        ratio = min(1.0, (0.75 * 960 * 960 / (h * w)) ** 0.5) if max(h, w) / min(h, w) > 2 else 960 / max(h, w)
        rh, rw = (max(round(v * ratio / 32) * 32, 32) for v in (h, w))
        data = cv2.resize(bgr, (rw, rh)).astype(np.float32) / 255.0
        data = (data - np.float32([0.485, 0.456, 0.406])) / np.float32([0.229, 0.224, 0.225])
        source = self.session.get_inputs()[0]
        kind = np.float16 if "float16" in source.type else np.float32
        pred = self.session.run(None, {source.name: data.transpose(2, 0, 1)[None].astype(kind)})[0]
        pred = pred[0, 0].astype(np.float32)
        contours, _ = cv2.findContours((pred > 0.15).astype(np.uint8), cv2.RETR_LIST, cv2.CHAIN_APPROX_SIMPLE)
        boxes = []
        for contour in contours:
            if len(contour) < 4:
                continue
            x, y, bw, bh = cv2.boundingRect(contour)
            mask = np.zeros((bh, bw), np.uint8)
            cv2.drawContours(mask, [contour - [x, y]], 0, 1, -1)
            if cv2.mean(pred[y:y + bh, x:x + bw], mask)[0] < 0.25:
                continue
            offset = self.pyclipper.PyclipperOffset()
            offset.AddPath(contour[:, 0].tolist(), self.pyclipper.JT_ROUND, self.pyclipper.ET_CLOSEDPOLYGON)
            paths = offset.Execute(cv2.contourArea(contour) * 1.5 / cv2.arcLength(contour, True))
            if len(paths) != 1:
                continue
            x, y, bw, bh = cv2.boundingRect(np.int32(paths[0]))
            if min(bw, bh) >= 3:
                boxes.append((max(0, int(x / rw * w)), max(0, int(y / rh * h)),
                              min(w, int((x + bw) / rw * w)), min(h, int((y + bh) / rh * h))))
        return boxes

    def is_outlined(self, image, lines):
        cv2, np = self.cv2, self.np
        rgb, patches = np.asarray(image.convert("RGB")), []
        for x, y, thickness in sample_points(lines):
            scale = 32 / thickness
            source = cv2.GaussianBlur(rgb, (0, 0), 1 / (2 * scale)) if scale < 0.75 else rgb
            matrix = np.float32([[scale, 0, 48 - x * scale], [0, scale, 48 - y * scale]])
            patches.append(cv2.warpAffine(source, matrix, (96, 96), borderMode=cv2.BORDER_REPLICATE))
        return outline_score(self.outline, np.float32(patches)) > 0

    def blocks(self, image):
        """(crop, is_vertical) for each block, in reading order."""
        crops, lines = [], self.lines(image)
        for x1, y1, x2, y2 in group_blocks(lines):
            inside = [b for b in lines if x1 <= b[0] and y1 <= b[1] and b[2] <= x2 and b[3] <= y2]
            if self.outline and not self.is_outlined(image, inside):
                continue
            # Tight boxes clip leading brackets and trailing marks, so keep a margin.
            pad = min(x2 - x1, y2 - y1) // 4
            crops.append((image.crop((max(0, x1 - pad), max(0, y1 - pad),
                                      min(image.width, x2 + pad), min(image.height, y2 + pad))),
                          is_vertical(inside)))
        return crops


@lru_cache(maxsize=None)
def fallback_detector():
    """Loaded only after a failed full-region read; None when detection is unavailable."""
    try:
        return TextDetector()
    except Exception as error:
        print(f"Text detector unavailable: {error}", file=sys.stderr)
        return None


def recognize(engine, image, vertical=False):
    try:
        if vertical and hasattr(engine, "recognize_vertical"):
            return engine.recognize_vertical(image)
        return engine.recognize(image)
    except TokenLimitError as error:
        print(f"OCR block marked for review: {error}", file=sys.stderr)
        return FAILED_TEXT


def read_blocks(engine, detector, image):
    """OCR each detected block; None when no block holds Japanese text."""
    texts = [recognize(engine, block, vertical) for block, vertical in detector.blocks(image)]
    return "\n".join(t for t in texts if t == FAILED_TEXT or JAPANESE.search(t)) or None


def together(engine, detector):
    """How many pictures are read faster at once than one by one."""
    return 1 if detector else getattr(engine, "together", 1)


def read_all(engine, detector, images):
    """What read() says about every picture. Those that fit are read at once."""
    texts = [None] * len(images)
    if 1 < len(images) <= together(engine, detector):
        try:
            texts = engine.recognize_all(images)
        except Exception as error:
            print(f"Reading one by one from now on: {type(error).__name__}: {error}", file=sys.stderr)
            engine.together = 1
    # Here the memory of a failed attempt is free again.
    return [read(engine, detector, image) if text is None else text for text, image in zip(texts, images, strict=True)]


def read(engine, detector, image, fallback=fallback_detector):
    """With a detector, read its blocks. Otherwise read the whole region and retry by blocks on failure."""
    if detector:
        return read_blocks(engine, detector, image) or ""
    text = recognize(engine, image)
    if text != FAILED_TEXT:
        return text
    retry = fallback()
    # A failed frame stays visible for review even if the retry finds nothing.
    return (retry and read_blocks(engine, retry, image)) or FAILED_TEXT
