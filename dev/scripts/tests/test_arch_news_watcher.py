"""Run the watcher's embedded Python without accessing GitHub or writing a Gist."""

import io
import json
import os
from pathlib import Path
import tempfile
import textwrap
from types import SimpleNamespace
import unittest
from unittest.mock import patch


WORKFLOW = Path(__file__).resolve().parents[3] / ".github/workflows/arch-news-watcher.yml"


class ArchNewsWatcherTests(unittest.TestCase):
    def build(self, releases, tags=(), override=""):
        source = WORKFLOW.read_text().split("python3 << 'EOF'\n", 1)[1].split("\n          EOF", 1)[0]
        entry = SimpleNamespace(title="Delays in onboarding", summary="Update",
                                published_parsed=(2026, 12, 8, 15, 42, 33))
        modules = {
            "feedparser": SimpleNamespace(parse=lambda _: SimpleNamespace(entries=[entry])),
            "html2text": SimpleNamespace(HTML2Text=lambda: SimpleNamespace(handle=str)),
        }
        base = "https://api.github.com/repos/example/pacsea"
        responses = {
            f"{base}/releases/latest": {"tag_name": "walkthroughs-1"},
            f"{base}/releases?per_page=30": releases,
            f"{base}/tags?per_page=30": [{"name": tag} for tag in tags],
        }

        def fetch(request, **kwargs):
            self.assertFalse(override, "Explicit versions should skip GitHub")
            self.assertEqual(request.get_header("Authorization"), "Bearer repository-token")
            return io.BytesIO(json.dumps(responses[request.full_url]).encode())

        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "announcement.json"
            env = dict(PACSEA_REPO="example/pacsea", PACSEA_VERSION=override,
                       GH_TOKEN="repository-token", GIST_FILENAME=str(output))
            with (patch.dict(os.environ, env, clear=True), patch.dict("sys.modules", modules),
                  patch("urllib.request.urlopen", fetch)):
                exec(textwrap.dedent(source), {})
            return json.loads(output.read_text())

    def test_uses_published_prerelease_when_latest_is_a_walkthrough(self):
        payload = self.build([
            {"tag_name": "v1.0.0", "draft": True},
            {"tag_name": "v0.8.3", "prerelease": True},
            {"tag_name": "walkthroughs-1"},
        ])
        self.assertEqual(payload["id"], "08-12-2026-delays-in-onboarding")
        self.assertEqual(payload["min_version"], "0.7.0")

    def test_skips_non_version_releases_and_tags(self):
        payload = self.build([{"tag_name": "walkthroughs-1"}], ["docs", "0.6.2"])
        self.assertEqual(payload["min_version"], "0.5.0")

    def test_no_usable_version(self):
        with self.assertRaisesRegex(SystemExit, "PACSEA_VERSION"):
            self.build([], ["walkthroughs-1"])

    def test_override_skips_github_and_clamps_minor(self):
        self.assertEqual(self.build([], override="v1.0.2")["min_version"], "1.0.0")

    def test_invalid_override(self):
        with self.assertRaisesRegex(SystemExit, "PACSEA_VERSION"):
            self.build([], override="walkthroughs-1")
