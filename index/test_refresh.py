"""Offline checks for publisher naming, hashes and archive contents."""
import io
import tarfile
import unittest
import zipfile
from unittest.mock import patch

from refresh import candidates, expected_hash, inspect_archive


class IndexTests(unittest.TestCase):
    def test_reject_siblings_and_non_archives(self):
        archive = "ripgrep-16.0.0-x86_64-unknown-linux-gnu.tar.gz"
        files = [archive, archive + ".sha256", "ripgrep-16.0.0-source.tar.gz",
                 "ripgrep-16.0.0-debug-x86_64-unknown-linux-gnu.tar.gz"]
        self.assertEqual(candidates("ripgrep", "16.0.0", files),
                         {"x86_64-unknown-linux-gnu": archive})
        with self.assertRaises(ValueError):
            candidates("ls", "0.13.0", ["coreutils-0.13.0-x86_64-unknown-linux-gnu.tar.gz"])

    def test_published_checksums(self):
        name = "asset.tar.gz"
        sha = "ab" * 32
        for side, line in [(".sha256", sha), (".sha256", sha + "  " + name),
                           (".sha256sum", sha + "  gh-release/" + name),
                           ("SHA256SUMS", sha + " *" + name)]:
            key = name + side if side.startswith(".") else side
            assets = {name: {}, key: {"browser_download_url": "unused"}}
            with patch("refresh.sums", return_value=[line]):
                self.assertEqual(expected_hash(name, assets), sha)
                assets[name]["digest"] = "sha256:" + "cd" * 32
                with self.assertRaises(ValueError):
                    expected_hash(name, assets)

    def test_nested_archive_member(self):
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w:gz") as tar:
            info = tarfile.TarInfo("ripgrep-16.0.0/rg")
            info.size = 4
            tar.addfile(info, io.BytesIO(b"\x7fELF"))
        def inspect(bins):
            return inspect_archive(buf.getvalue(), "rg.tar.gz", bins, "x86_64-unknown-linux-gnu")
        self.assertEqual(inspect(["rg"]), {"rg": "ripgrep-16.0.0/rg"})
        with self.assertRaises(ValueError):
            inspect(["rg", "sibling"])

    def test_ambiguous_zip(self):
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w") as z:
            z.writestr("bin/fd.exe", b"MZ00")
            z.writestr("other/fd.exe", b"MZ00")
        with self.assertRaises(ValueError):
            inspect_archive(buf.getvalue(), "fd.zip", ["fd"], "x86_64-pc-windows-msvc")
