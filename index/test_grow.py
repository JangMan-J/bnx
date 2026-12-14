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

    def test_publish_by_crate_and_executable(self):
        rows = [["owner/tools", {"watchexec-cli": ["watchexec"], "just": ["just"],
                                 "fastgrep": ["grep"], "uu_grep": ["grep"]}]]
        state = {"pending": {}}
        target = "x86_64-unknown-linux-gnu"
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "links"
            for crate, bins in rows[0][1].items():
                name = bins[0]
                spec = {"repo": "Owner/tools", "bins": bins, "prefix": name}
                url = f"https://github.com/Owner/tools/releases/download/v1.0.0/{name}-{target}.tar.gz"
                archive = {"url": url, "sha256": "ab" * 32, "bins": {name: f"bin/{name}"}}
                pin = {"version": "1.0.0", "targets": {target: archive}}
                state["pending"][crate] = [spec, pin]
            grow.publish(rows, state, path)
            self.assertTrue((path / "25.json").is_file())
            data = json.loads((path / "25.json").read_text())
            self.assertEqual(data["watchexec-cli"], state["pending"]["watchexec-cli"][1])
            self.assertIn("just", json.loads((path / "b2.json").read_text()))
            self.assertEqual(json.loads((path / "7f.json").read_text())["watchexec-cli"],
                             data["watchexec-cli"])
            providers = json.loads((path / "fa.json").read_text())
            self.assertEqual(set(providers), {"fastgrep", "uu_grep"})
            archive["sha256"] = "bad"
            with self.assertRaises(ValueError):
                grow.publish(rows, state, path)

    def test_handoff(self):
        rows = [["a/b", {"fd-find": ["fd"]}], ["c/d", {"rg": ["rg"]}]]
        state = {"cursor": 1, "pending": {"fd-find": [{}, {}], "rg": [{}, {}]}}
        self.assertFalse(grow.ready(state, len(rows)))
        state["cursor"] = 2
        self.assertTrue(grow.ready(state, len(rows)))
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
