"""`python3 -m unittest front/scripts/test_link_files.py` (run by `make front-test`)."""

import contextlib
import importlib.util
import io
import json
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location("link_files", Path(__file__).with_name("link-files.py"))
link_files = importlib.util.module_from_spec(spec)
spec.loader.exec_module(link_files)

FINGERPRINT = ":".join(["AB"] * 32)


def run(*args: str) -> tuple[Path, str]:
    out = Path(tempfile.mkdtemp())
    printed = io.StringIO()
    with contextlib.redirect_stdout(printed):
        link_files.main(["--host", "todo.example.org", "--out", str(out), *args])
    return out, printed.getvalue()


class LinkFiles(unittest.TestCase):
    def test_both_files_name_the_apps_and_only_the_invitation_path(self):
        out, printed = run(
            "--android-package", "dev.familytodo.family_todo", "--android-sha256", FINGERPRINT,
            "--apple-team", "ABCDE12345", "--apple-bundle", "org.example.todo",
        )  # fmt: skip
        android = json.loads((out / "assetlinks.json").read_text())
        self.assertEqual(android[0]["target"]["package_name"], "dev.familytodo.family_todo")
        self.assertEqual(android[0]["target"]["sha256_cert_fingerprints"], [FINGERPRINT])
        apple = json.loads((out / "apple-app-site-association").read_text())
        detail = apple["applinks"]["details"][0]
        self.assertEqual(detail["appIDs"], ["ABCDE12345.org.example.todo"])
        self.assertEqual(detail["components"], [{"/": "/i/*"}])
        self.assertIn("LINK_HOST=todo.example.org", printed)
        self.assertIn("applinks:todo.example.org", printed)

    def test_one_platform_alone(self):
        out, _ = run("--apple-team", "ABCDE12345", "--apple-bundle", "org.example.todo")
        self.assertFalse((out / "assetlinks.json").exists())
        self.assertTrue((out / "apple-app-site-association").exists())

    def test_refusals(self):
        for args in (
            [],
            ["--android-package", "a.b"],
            ["--android-package", "a.b", "--android-sha256", "not a fingerprint"],
            ["--apple-team", "short", "--apple-bundle", "a.b"],
        ):
            with self.assertRaises(SystemExit, msg=args):
                run(*args)
        with self.assertRaises(SystemExit):
            link_files.main(["--host", "https://todo.example.org/", "--out", tempfile.mkdtemp(), "--apple-team", "ABCDE12345", "--apple-bundle", "a.b"])


if __name__ == "__main__":
    unittest.main()
