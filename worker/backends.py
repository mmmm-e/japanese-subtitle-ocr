"""Model adapters. Heavy dependencies are imported only for the chosen backend."""
import hashlib
import re
from pathlib import Path

MANGA = "muscgab/manga-ocr-base-CPT"
PADDLE_VL = "PaddlePaddle/PaddleOCR-VL-1.6"
# PaddleOCR-VL 1.8 trained further on manga: vertical text, lettering, furigana.
PADDLE_MANGA = "sorryhyun/paddleocr-vl-1.8-manga-ft"
PADDLE_MANGA_FOLDER = "v1.2"
HAYAI = "JustANormalTinkerer/hayai-ocr-v2.7-supernova"
# The only commits in use, whatever the settings say. Hayai brings its own model code, which was
# read through at this one; the other repository holds several releases side by side.
PINNED = {HAYAI: "d57661b3e03e3b60f2814a1c039b31e06091f8b0",
          PADDLE_MANGA: "0c98ed584afb246dadb7ab69af5df31e5c4f5764"}
PADDLES = (PADDLE_VL, PADDLE_MANGA)
MODELS = (MANGA, *PADDLES, HAYAI)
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
    return restore_punctuation("".join(decoded.split()))


def restore_punctuation(text):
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
    adapter = "paddle-vl-1.6-v1"
    # The models' own settings turn this off, which only makes them slower: without it every
    # letter is worked out from the start.
    generation = {"use_cache": True}

    def __init__(self, local, device, request):
        import torch
        from transformers import AutoProcessor, AutoModelForImageTextToText
        self.max_pixels, self.max_tokens = vl_options(request)
        dtype = torch.bfloat16 if device == "cuda" else torch.float32
        self.processor = AutoProcessor.from_pretrained(local, trust_remote_code=False)
        self.model = AutoModelForImageTextToText.from_pretrained(
            local, dtype=dtype, attn_implementation="sdpa", trust_remote_code=False,
        ).to(device).eval()
        self.inference = {"adapter": self.adapter, "prompt": "OCR:",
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
                                      do_sample=False, num_beams=1, **self.generation)
        generated = outputs[0, inputs["input_ids"].shape[-1]:]
        eos = self.model.generation_config.eos_token_id
        eos = eos if isinstance(eos, list) else [eos]
        if len(generated) >= self.max_tokens and int(generated[-1]) not in eos:
            raise TokenLimitError("OCR reached token limit; result withheld to avoid truncated subtitles. Increase max_new_tokens or crop a smaller region.")
        return self.processor.decode(generated, skip_special_tokens=True).strip()


def is_scenery(text):
    """Hayai never answers that there is no text. On 200 pictures without a caption it wrote
    marks (164), a lone katakana (25) or Korean (5), hardly ever anything a caption would say."""
    if re.search("[가-힣]", text):
        text = re.sub("[0-9A-Za-z]", "", text)
    letters = re.sub("[^0-9A-Za-z０-９Ａ-Ｚａ-ｚぁ-ゖァ-ヺーｦ-ﾟ々㐀-䶿一-鿿]", "", text)
    return re.fullmatch("ー*|[ァ-ヺ]", letters) is not None


class PaddleMangaBackend(PaddleVLBackend):
    adapter = "paddle-vl-1.8-manga-v1"

    def recognize(self, image):
        # Readings above the kanji come as <rt>…</rt> behind them. Lines are kept.
        text = re.sub(r"<rt>.*?(</rt>|$)", "", super().recognize(image))
        return restore_punctuation(text)


class TokenCounter:
    """What Hayai's generate() uses of a tokenizer. It returns cut-off text like any other;
    only the number of tokens gives it away. No attribute may be called `tokenizer`: generate()
    would take that instead."""

    def __init__(self, tokenizer):
        # One count for each text since the list was last emptied.
        self.wrapped, self.counts = tokenizer, []
        self.bos_token_id, self.eos_token_id, self.pad_token_id = map(
            tokenizer.token_to_id, ("<bos>", "<eos>", "<pad>"))

    def decode(self, tokens, skip_special_tokens=True):
        self.counts.append(len(tokens))
        return self.wrapped.decode(tokens, skip_special_tokens=skip_special_tokens)


