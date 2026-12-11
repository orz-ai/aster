"""Exercise packaging decisions using real Git commit graphs."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from scripts.release_gate import docs_only


class ReleaseGateTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.old_cwd = os.getcwd()
        os.chdir(self.temp.name)
        self.git("init", "-q")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.invalid")
        self.commit("initial")
        self.base = self.git("rev-parse", "HEAD")

    def tearDown(self):
        os.chdir(self.old_cwd)
        self.temp.cleanup()

    def git(self, *args):
        return subprocess.check_output(["git", *args], text=True, stderr=subprocess.DEVNULL).strip()

    def commit(self, subject):
        subprocess.run(["git", "commit", "--allow-empty", "-q", "-m", subject], check=True)
        return self.git("rev-parse", "HEAD")

    def test_single_and_multiple_docs_commits(self):
        self.commit("docs: update guide")
        self.commit("docs(readme): update images")
        self.assertTrue(docs_only(self.base, self.git("rev-parse", "HEAD")))

    def test_mixed_push_must_build(self):
        self.commit("feat: add capability")
        self.commit("docs: update guide")
        self.assertFalse(docs_only(self.base, self.git("rev-parse", "HEAD")))

    def test_merge_commit_does_not_mask_docs(self):
        self.git("checkout", "-qb", "dev")
        self.commit("docs: update guide")
        self.git("checkout", "-q", "-")
        self.git("merge", "--no-ff", "-qm", "Merge dev", "dev")
        self.assertTrue(docs_only(self.base, self.git("rev-parse", "HEAD")))

    def test_unknown_history_or_no_commits_builds(self):
        self.assertFalse(docs_only("0" * 40, self.base))
        self.assertFalse(docs_only("badref", self.base))
        self.assertFalse(docs_only(self.base, self.base))


if __name__ == "__main__":
    unittest.main()
