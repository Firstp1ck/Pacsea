"""Exercise unattended release entrypoints with isolated repositories and commands."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


SOURCE = Path(__file__).resolve().parents[1]


class UnattendedReleaseTests(unittest.TestCase):
    """Verify previews and failure gates never publish an invalid candidate."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="pacsea-release-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.project = self.root / "project"
        scripts = self.project / "dev/scripts"
        scripts.mkdir(parents=True)
        for source in SOURCE.glob("release*"):
            shutil.copy2(source, scripts / source.name)
        (self.project / "Cargo.toml").write_text('[package]\nversion = "0.8.2"\n')
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.trace = self.root / "trace"
        self.env = dict(os.environ, PATH=f"{self.bin}:{os.environ['PATH']}",
                        TRACE=str(self.trace),
                        PACSEA_AUR_BIN_DIR=str(self.root / "aur-bin"),
                        PACSEA_AUR_GIT_DIR=str(self.root / "aur-git"),
                        PACSEA_RELEASE_ASSET_TIMEOUT="0")
        for name in ["aur-bin", "aur-git"]:
            clone = self.root / name
            clone.mkdir()
            (clone / "PKGBUILD").write_text("pkgver=0.8.2\npkgrel=2\n")
        self.stub("git", '''printf 'git %s\\n' "$*" >> "$TRACE"
case "$*" in
  *"branch --show-current"*) printf 'main\\n' ;;
  *"status --porcelain"*) [[ "${STATUS_EXIT:-0}" == 0 ]] || exit "$STATUS_EXIT"; printf '%s' "${DIRTY_TREE:-}" ;;
  *"rev-parse --show-toplevel"*) printf '%s\\n' "${GIT_TOP_LEVEL:-$2}" ;;
  *"rev-parse --verify"*) exit "${TAG_EXIT:-1}" ;;
  *"ls-remote"*) exit 2 ;;
  *"diff --cached"*) exit "${DIFF_EXIT:-0}" ;;
esac
''')
        self.stub("cargo", '''printf 'cargo %s\\n' "$*" >> "$TRACE"
exit "${CARGO_EXIT:-0}"
''')
        self.stub("curl", '''printf 'curl %s\\n' "$*" >> "$TRACE"
exit "${ASSET_EXIT:-0}"
''')
        self.stub("makepkg", '''printf 'makepkg %s\\n' "$*" >> "$TRACE"
exit "${MAKEPKG_EXIT:-0}"
''')
        self.stub("gitleaks", "exit 0\n")
        updater = scripts / "update-sha256sums.sh"
        updater.write_text('''#!/bin/bash
printf 'checksum %s\\n' "$*" >> "$TRACE"
[[ -f "$2" && "$PWD" == "$(dirname "$(realpath "$2")")" ]] || exit 94
exit "${CHECKSUM_EXIT:-0}"
''')
        updater.chmod(0o755)

    def stub(self, name, body):
        path = self.bin / name
        path.write_text("#!/bin/bash\n" + body)
        path.chmod(0o755)

    def run_release(self, *args, **env):
        return subprocess.run(["bash", str(self.project / "dev/scripts/release.sh"),
                               *args], stdin=subprocess.DEVNULL, text=True,
                              capture_output=True, timeout=10,
                              env=dict(self.env, **env), cwd=self.root)

    def commands(self):
        return self.trace.read_text() if self.trace.exists() else ""

    def assert_no_publish(self):
        self.assertFalse(any(line.startswith("git ") and "push" in line.split()
                             for line in self.commands().splitlines()))
        self.assertNotIn("cargo publish", self.commands())

    def test_phase5_preview_requires_no_stdin_and_preserves_files(self):
        before = (self.root / "aur-bin/PKGBUILD").read_bytes()
        result = self.run_release("--yes", "--dry-run", "--from-phase", "5",
                                  "--skip-wiki", "0.8.3")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual((self.root / "aur-bin/PKGBUILD").read_bytes(), before)
        self.assert_no_publish()
        self.assertNotIn("checksum ", self.commands())
        self.assertNotIn("makepkg ", self.commands())

    def test_missing_version_is_an_actionable_error(self):
        result = self.run_release("--yes", "--from-phase", "5")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("version", (result.stdout + result.stderr).lower())
        self.assert_no_publish()

    def test_missing_aur_directory_does_not_prompt(self):
        result = self.run_release("--yes", "--from-phase", "5", "0.8.3",
                                  PACSEA_AUR_BIN_DIR=str(self.root / "missing"))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("PACSEA_AUR_BIN_DIR", result.stdout + result.stderr)
        self.assert_no_publish()

    def test_asset_timeout_precedes_checksum_changes_and_pushes(self):
        result = self.run_release("--yes", "--from-phase", "5", "--skip-wiki",
                                  "0.8.3", ASSET_EXIT="22")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("curl ", self.commands())
        self.assertNotIn("checksum ", self.commands())
        self.assert_no_publish()

    def test_checksum_failure_cannot_be_accepted_automatically(self):
        result = self.run_release("--yes", "--from-phase", "5", "--skip-wiki",
                                  "0.8.3", CHECKSUM_EXIT="12")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("--yes", self.commands())
        self.assert_no_publish()

    def test_source_verification_failure_blocks_all_aur_pushes(self):
        result = self.run_release("--yes", "--from-phase", "5", "--skip-wiki",
                                  "0.8.3", MAKEPKG_EXIT="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("makepkg ", self.commands())
        self.assert_no_publish()

    def test_phase5_updates_both_recipes_and_then_publishes(self):
        result = self.run_release("--yes", "--from-phase", "5", "--skip-wiki",
                                  "0.8.3")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        commands = self.commands()
        self.assertIn("--update-srcinfo", commands)
        self.assertIn("--version 0.8.3", commands)
        lines = commands.splitlines()
        pushes = [i for i, line in enumerate(lines)
                  if line.startswith("git ") and "push" in line.split()]
        self.assertTrue(pushes)
        self.assertGreater(min(pushes), max(i for i, line in enumerate(lines)
                                           if line.startswith("makepkg ")))
        for name in ["aur-bin", "aur-git"]:
            text = (self.root / name / "PKGBUILD").read_text()
            self.assertIn("pkgver=0.8.3", text)
            self.assertIn("pkgrel=1", text)

    def test_required_check_failure_blocks_full_release(self):
        result = self.run_release("--yes", "--skip-docs", "--skip-wiki",
                                  "--skip-crates", "0.8.3", CARGO_EXIT="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("cargo ", self.commands())
        self.assert_no_publish()

    def test_dirty_tree_blocks_unattended_release(self):
        result = self.run_release("--yes", "--skip-docs", "--skip-wiki",
                                  "0.8.3", DIRTY_TREE=" M unrelated.txt")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("clean", (result.stdout + result.stderr).lower())
        self.assert_no_publish()

    def test_existing_tag_is_never_recreated(self):
        result = self.run_release("--yes", "--skip-docs", "--skip-wiki",
                                  "0.8.3", TAG_EXIT="0")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("tag", (result.stdout + result.stderr).lower())
        self.assertNotIn("tag -d", self.commands())
        self.assert_no_publish()

    def test_relative_aur_clone_paths_are_resolved_before_changing_directory(self):
        result = self.run_release("--yes", "--from-phase", "5", "--skip-wiki",
                                  "0.8.3", PACSEA_AUR_BIN_DIR="aur-bin",
                                  PACSEA_AUR_GIT_DIR="aur-git")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("--pkgbuild " + str(self.root / "aur-bin/PKGBUILD"), self.commands())

    def test_enclosing_repository_is_not_accepted_as_an_aur_clone(self):
        result = self.run_release("--yes", "--from-phase", "5", "--skip-wiki",
                                  "0.8.3", GIT_TOP_LEVEL=str(self.root))
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("checksum ", self.commands())
        self.assert_no_publish()

    def test_git_status_failure_blocks_before_recipe_edits(self):
        result = self.run_release("--yes", "--from-phase", "5", "--skip-wiki",
                                  "0.8.3", STATUS_EXIT="128")
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("checksum ", self.commands())
        self.assert_no_publish()

    def test_git_diff_failure_blocks_commit_and_push(self):
        result = self.run_release("--yes", "--from-phase", "5", "--skip-wiki",
                                  "0.8.3", DIFF_EXIT="128")
        self.assertNotEqual(result.returncode, 0)
        self.assert_no_publish()

    def test_missing_wiki_fails_before_any_aur_changes(self):
        result = self.run_release("--yes", "--from-phase", "5", "0.8.3",
                                  PACSEA_WIKI_DIR=str(self.root / "missing-wiki"))
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("checksum ", self.commands())
        self.assert_no_publish()

    def test_full_preview_preserves_version_and_never_runs_checks(self):
        result = self.run_release("--non-interactive", "--dry-run", "--skip-docs",
                                  "--skip-wiki", "0.8.3")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('version = "0.8.2"', (self.project / "Cargo.toml").read_text())
        self.assertEqual(self.commands(), "")

    @unittest.skipUnless(shutil.which("fish"), "Fish is not installed")
    def test_fish_forwards_unattended_arguments_to_bash(self):
        result = subprocess.run(
            ["fish", str(self.project / "dev/scripts/release.fish"), "-y",
             "--dry-run", "--from-phase", "5", "--skip-wiki", "0.8.3"],
            stdin=subprocess.DEVNULL, capture_output=True, text=True,
            timeout=10, env=self.env)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Unattended release v0.8.3", result.stdout)
        self.assertEqual(self.commands(), "")


if __name__ == "__main__":
    unittest.main()
