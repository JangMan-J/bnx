import json
import tempfile
import unittest
from pathlib import Path

import grow
from refresh import candidates


class BackfillTests(unittest.TestCase):
    def test_exact_names_and_versions(self):
        target = "aarch64-apple-darwin"
        for name in ("fd-1.2.3-", "fd-"):
            file = name + target + ".tar.gz"
            self.assertEqual(grow.match("fd-find", ["fd"], "v1.2.3", [file]), "fd")
            self.assertEqual(candidates("fd", "v1.2.3", [file]), {target: file})
        self.assertIsNone(grow.match("uu_ls", ["ls"], "v1.2.3", ["coreutils-" + target + ".zip"]))
        self.assertIsNone(grow.match("fd-find", ["fd"], "v1.2.3", ["fd-1.0.0-" + target + ".zip"]))

    def test_database_only_supplies_repo_and_filename(self):
        with tempfile.TemporaryDirectory() as d:
            file = Path(d) / "leads"
            url = "https://github.com/Sharkdp/fd/releases/download/v1.2.3/fd-v1.2.3-aarch64-apple-darwin.tar.gz"
            file.write_text("\n".join(map(json.dumps, [
                "github.com/sharkdp/fd", url, url, url.replace("github.com", "unrelated.org"),
                url.replace("Sharkdp/fd", "cargo-bins/cargo-quickinstall")])))
            leads = grow.leads(file, [])
            self.assertEqual(list(leads), ["sharkdp/fd"])
            self.assertEqual(len(leads["sharkdp/fd"]["v1.2.3"]), 1)

    def test_handoff_and_review(self):
        rows = [["a/b", {"fd-find": ["fd"]}], ["c/d", {"rg": ["rg"]}]]
        state = {"cursor": 1, "pending": {"fd-find": [{}, {}], "rg": [{}, {}]}}
        self.assertFalse(grow.ready(state, len(rows)))
        state["cursor"] = 2
        self.assertTrue(grow.ready(state, len(rows)))
        self.assertEqual(grow.selection(state, rows, {"fd-find": {}}, 1), ["rg"])
        state["passes"] = 1
        state["cursor"] = 0
        self.assertTrue(grow.ready(state, len(rows)))

    def test_no_false_move_after_failure(self):
        state = {"cursor": 0, "pending": {}}
        grow.completed(state, "a/b", {}, "failure")
        self.assertEqual(state["cursor"], 1)
        self.assertFalse(state["pending"])
        self.assertIn("a/b", state["errors"])
        row = [{"repo": "c/d", "bins": ["fd"]}, {"version": "1.2.3"}]
        grow.completed(state, "c/d", {"fd-find": row}, None)
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "state.json"
            grow.save(path, state)
            again = json.loads(path.read_text())
            self.assertEqual(again["cursor"], 2)
            self.assertEqual(again["pending"]["fd-find"], row)
