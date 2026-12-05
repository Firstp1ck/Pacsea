"""Verify VCS package versions follow Cargo rather than unrelated repository tags."""

from pathlib import Path
import os
import subprocess
import tempfile
import unittest


PKGBUILD = Path(__file__).resolve().parents[3] / "PKGBUILD-git"


class SourcePackageVersionTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="pacsea-pkgver-")
        self.addCleanup(self.temp.cleanup)
        self.srcdir = Path(self.temp.name)
        self.repo = self.srcdir / "Pacsea"
        self.repo.mkdir()
        self.env = dict(os.environ, GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                        GIT_TERMINAL_PROMPT="0", GIT_EDITOR="true")
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True, env=self.env, timeout=10)
        (self.repo / "Cargo.toml").write_text('[package]\nversion = "0.8.3"\n')
        self.git("add", "Cargo.toml")
        self.git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                 "commit", "-qm", "Fixture")
        self.git("tag", "walkthroughs-1")

    def git(self, *args):
        return subprocess.check_output(["git", "-C", str(self.repo), *args],
                                       text=True, env=self.env, timeout=10).strip()

    def pkgver(self):
        return subprocess.run(
            ["bash", "-c", 'source "$1"; srcdir="$2"; pkgver',
             "fixture", str(PKGBUILD), str(self.srcdir)],
            text=True, capture_output=True, timeout=10, env=self.env)

    def test_cargo_version_wins_over_walkthrough_tag(self):
        result = self.pkgver()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "0.8.3.r1.g" + self.git("rev-parse", "--short=8", "HEAD"))

    def test_missing_cargo_version_is_rejected(self):
        (self.repo / "Cargo.toml").write_text('[package]\nname = "pacsea"\n')
        self.assertNotEqual(self.pkgver().returncode, 0)

    def test_native_vcs_source_is_declared(self):
        result = subprocess.run(
            ["bash", "-c", 'source "$1"; printf "%s\\n" "${source[@]}"',
             "fixture", str(PKGBUILD)], text=True, capture_output=True, check=True, timeout=10, env=self.env)
        self.assertEqual(result.stdout.strip(),
                         "Pacsea::git+https://github.com/Firstp1ck/Pacsea.git#branch=main")


if __name__ == "__main__":
    unittest.main()
