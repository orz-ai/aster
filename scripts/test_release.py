#!/usr/bin/env python3
"""Exercise the release workflow's publish shell against a fake GitHub CLI."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import textwrap
import unittest

ROOT = Path(__file__).resolve().parent.parent


def publish_script():
    workflow = (ROOT / ".github/workflows/release.yml").read_text()
    return textwrap.dedent(workflow.split("        run: |\n", 1)[1])


class PublishTests(unittest.TestCase):
    def run_publish(self, *, tag_exists, release_exists, current_sha="abc123", later_docs=False):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            bin_dir = root / "bin"
            bin_dir.mkdir()
            log = root / "calls.jsonl"
            fake_gh = bin_dir / "gh"
            fake_gh.write_text(textwrap.dedent('''\
                #!/usr/bin/env python3
                import json, os, sys
                args = sys.argv[1:]
                with open(os.environ["TEST_CALLS"], "a") as f:
                    f.write(json.dumps(args) + "\\n")
                if args[:1] == ["api"] and "git/ref/heads/main" in args[1]:
                    print(os.environ["TEST_MAIN_SHA"])
                elif args[:1] == ["api"] and "git/ref/tags/" in args[1]:
                    sys.exit(0 if os.environ["TEST_TAG_EXISTS"] == "1" else 1)
                elif args[:2] == ["release", "view"]:
                    sys.exit(0 if os.environ["TEST_RELEASE_EXISTS"] == "1" else 1)
            '''))
            fake_gh.chmod(0o755)
            fake_git = bin_dir / "git"
            fake_git.write_text("#!/bin/sh\nexit 0\n")
            fake_git.chmod(0o755)
            scripts = root / "scripts"
            scripts.mkdir()
            (scripts / "release_gate.py").write_text("import os, sys\nsys.exit(0 if os.environ['TEST_LATER_DOCS'] == '1' else 1)\n")
            dist = root / "dist"
            dist.mkdir()
            (dist / "Aster-v1.0.0-x86_64-unknown-linux-gnu.tar.gz").touch()
            (dist / "SHA256SUMS.txt").touch()
            env = os.environ.copy()
            env.update({
                "PATH": f"{bin_dir}{os.pathsep}{env['PATH']}",
                "GH_REPO": "example/aster", "RELEASE_SHA": "abc123",
                "TEST_MAIN_SHA": current_sha, "TEST_CALLS": str(log),
                "TEST_LATER_DOCS": str(int(later_docs)),
                "TEST_TAG_EXISTS": str(int(tag_exists)),
                "TEST_RELEASE_EXISTS": str(int(release_exists)),
            })
            subprocess.run(["bash", "-euo", "pipefail", "-c", publish_script()], cwd=root, env=env, check=True, capture_output=True, text=True)
            return [json.loads(line) for line in log.read_text().splitlines()]

    def test_create_fixed_version_release(self):
        calls = self.run_publish(tag_exists=False, release_exists=False)
        create = next(call for call in calls if call[:2] == ["release", "create"])
        self.assertEqual(create[2], "v1.0.0")
        self.assertIn("Aster v1.0.0", create)
        self.assertIn("abc123", create)
        self.assertFalse(any("PATCH" in call for call in calls))

    def test_update_existing_tag_and_assets(self):
        calls = self.run_publish(tag_exists=True, release_exists=True)
        self.assertTrue(any(call[:3] == ["api", "--method", "PATCH"] and "sha=abc123" in call and "force=true" in call for call in calls))
        self.assertTrue(any(call[:3] == ["release", "upload", "v1.0.0"] and "--clobber" in call for call in calls))
        self.assertTrue(any(call[:3] == ["release", "edit", "v1.0.0"] and "--latest" in call for call in calls))

    def test_docs_push_does_not_suppress_inflight_release(self):
        calls = self.run_publish(tag_exists=False, release_exists=False, current_sha="newer", later_docs=True)
        self.assertTrue(any(call[:2] == ["release", "create"] for call in calls))

    def test_old_build_cannot_replace_newer_main(self):
        calls = self.run_publish(tag_exists=True, release_exists=True, current_sha="newer")
        self.assertEqual(len(calls), 1)
        self.assertIn("git/ref/heads/main", calls[0][1])


if __name__ == "__main__":
    unittest.main()
