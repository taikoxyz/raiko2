#!/usr/bin/env python3
"""Run the EVM key scanner and the pre-push hook against temporary Git repositories."""

import os
from pathlib import Path
import secrets
import shutil
import subprocess
import sys
import tempfile
import unittest


REPO_ROOT = Path(__file__).resolve().parents[2]
SCANNER = Path("scripts/security/check_evm_private_keys.py")
PRE_PUSH = Path(".githooks/pre-push")
# The hook starts the scanner through `uv run`. This interpreter already has the packages.
UV_STUB = f"""#!/usr/bin/env bash
while [[ "$1" != python ]]; do shift; done
shift
exec "{sys.executable}" "$@"
"""


class KeyScanTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        stub = self.root / "bin" / "uv"
        stub.parent.mkdir()
        stub.write_text(UV_STUB, encoding="utf-8")
        stub.chmod(0o755)
        self.env = {
            key: value for key, value in os.environ.items() if not key.startswith("GIT_")
        } | {
            "PATH": f"{stub.parent}{os.pathsep}{os.environ['PATH']}",
            "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_CONFIG_SYSTEM": os.devnull,
        }
        for role in ("AUTHOR", "COMMITTER"):
            self.env |= {
                f"GIT_{role}_NAME": "Test",
                f"GIT_{role}_EMAIL": "test@example.invalid",
            }

        self.git("init", "--quiet", "--bare", "-b", "main", "remote.git", cwd=self.root)
        self.work = self.clone("work")
        for path in (SCANNER, PRE_PUSH):
            target = self.work / path
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(REPO_ROOT / path, target)
        self.commit("file", "base")
        self.git("push", "--quiet", "origin", "main")
        self.git("config", "core.hooksPath", ".githooks")
        self.key_line = f"PRIVATE_KEY=0x{secrets.token_hex(32)}"

    def run_command(self, *command, cwd=None):
        return subprocess.run(
            command, cwd=cwd or self.work, env=self.env, capture_output=True, text=True
        )

    def git(self, *args, cwd=None):
        result = self.run_command("git", *args, cwd=cwd)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout.strip()

    def clone(self, name):
        self.git("clone", "--quiet", "remote.git", name, cwd=self.root)
        return self.root / name

    def commit(self, path, content, cwd=None):
        root = cwd or self.work
        (root / path).write_text(content + "\n", encoding="utf-8")
        self.git("add", "--all", cwd=root)
        self.git("commit", "--quiet", "-m", content[:4], cwd=root)
        return self.git("rev-parse", "HEAD", cwd=root)

    def merge_with_key_in_resolution(self):
        self.git("checkout", "--quiet", "-b", "side")
        self.commit("file", "side")
        self.git("checkout", "--quiet", "main")
        self.commit("file", "main")
        self.assertNotEqual(self.run_command("git", "merge", "side").returncode, 0)
        merge = self.commit("file", self.key_line)
        self.commit("file", "clean")
        return merge

    def scan(self, *args):
        return self.run_command(sys.executable, str(SCANNER), *args)

    def assert_key_found(self, result):
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("EVM private key scan failed", result.stderr)
        self.assertNotIn(self.key_line, result.stdout + result.stderr)

    def test_reports_a_key_in_a_commit(self):
        self.assert_key_found(self.scan("--git-commit", self.commit("file", self.key_line)))

    def test_reports_a_key_added_by_a_merge_resolution(self):
        self.assert_key_found(self.scan("--git-commit", self.merge_with_key_in_resolution()))

    def test_accepts_a_commit_that_deletes_a_file(self):
        self.git("rm", "--quiet", "file")
        self.git("commit", "--quiet", "-m", "delete")
        result = self.scan("--git-commit", "HEAD")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_skips_a_submodule_but_scans_the_other_files(self):
        def commit_submodule():
            # The commit of a submodule is not in the repository that uses it.
            self.git("update-index", "--add", "--cacheinfo", f"160000,{'1' * 40},vendor")
            self.git("commit", "--quiet", "-m", "submodule")
            self.assertEqual(self.scan("--git-commit", "HEAD").returncode, 0)

        commit_submodule()
        self.git("rm", "--quiet", "--cached", "vendor")
        self.assert_key_found(self.scan("--git-commit", self.commit("vendor", self.key_line)))
        commit_submodule()

    def test_accepts_an_empty_range_without_scanning_the_worktree(self):
        (self.work / "untracked").write_text(self.key_line, encoding="utf-8")
        result = self.scan("--git-rev-range", "HEAD..HEAD")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Scanned 0 file entries", result.stdout)

    def test_fails_when_git_cannot_read_the_request(self):
        for args in (
            ("--git-rev-range", "origin/missing..HEAD"),
            ("--git-commit", "deadbeef" * 5),
        ):
            with self.subTest(args=args):
                result = self.scan(*args)
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn("git", result.stderr)

    def test_push_blocks_a_key_added_by_a_merge_resolution(self):
        self.merge_with_key_in_resolution()
        self.assertNotEqual(self.run_command("git", "push", "origin", "main").returncode, 0)

    def test_push_blocks_a_key_when_the_remote_tip_is_unknown_locally(self):
        other = self.clone("other")
        self.commit("other", "other", cwd=other)
        self.git("push", "--quiet", "origin", "main", cwd=other)
        self.commit("file", self.key_line)
        result = self.run_command("git", "push", "--force", "origin", "main")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("EVM private key scan failed", result.stderr)

    def test_push_blocks_a_key_that_only_another_remote_has(self):
        self.git("init", "--quiet", "--bare", "-b", "main", "private.git", cwd=self.root)
        self.git("remote", "add", "private", "../private.git")
        self.commit("file", self.key_line)
        self.git("push", "--quiet", "--no-verify", "private", "main")
        self.commit("file", "clean")
        for destination in ("origin", "../remote.git"):
            for branch in ("main", "new"):
                with self.subTest(destination=destination, branch=branch):
                    result = self.run_command("git", "push", destination, f"HEAD:{branch}")
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("EVM private key scan failed", result.stderr)

    def test_push_of_a_new_branch_skips_commits_that_the_destination_has(self):
        self.commit("file", self.key_line)
        self.git("push", "--quiet", "--no-verify", "origin", "main")
        self.commit("file", "clean")
        self.git("push", "--quiet", "../remote.git", "HEAD:new")

    def test_push_accepts_a_deleted_ref(self):
        self.git("push", "--quiet", "origin", "HEAD:old")
        self.git("push", "--quiet", "origin", ":old")

    def test_push_accepts_clean_commits_over_an_unknown_remote_tip(self):
        other = self.clone("other")
        self.commit("other", "other", cwd=other)
        self.git("push", "--quiet", "origin", "main", cwd=other)
        self.commit("file", "clean")
        self.git("push", "--quiet", "--force", "origin", "main")


if __name__ == "__main__":
    unittest.main()
