"""Model adapters. Heavy dependencies are imported only for the chosen backend."""
import hashlib
import re
from pathlib import Path

MANGA = "muscgab/manga-ocr-base-CPT"
PADDLE_VL = "PaddlePaddle/PaddleOCR-VL-1.6"
# Optional local fine-tune of MANGA for outlined vertical subtitles; never downloaded.
SUBTITLE_WEIGHTS = Path(__file__).resolve().parent.parent / "models" / "manga-ocr-cpt-subtitle"


class TokenLimitError(RuntimeError):
    """Generation hit max_new_tokens, usually a repetition loop on a cluttered crop."""


def vl_options(request):
    pixels = int(request.get("max_pixels", 1003520))
    tokens = int(request.get("max_new_tokens", 512))
    if not 65536 <= pixels <= 1605632:
        raise ValueError("Paddle VL max_pixels must be 65536..1605632")
    if not 16 <= tokens <= 1024:
        raise ValueError("Paddle VL max_new_tokens must be 16..1024")
    return pixels, tokens


def subtitle_text(decoded):
    """The tokenizer spells ellipses and punctuation in ASCII; restore subtitle forms."""
    text = "".join(decoded.split())
    text = re.sub(r"\.{2,}", lambda dots: "…" * max(1, round(len(dots[0]) / 3)), text)
    return text.translate(str.maketrans("!?()~", "！？（）〜"))


class MangaBackend:
    needs_detection = False

    def __init__(self, local, device, request):
        from manga_ocr import MangaOcr
        self.ocr = MangaOcr(local, force_cpu=device == "cpu")
        self.model = self.ocr.model.eval()
        self.inference = {"adapter": "manga-v1", "internal_grayscale": True}

    def recognize(self, image):
        return self.ocr(image)


class SubtitleBackend(MangaBackend):
    """Reads detected blocks: the fine-tune for vertical text, the original for horizontal text."""
    needs_detection = True
    max_tokens = 160

    def __init__(self, local, device, request):
        super().__init__(local, device, request)
        from transformers import VisionEncoderDecoderModel
        self.vertical = VisionEncoderDecoderModel.from_pretrained(SUBTITLE_WEIGHTS).to(self.model.device).eval()
        with open(SUBTITLE_WEIGHTS / "model.safetensors", "rb") as weights:
            digest = hashlib.file_digest(weights, "sha256").hexdigest()
        self.inference = {"adapter": "manga-subtitle-v1", "internal_grayscale": True,
                          "vertical_weights": digest[:16]}

    def recognize(self, image):
        # The original invents text on empty crops; the fine-tune learned to stay silent there.
        if not any(map(str.isalpha, self.recognize_vertical(image))):
            return ""
        return self.generate(self.model, image)

    def recognize_vertical(self, image):
        return self.generate(self.vertical, image)

    def generate(self, model, image):
        # Resize first: the processor misreads the channel axis of crops only a few pixels wide.
        square = image.convert("L").resize((224, 224), 2).convert("RGB")
        pixels = self.ocr.processor(square, return_tensors="pt").pixel_values.to(model.device)
        tokens = model.generate(pixels, max_new_tokens=self.max_tokens, num_beams=1, do_sample=False)[0].tolist()
        if model.config.eos_token_id not in tokens[1:]:
            raise TokenLimitError("OCR reached token limit; result withheld to avoid truncated subtitles.")
        return subtitle_text(self.ocr.tokenizer.decode(tokens, skip_special_tokens=True))


class PaddleVLBackend:
    needs_detection = False

    def __init__(self, local, device, request):
        import torch
        from transformers import AutoProcessor, AutoModelForImageTextToText
        self.max_pixels, self.max_tokens = vl_options(request)
        dtype = torch.bfloat16 if device == "cuda" else torch.float32
        self.processor = AutoProcessor.from_pretrained(local, trust_remote_code=False)
        self.model = AutoModelForImageTextToText.from_pretrained(
            local, dtype=dtype, attn_implementation="sdpa", trust_remote_code=False,
        ).to(device).eval()
        self.inference = {"adapter": "paddle-vl-1.6-v1", "prompt": "OCR:",
                          "max_pixels": self.max_pixels,
                          "max_new_tokens": self.max_tokens, "do_sample": False,
                          "dtype": str(dtype), "attention": "sdpa"}

    def recognize(self, image):
        messages = [{"role": "user", "content": [
            {"type": "image", "image": image.convert("RGB")},
            {"type": "text", "text": "OCR:"},
        ]}]
        inputs = self.processor.apply_chat_template(
            messages, add_generation_prompt=True, tokenize=True,
            return_dict=True, return_tensors="pt",
            images_kwargs={"size": {
                "shortest_edge": min(self.processor.image_processor.size["shortest_edge"], self.max_pixels),
                "longest_edge": self.max_pixels,
            }},
        ).to(self.model.device)
        outputs = self.model.generate(**inputs, max_new_tokens=self.max_tokens,
                                      do_sample=False, num_beams=1)
        generated = outputs[0, inputs["input_ids"].shape[-1]:]
        eos = self.model.generation_config.eos_token_id
        eos = eos if isinstance(eos, list) else [eos]
        if len(generated) >= self.max_tokens and int(generated[-1]) not in eos:
            raise TokenLimitError("OCR reached token limit; result withheld to avoid truncated subtitles. Increase max_new_tokens or crop a smaller region.")
        return self.processor.decode(generated, skip_special_tokens=True).strip()


def load_backend(model_id, local, device, request):
    if model_id == MANGA:
        tuned = (SUBTITLE_WEIGHTS / "model.safetensors").is_file()
        return (SubtitleBackend if tuned else MangaBackend)(local, device, request)
    if model_id == PADDLE_VL:
        return PaddleVLBackend(local, device, request)
    raise ValueError(f"Unsupported OCR model: {model_id}")
