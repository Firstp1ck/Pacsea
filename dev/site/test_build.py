"""Exercise the static Pages build without network access or a running server."""

from html.parser import HTMLParser
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from urllib.parse import urlsplit

import build


class Page(HTMLParser):
    def __init__(self, path):
        super().__init__()
        self.ids = set()
        self.links = []
        self.feed(path.read_text())

    def handle_starttag(self, tag, attrs):
        for name, value in attrs:
            if name == "id":
                self.ids.add(value)
            elif name in ("href", "src", "poster"):
                self.links.append(urlsplit(value))


class SiteTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_routes_and_assets_alongside_rustdoc(self):
        docs = self.root / "pacsea/index.html"
        docs.parent.mkdir()
        docs.write_text("Rust API")
        build.build(self.root)
        self.assertEqual(docs.read_text(), "Rust API")
        routes = ("", "videos", "contributors", "social")
        self.assertEqual(
            {path.parent for path in self.root.rglob("index.html")},
            {self.root / route for route in (*routes, "pacsea")},
        )
        for route in routes:
            folder = self.root / route
            page = Page(folder / "index.html")
            for url in page.links:
                if url.scheme:
                    self.assertEqual(url.scheme, "https")
                    continue
                target = (folder / url.path).resolve()
                self.assertTrue(target.is_relative_to(self.root))
                if target.is_dir():
                    target /= "index.html"
                self.assertTrue(target.is_file(), target)
                if url.fragment:
                    self.assertIn(url.fragment, Page(target).ids)
            self.assertNotIn("Concept", (folder / "index.html").read_text())
        self.assertIn(build.ARCHIVE, (self.root / "videos/index.html").read_text())

    def test_reject_wrong_video_release(self):
        archive = self.root / "videos.zip"
        archive.write_bytes(b"unverified")
        with self.assertRaisesRegex(ValueError, "Unexpected video archive"):
            build.build(self.root, archive)
        self.assertFalse((self.root / "videos").exists())


if __name__ == "__main__":
    unittest.main()
