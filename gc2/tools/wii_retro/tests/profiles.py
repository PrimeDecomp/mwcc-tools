"""Check the native Wii profile defaults and patch selection without stock tools."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from wii_retro_link import patch_flags, read_config  # noqa: E402


class Profiles(unittest.TestCase):
    def test_defaults(self):
        early = read_config("Wii_Dev_2007")["patches"]
        late = read_config("Wii_Dev_2008")["patches"]
        self.assertEqual(early, {**late, "keep_gqr0_side_effects": True})
        self.assertEqual(patch_flags(early), ["-DWII_DEV_KEEP_GQR0_SIDE_EFFECTS"])
        self.assertEqual(patch_flags(late), [])

    def test_independent_switches(self):
        profile = read_config("Wii_Dev_2008")["patches"]
        for name, flag in (
            ("struct_copy_alignment", "-DWII_RETRO_STOCK_ALIGNMENT"),
            ("destroy_loop_pretest", "-DWII_DEV_DISABLE_DESTROY_PRETEST"),
            ("aggregate_copy_scheduling", "-DWII_DEV_DISABLE_AGGREGATE_COPY"),
        ):
            with self.subTest(name=name):
                self.assertEqual(patch_flags({**profile, name: False}), [flag])

    def test_invalid_settings(self):
        profile = read_config("Wii_Dev_2008")["patches"]
        for invalid in (None, {}, {**profile, "typo": True}, {**profile, "keep_gqr0_side_effects": 1}):
            with self.subTest(settings=invalid), self.assertRaises(ValueError):
                patch_flags(invalid)


if __name__ == "__main__":
    unittest.main()
