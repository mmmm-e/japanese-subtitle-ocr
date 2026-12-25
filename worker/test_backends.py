import unittest
import re
from backends import (HAYAI, MANGA, HayaiBackend, SubtitleBackend, TokenCounter, TokenLimitError,
                      download_source, is_scenery, load_backend, subtitle_text, vl_options)

class Picture:
    def convert(self, mode):
        return self


class Tokens:
    def __init__(self, text):
        self.text = text

    def token_to_id(self, token):
        return {"<pad>": 0, "<bos>": 1, "<eos>": 2}[token]

    def decode(self, tokens, skip_special_tokens):
        return self.text


def hayai(text, tokens):
    """The adapter around a model that writes `text` in so many tokens."""
    class Model:
        device = "cpu"

        def generate(self, pixels, mask, shapes, tokenizer, max_new_tokens, dtype, use_cuda_graph):
            # The real one looks inside processors this way.
            tokenizer = getattr(tokenizer, "tokenizer", tokenizer)
            assert (tokenizer.pad_token_id, tokenizer.bos_token_id, tokenizer.eos_token_id) == (0, 1, 2)
            return [tokenizer.decode([9] * tokens, skip_special_tokens=True)]

    backend = HayaiBackend.__new__(HayaiBackend)
    backend.model, backend.dtype, backend.tokens = Model(), None, TokenCounter(Tokens(text))
    backend.patches = lambda images, device, dtype: dict.fromkeys(
        ("pixel_values", "pixel_attention_mask", "spatial_shapes"))
    return backend


class BackendOptionsTest(unittest.TestCase):
    def test_defaults(self):
        self.assertEqual(vl_options({}), (1003520, 512))

    def test_limits_protect_vram_and_generation(self):
        for request in ({"max_pixels": 0}, {"max_pixels": 99999999},
                        {"max_new_tokens": 0}, {"max_new_tokens": 100000}):
            with self.assertRaises(ValueError):
                vl_options(request)

    def test_horizontal_text_needs_the_fine_tune_to_see_text(self):
        backend = SubtitleBackend.__new__(SubtitleBackend)
        backend.model, backend.vertical = "original", "tuned"
        for seen, expected in (("", ""), ("…", ""), ("横", "original")):
            backend.generate = lambda model, image: seen if model == "tuned" else "original"
            self.assertEqual(backend.recognize(None), expected)

    def test_subtitle_text_restores_punctuation(self):
        self.assertEqual(subtitle_text("え っ . . . A I ! ?"), "えっ…AI！？")
        self.assertEqual(subtitle_text("...... (3.5)~"), "……（3.5）〜")

    def test_model_code_comes_only_from_the_commit_that_was_read(self):
        revision, patterns = download_source(HAYAI, "main")
        self.assertRegex(revision, re.compile("^[0-9a-f]{40}$"))
        self.assertIn("*.py", patterns)
        self.assertEqual(download_source(HAYAI, "other")[0], revision)
        revision, patterns = download_source(MANGA, "v2")
        self.assertEqual(revision, "v2")
        self.assertNotIn("*.py", patterns)

    def test_hayai_withholds_text_that_was_cut_off(self):
        backend = hayai("え っ ... NO WAY !?", tokens=5)
        self.assertEqual(backend.recognize(Picture()), "えっ…NO WAY！？")
        with self.assertRaises(TokenLimitError):
            hayai("ああああ", tokens=HayaiBackend.max_tokens).recognize(Picture())
        self.assertEqual(hayai("", tokens=0).recognize(Picture()), "")

    def test_hayai_text_on_empty_pictures_is_dropped(self):
        for text in ("", "…", "ー", "〜", "ン", "ッ！", "이곳에선다들거짓말만해요", "이때 1월, TV"):
            self.assertTrue(is_scenery(text), text)
        for text in ("え", "あ！", "家", "えー", "ワー！", "ヘッ", "OK！", "100", "ＯＫ", "々", "韓国語の가수"):
            self.assertFalse(is_scenery(text), text)
        # A loop on scenery is no caption that was cut off.
        self.assertEqual(hayai("가수,가수,가수", tokens=HayaiBackend.max_tokens).recognize(Picture()), "")

    def test_unknown_model_is_not_silently_replaced(self):
        with self.assertRaisesRegex(ValueError, "Unsupported"):
            load_backend("nonexistent", "unused", "cpu", {})

if __name__ == "__main__":
    unittest.main()
