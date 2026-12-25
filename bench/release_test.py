"""Exercise the release metadata reader independently of the current version."""
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "blood"))
from version import release, sync


class ReleaseTest(unittest.TestCase):
    def test_latest_notes_only(self):
        text = "## Unreleased\n\n## 2.10.0\n\n- New\n\n## 2.9.0\n- Earlier"
        self.assertEqual(release(text), ("2.10.0", "- New", ""))

    def test_reject_invalid_release(self):
        for entry in ("1.2", "1.02.3", "v1.2.3", "1.2.3-rc", "1.2.3\n## 1.2.3",
                      "1.2.3\n## 1.2.4", "1.2.3\n\n## 1.2.2"):
            with self.subTest(entry=entry), self.assertRaises(ValueError):
                release(f"## Unreleased\n## {entry}\nnotes")

    def test_build_inputs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "package.blood").write_text('    version: "old"\n')
            (root / "main.blood").write_text('pub const VERSION_TRIPLE: str = "old"\n')
            with self.assertRaises(ValueError):
                sync(root, "1.2.3", False)
            sync(root, "1.2.3", True)
            sync(root, "1.2.3", False)
            for path in root.iterdir():
                self.assertIn('"1.2.3"', path.read_text())


if __name__ == "__main__":
    unittest.main()
