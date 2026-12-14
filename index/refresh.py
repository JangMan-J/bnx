#!/usr/bin/env python3
"""Refresh only reviewed publisher repos. Never execute or extract a release."""
import hashlib
import json
import os
import re
import subprocess
import stat
import tarfile
import tempfile
import zipfile
from concurrent.futures import ThreadPoolExecutor
from functools import lru_cache
from pathlib import Path
from urllib.request import Request, urlopen

HERE = Path(__file__).resolve().parent
INDEX = HERE / "links.json"
MAX_BYTES = 256 << 20


def fetch(url, limit=8 << 20):
    with urlopen(Request(url, headers={"User-Agent": "bnx-index/1"}), timeout=45) as resp:
        data = resp.read(limit + 1)
    if len(data) > limit:
        raise ValueError(f"oversized response from {url}")
    return data


def published(crate, version):
    prefix = (str(len(crate)) if len(crate) < 3 else
              f"3/{crate[0]}" if len(crate) == 3 else f"{crate[:2]}/{crate[2:4]}")
    lines = fetch(f"https://index.crates.io/{prefix}/{crate}".lower()).splitlines()
    return any(v["vers"] == version and not v["yanked"] for v in map(json.loads, lines))


def github(path):
    # Keep Actions credentials out of asset and checksum downloads.
    if os.getenv("GH_TOKEN"):
        return json.loads(subprocess.check_output(["gh", "api", path], timeout=60))
    return json.loads(fetch("https://api.github.com/" + path))


def release(repo):
    root = f"repos/{repo}/releases"
    rel = github(root + "/latest")
    tag = rel["tag_name"]
    if rel["draft"] or rel["prerelease"] or not re.fullmatch(r"v?\d+\.\d+\.\d+", tag):
        raise ValueError(f"{repo}: expected stable version tag, got {tag}")
    assets = rel["assets"]
    if len(assets) >= 100:
        assets = []
        page = 1
        while True:
            if page > 10:
                raise ValueError(f"{repo}: too many release assets")
            part = github(f"{root}/{rel['id']}/assets?per_page=100&page={page}")
            assets.extend(part)
            if len(part) < 100:
                break
            page += 1
    return tag, {a["name"]: a for a in assets if a["state"] == "uploaded"}


def candidates(prefix, tag, assets):
    # Require an explicit platform and an exact package prefix, even in workspaces.
    version = re.escape(tag.removeprefix("v"))
    pattern = re.compile(re.escape(prefix + "-") + rf"(?:v?{version}-)?"
                         + r"([a-z0-9_]+-(?:unknown-linux-[a-z0-9]+|apple-darwin|pc-windows-[a-z0-9]+"
                         + r"|unknown-(?:freebsd|netbsd|openbsd|illumos)))\.(tar\.gz|zip)")
    targets = {}
    for name in sorted(assets):
        if match := pattern.fullmatch(name):
            target = match[1]
            if target in targets:
                raise ValueError(f"ambiguous archives for {target}")
            targets[target] = name
    if not targets:
        raise ValueError(f"{prefix}: no supported archives for {tag}")
    return targets


@lru_cache(maxsize=64)
def sums(url):
    return fetch(url, 4 << 20).decode().splitlines()


def expected_hash(name, assets):
    hashes = set()
    digest = assets[name].get("digest") or ""
    if digest.startswith("sha256:"):
        hashes.add(digest[7:].lower())
    for key in (name + ".sha256", name + ".sha256sum", "SHA256SUMS", "SHA256SUMS.txt", "checksums.txt"):
        if key not in assets:
            continue
        matched = False
        for line in sums(assets[key]["browser_download_url"]):
            parts = line.split(maxsplit=1)
            if not parts or not re.fullmatch("[0-9a-fA-F]{64}", parts[0]):
                continue
            if len(parts) == 1:
                if not key.startswith(name + "."):
                    continue
            else:
                filename = parts[1].removeprefix("*").removeprefix("./")
                if key.startswith(name + "."):
                    filename = filename.rsplit("/", 1)[-1]
                if filename != name:
                    continue
            hashes.add(parts[0].lower())
            matched = True
        if not matched and key.startswith(name + "."):
            raise ValueError(f"invalid checksum file: {key}")
    if len(hashes) != 1 or not re.fullmatch("[a-f0-9]{64}", next(iter(hashes))):
        raise ValueError(f"{name}: missing or conflicting SHA-256")
    return hashes.pop()


