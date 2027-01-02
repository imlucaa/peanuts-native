"""The Android pack keeps only the current profile's tuning table."""
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'scripts'), str(ROOT / 'packer')]
import pack_android


class PackTuning(unittest.TestCase):
    def test_rebuild_replaces_and_removes_rules(self):
        with tempfile.TemporaryDirectory() as directory:
            profile = Path(directory) / 'profile'
            out = Path(directory) / 'pack'
            profile.mkdir()
            out.mkdir()
            src = profile / 'tune.tsv'
            dest = out / src.name
            for rules in (b'first\n', b'second\n'):
                src.write_bytes(rules)
                pack_android.place_tuning(profile, out)
                self.assertEqual(dest.read_bytes(), rules)
            src.unlink()
            pack_android.place_tuning(profile, out)
            self.assertFalse(dest.exists())
