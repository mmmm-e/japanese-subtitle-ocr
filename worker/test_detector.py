import unittest
from PIL import Image
from backends import TokenLimitError
from detector import FAILED_TEXT, group_blocks, is_vertical, read, read_all, sample_points

class Engine:
    def __init__(self, *replies):
        self.replies = list(replies)

    def recognize(self, image):
        reply = self.replies.pop(0)
        if isinstance(reply, Exception):
            raise reply
        return reply

class Several(Engine):
    """Reads up to three pictures at once."""
    together = 3

    def __init__(self, at_once, *replies):
        super().__init__(*replies)
        self.at_once, self.asked = at_once, []

    def recognize_all(self, images):
        self.asked.append(len(images))
        if isinstance(self.at_once, Exception):
            raise self.at_once
        return self.at_once[:len(images)]

class Detector:
    def __init__(self, count):
        self.count = count

    def blocks(self, image):
        return [(image, True)] * self.count

class DetectorTest(unittest.TestCase):
    image = Image.new("RGB", (10, 10))

    def test_vertical_columns_form_one_block(self):
        self.assertEqual(group_blocks([(10, 0, 40, 200), (55, 0, 85, 180)]), [(10, 0, 85, 200)])

    def test_blocks_follow_reading_order(self):
        left, right = (0, 0, 30, 200), (400, 0, 430, 200)
        self.assertEqual(group_blocks([left, right]), [right, left])
        top, bottom = (0, 0, 200, 30), (0, 400, 200, 430)
        self.assertEqual(group_blocks([bottom, top]), [top, bottom])

    def test_orientation_follows_the_long_lines(self):
        self.assertTrue(is_vertical([(0, 0, 30, 300), (40, 0, 70, 90), (5, 310, 12, 315)]))
        self.assertFalse(is_vertical([(0, 0, 300, 30), (0, 40, 90, 70)]))

    def test_samples_follow_main_lines_and_skip_specks(self):
        points = sample_points([(0, 0, 30, 300), (50, 0, 55, 5)])
        self.assertEqual(len(points), 6)
        self.assertTrue(all(x == 15 and t == 30 for x, _, t in points))
        self.assertEqual(len(sample_points([(0, 0, 30, 30)])), 1)

    def test_vertical_blocks_use_the_vertical_reader(self):
        engine = Engine("横")
        engine.recognize_vertical = lambda image: "縦"
        self.assertEqual(read(engine, Detector(1), self.image), "縦")
        self.assertEqual(read(engine, None, self.image), "横")

    def test_no_detected_text_is_empty(self):
        self.assertEqual(read(Engine(), Detector(0), self.image), "")

    def test_background_junk_is_dropped_only_when_detecting(self):
        self.assertEqual(read(Engine("t", "1\nA+", "●●●", "はい♡"), Detector(4), self.image), "はい♡")
        self.assertEqual(read(Engine("OK"), None, self.image), "OK")

    def test_token_limit_marks_only_that_block(self):
        engine = Engine("一", TokenLimitError("limit"), "三")
        self.assertEqual(read(engine, Detector(3), self.image), f"一\n{FAILED_TEXT}\n三")

    def test_full_region_failure_retries_by_blocks(self):
        engine = Engine(TokenLimitError("limit"), "はい")
        self.assertEqual(read(engine, None, self.image, lambda: Detector(1)), "はい")

    def test_unrecoverable_failure_stays_visible(self):
        for retry in (None, Detector(0)):
            engine = Engine(TokenLimitError("limit"))
            self.assertEqual(read(engine, None, self.image, lambda: retry), FAILED_TEXT)

    def test_successful_read_never_loads_the_detector(self):
        self.assertEqual(read(Engine("text"), None, self.image, self.fail), "text")

    def test_several_pictures_are_read_at_once_where_that_works(self):
        engine = Several(["一", "二", "三"], "一人")
        self.assertEqual(read_all(engine, None, [self.image] * 3), ["一", "二", "三"])
        self.assertEqual(read_all(engine, None, [self.image]), ["一人"])
        self.assertEqual(engine.asked, [3])
        self.assertEqual(read_all(Engine("一", "二"), None, [self.image] * 2), ["一", "二"])

    def test_one_picture_that_failed_is_tried_again_alone(self):
        engine = Several(["一", None, "三"], "二")
        self.assertEqual(read_all(engine, None, [self.image] * 3), ["一", "二", "三"])

    def test_without_the_memory_for_several_pictures_they_are_read_one_by_one(self):
        engine = Several(RuntimeError("out of memory"), "一", "二", "三", "四")
        self.assertEqual(read_all(engine, None, [self.image] * 2), ["一", "二"])
        self.assertEqual(read_all(engine, None, [self.image] * 2), ["三", "四"])
        self.assertEqual(engine.asked, [2], "tried once")

    def test_other_errors_still_stop_the_run(self):
        with self.assertRaisesRegex(RuntimeError, "CUDA"):
            read(Engine(RuntimeError("CUDA out of memory")), None, self.image, self.fail)

if __name__ == "__main__":
    unittest.main()