class HayaiBackend:
    needs_detection = False
    max_tokens = 128
    # Pictures read at once. More hardly made it faster.
    together = 8

    def __init__(self, local, device, request):
        import torch
        from safetensors.torch import load_file
        from tokenizers import Tokenizer
        from transformers.dynamic_module_utils import get_class_from_dynamic_module
        model_class = get_class_from_dynamic_module("modeling_hayai.HayaiModel", local)
        config = model_class.config_class.from_pretrained(local)
        # The library's defaults. Without this the model fetches the same from another repository.
        config.vision_config = {}
        self.model = model_class(config)
        # from_pretrained() would only warn about missing weights and read with random ones.
        missing = self.model.load_state_dict(load_file(Path(local) / "model.safetensors")).missing_keys
        if missing:
            raise RuntimeError(f"Hayai weights do not fit this transformers version: {missing[:3]}")
        self.model.to(device).eval()
        self.dtype = torch.float16 if device == "cuda" else torch.float32
        self.patches = get_class_from_dynamic_module("processing_hayai.HayaiImageProcessor", local)()
        self.tokens = TokenCounter(Tokenizer.from_file(str(Path(local) / "tokenizer.json")))
        self.inference = {"adapter": "hayai-v2.7-v1", "max_patches": "auto",
                          "max_new_tokens": self.max_tokens, "dtype": str(self.dtype)}

    def recognize(self, image):
        text = self.recognize_all([image])[0]
        if text is None:
            raise TokenLimitError("OCR reached token limit; result withheld to avoid truncated subtitles. Crop a smaller region.")
        return text

    def recognize_all(self, images):
        """The text of every picture, None for one that reached the token limit."""
        inputs = self.patches([image.convert("RGB") for image in images], device=self.model.device, dtype=self.dtype)
        self.tokens.counts.clear()
        texts = self.model.generate(
            inputs["pixel_values"], inputs["pixel_attention_mask"], inputs["spatial_shapes"], self.tokens,
            max_new_tokens=self.max_tokens, dtype=self.dtype, use_cuda_graph=False)
        return [self.finish(text, count) for text, count in zip(texts, self.tokens.counts, strict=True)]

    def finish(self, text, count):
        if is_scenery(text):
            return ""
        if count >= self.max_tokens:
            return None
        # Only words in Latin letters are separated by spaces.
        return re.sub(r"(?<![!-~])\s+|\s+(?![!-~])", "", restore_punctuation(text))


def download_source(model_id, revision):
    """(revision, file patterns) to fetch. Code comes along only where it is needed and known."""
    patterns = ["*.json", "*.safetensors", "*.txt", "*.model", "*.jinja", "*.tiktoken"]
    if model_id == HAYAI:
        patterns = patterns + ["*.py"]
    if model_id == PADDLE_MANGA:
        patterns = [f"{PADDLE_MANGA_FOLDER}/*"]
    return PINNED.get(model_id, revision), patterns


def load_backend(model_id, local, device, request):
    if model_id == MANGA:
        tuned = (SUBTITLE_WEIGHTS / "model.safetensors").is_file()
        return (SubtitleBackend if tuned else MangaBackend)(local, device, request)
    if model_id == PADDLE_VL:
        return PaddleVLBackend(local, device, request)
    if model_id == PADDLE_MANGA:
        return PaddleMangaBackend(str(Path(local) / PADDLE_MANGA_FOLDER), device, request)
    if model_id == HAYAI:
        return HayaiBackend(local, device, request)
    raise ValueError(f"Unsupported OCR model: {model_id}")