def inspect_archive(data, name, bins, target):
    windows = "-windows-" in target
    expected = {b + (".exe" if windows else ""): b for b in bins}
    paths = {}
    is_zip = name.endswith(".zip")
    with tempfile.TemporaryFile() as f:
        f.write(data)
        f.seek(0)
        archive = zipfile.ZipFile(f) if is_zip else tarfile.open(fileobj=f, mode="r|gz")
        with archive:
            total = 0
            for member in archive.infolist() if is_zip else archive:
                if is_zip:
                    if member.is_dir() or stat.S_ISLNK(member.external_attr >> 16):
                        continue
                    path = member.filename
                    total += member.file_size
                else:
                    if not member.isfile():
                        continue
                    path = member.name
                    total += member.size
                if total > 1 << 30:
                    raise ValueError(f"{name}: uncompressed size too large")
                binary = expected.get(path.split("/")[-1])
                if not binary:
                    continue
                if binary in paths or path.startswith("/") or ".." in path.split("/") or "\\" in path:
                    raise ValueError(f"{name}: ambiguous or unsafe member {path}")
                with (archive.open(member) if is_zip else archive.extractfile(member)) as stream:
                    magic = stream.read(4)
                valid = (magic.startswith(b"MZ") if windows else
                         magic in (b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe") if target.endswith("darwin")
                         else magic == b"\x7fELF")
                if not valid:
                    raise ValueError(f"{name}: invalid binary header for {path}")
                paths[binary] = path
    if set(paths) != set(bins):
        raise ValueError(f"{name}: missing binaries {set(bins) - paths.keys()}")
    return paths


def refresh(crate, spec, old, *, listing=None, workers=4):
    tag, assets = listing or release(spec["repo"])
    targets = candidates(spec.get("prefix", crate), tag, assets)
    version = tag.removeprefix("v")
    if not published(crate, version):
        raise ValueError(f"{crate}@{version}: not published or yanked; keeping previous index")
    if not spec["bins"] or any(not re.fullmatch(r"[A-Za-z0-9_-]+", b) for b in spec["bins"]):
        raise ValueError(f"{crate}: invalid curated binary names")
    previous = old.get("targets", {}) if version == old.get("version") else {}
    if previous.keys() - targets.keys():
        raise ValueError(f"{crate}: previously pinned target disappeared")
    if old and tuple(map(int, version.split("."))) < tuple(map(int, old["version"].split("."))):
        raise ValueError(f"{crate}: refusing version rollback")

    def check(target):
        name = targets[target]
        url = assets[name]["browser_download_url"]
        if url.lower() != f"https://github.com/{spec['repo']}/releases/download/{tag}/{name}".lower():
            raise ValueError(f"unexpected asset URL {url}")
        digest = expected_hash(name, assets)
        prior = previous.get(target)
        if prior and prior["sha256"] != digest:
            raise ValueError(f"{url}: checksum changed for pinned version")
        if prior and prior["url"] == url and set(prior["bins"]) == set(spec["bins"]):
            return prior
        data = fetch(url, MAX_BYTES)
        if hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f"{url}: SHA-256 mismatch")
        paths = inspect_archive(data, name, spec["bins"], target)
        return {"url": url, "sha256": digest, "bins": paths}

    with ThreadPoolExecutor(max_workers=workers) as pool:
        checked = dict(zip(targets, pool.map(check, targets)))
    print(f"{crate} {version}: {len(checked)} archives", flush=True)
    return {"version": version, "targets": checked}


def main():
    crates = json.loads((HERE / "crates.json").read_text())
    old = json.loads(INDEX.read_text()) if INDEX.exists() else {}
    result = {k: refresh(k, spec, old.get(k, {})) for k, spec in sorted(crates.items())}
    # No partial snapshot when a release or checksum lookup fails.
    INDEX.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
