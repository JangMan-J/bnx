#!/usr/bin/env python3
"""Build a ranked repo queue locally; resume it here or in GitHub Actions."""
import argparse
import json
import re
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import discover
import refresh

REPO = re.compile(r"[A-Za-z0-9_-]+/(?=[A-Za-z0-9_.-]*[A-Za-z0-9_])[A-Za-z0-9_.-]+")
STABLE = re.compile(r"v?[0-9]+\.[0-9]+\.[0-9]+")
URL = re.compile(r"https://github\.com/([^/]+/[^/]+)/releases/download/([^/]+)/([^/]+)")
BATCH = 50


def leads(snapshot, harvest):
    """Only URL evidence, not the old scanner's crate, target or trust labels."""
    result = {}
    for path in ([snapshot] if snapshot else []) + harvest:
        with path.open() as f:
            for line in f:
                row = json.loads(line)
                url = row if isinstance(row, str) else row["url"]
                if m := URL.fullmatch(url):
                    repo, tag, name = m.groups()
                    repo = repo.lower()
                    if repo in ("cargo-bins/cargo-quickinstall", "cargo-prebuilt/index"):
                        continue
                    if STABLE.fullmatch(tag) and name.endswith((".tar.gz", ".zip")):
                        result.setdefault(repo, {}).setdefault(tag, set()).add(name)
    return result


def match(crate, bins, tag, assets):
    return next((alias for alias in [crate, *bins] if discover.has_archive(alias, tag, assets)), None)


def seed(args):
    evidence = leads(args.snapshot, args.harvest)
    specs = discover.propose(discover.scan(args.dump, ranked=True), set(), None)
    # Insertion order gives the most-downloaded crate in each repo precedence.
    repos = {}
    hot = set()
    for crate, spec in specs.items():
        repo, bins = spec["repo"].lower(), spec["bins"]
        if not REPO.fullmatch(repo) or not re.fullmatch(r"[A-Za-z0-9_-]+", crate):
            continue
        repos.setdefault(repo, {})[crate] = bins
        if any(match(crate, bins, tag, files) for tag, files in evidence.get(repo, {}).items()):
            hot.add(repo)
    order = sorted(repos, key=lambda repo: (repo not in hot, repo not in evidence))
    with args.catalog.open("x") as f:
        for repo in order:
            print(json.dumps([repo, repos[repo]], separators=(",", ":")), file=f)
    print(f"{len(specs)} crates, {len(repos)} public repo candidates, {len(hot)} with archive leads")


def save(path, data):
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, indent=2) + "\n")
    tmp.replace(path)


def ready(state, total, stale=False):
    # One writer: CI takes over when the local sweep publishes its final cursor.
    return state["cursor"] >= total or bool(state.get("passes")) or bool(state.get("ci")) or stale


def selection(state, rows, policy, count):
    # At most one new crate per workspace, in catalog order.
    chosen = []
    for _, crates in rows:
        for crate in crates:
            if crate not in policy and crate in state["pending"]:
                chosen.append(crate)
                break
        if len(chosen) >= count:
            break
    return chosen


def propose(state, rows, count):
    """Recheck pending pins, plus a rotating slice of the existing index."""
    crates = refresh.HERE / "crates.json"
    policy = json.loads(crates.read_text())
    pins = json.loads(refresh.INDEX.read_text())
    curated = sorted(policy)
    offset = int(time.time() // 3600) * 12 % max(1, len(curated))
    due = (curated[offset:] + curated[:offset])[:12]
    additions = selection(state, rows, policy, count)
    work = {c: (policy[c], pins[c]) for c in due}
    work.update({c: state["pending"][c] for c in additions})
    repos = list(dict.fromkeys(spec["repo"] for spec, _ in work.values()))
    releases = {}
    for i in range(0, len(repos), BATCH):
        chunk = repos[i:i + BATCH]
        releases.update(zip(chunk, batch(chunk), strict=True))
    for crate, (spec, prior) in work.items():
        try:
            repo = spec["repo"]
            listing = stable(repo, releases[repo])
            if not listing:
                raise ValueError("no supported latest release")
            checked = refresh.refresh(crate, spec, prior, listing=listing, workers=2)
        except Exception as exc:
            print(f"holding {crate}: {str(exc)[:200]!r}", flush=True)
            continue
        policy[crate], pins[crate] = spec, checked
    lines = [f"  {json.dumps(c)}: {json.dumps(policy[c])}" for c in sorted(policy)]
    crates.write_text("{\n" + ",\n".join(lines) + "\n}\n")
    refresh.INDEX.write_text(json.dumps(pins, sort_keys=True, indent=2) + "\n")


def completed(state, repo, verified, error):
    state["pending"].update(verified)
    errors = state.setdefault("errors", {})
    if error:
        errors[repo] = error[:200]
    else:
        errors.pop(repo, None)
    state["cursor"] += 1


def listings(repos):
    fields = []
    for i, repo in enumerate(repos):
        if not REPO.fullmatch(repo):
            raise ValueError("invalid queue repository")
        owner, name = repo.split("/")
        fields.append(f'r{i}:repository(owner:"{owner}",name:"{name}")' + """
          {isPrivate latestRelease{tagName isDraft isPrerelease releaseAssets(first:100){
             totalCount nodes{name browser_download_url:downloadUrl digest size}}}}""")
    query = "query {rateLimit {remaining resetAt cost} " + " ".join(fields) + "}"
    reply = subprocess.run(["gh", "api", "graphql", "-f", "query=" + query],
                           capture_output=True, timeout=90)
    # NOT_FOUND is normal for stale repo names; gh exits 1 even with useful data.
    if not reply.stdout:
        raise RuntimeError(reply.stderr.decode()[:300])
    body = json.loads(reply.stdout)
    if any(e.get("type") != "NOT_FOUND" for e in body.get("errors", [])) or not body.get("data"):
        raise RuntimeError(str(body.get("errors", "GraphQL request failed"))[:300])
    data = body["data"]
    quota = data["rateLimit"]
    print(f"GraphQL: {quota}", flush=True)
    if quota["remaining"] < 100:
        raise RuntimeError("quota reserve reached; reset " + quota["resetAt"])
    return [data[f"r{i}"] for i in range(len(repos))]


def stable(repo, info):
    if not info or info["isPrivate"] or not (rel := info["latestRelease"]):
        return None
    tag = rel["tagName"]
    if rel["isDraft"] or rel["isPrerelease"] or not STABLE.fullmatch(tag):
        return None
    page = rel["releaseAssets"]
    assets = {a["name"]: a for a in page["nodes"]}
    if len(assets) != page["totalCount"]:
        return refresh.release(repo)
    return tag, assets


def check(row, info, policy, pending):
    repo, crates = row
    found, errors = {}, []
    listing = stable(repo, info)
    if not listing:
        return found, None
    tag, assets = listing
    for crate, bins in crates.items():
        if crate in policy:
            continue
        prefix = match(crate, bins, tag, assets)
        if not prefix:
            continue
        # Do not infer an alias if siblings claim the same executable.
        if prefix != crate and any(prefix == c or prefix in names for c, names in crates.items() if c != crate):
            continue
        spec = {"repo": repo, "bins": bins}
        if prefix != crate:
            spec["prefix"] = prefix
        try:
            prior = pending[crate][1] if crate in pending else {}
            pin = refresh.refresh(crate, spec, prior, listing=(tag, assets), workers=2)
            first = next(iter(pin["targets"].values()))
            spec["repo"] = URL.fullmatch(first["url"])[1]
            found[crate] = [spec, pin]
        except Exception as exc:
            errors.append(f"{crate}: {exc}")
    return found, "; ".join(errors)


def batch(repos):
    """Retry transient API failures without treating them as negative evidence."""
    try:
        return listings(repos)
    except (RuntimeError, KeyError, ValueError, subprocess.TimeoutExpired) as exc:
        if len(repos) <= 5 or "quota" in str(exc).lower() or "rate limit" in str(exc).lower():
            raise
        time.sleep(5)
        half = len(repos) // 2
        return batch(repos[:half]) + batch(repos[half:])


def scan(rows, state, path, count, workers, seconds):
    policy = json.loads((refresh.HERE / "crates.json").read_text())
    for name in policy:
        state["pending"].pop(name, None)
    start = state["cursor"]
    stop = min(len(rows), start + count)
    deadline = time.monotonic() + seconds
    with ThreadPoolExecutor(max_workers=workers) as pool:
        for i in range(start, stop, BATCH):
            if time.monotonic() >= deadline:
                break
            chunk = rows[i:min(stop, i + BATCH)]
            infos = batch([repo for repo, _ in chunk])
            jobs = [pool.submit(check, row, info, policy, state["pending"])
                    for row, info in zip(chunk, infos, strict=True)]
            for (repo, _), job in zip(chunk, jobs, strict=True):
                try:
                    verified, error = job.result()
                except Exception as exc:
                    verified, error = {}, str(exc)
                if error:
                    print(f"skip {repo}: {error[:200]!r}", flush=True)
                completed(state, repo, verified, error)
                if verified and state["cursor"] % 10 == 0:
                    save(path, state)
            save(path, state)
            print(f"{state['cursor']}/{len(rows)} repos, {len(state['pending'])} pending, "
                  f"{len(state['errors'])} exceptions", flush=True)
            if state["cursor"] < stop:
                time.sleep(2)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("catalog", type=Path)
    p.add_argument("--snapshot", type=Path)
    p.add_argument("--dump", type=Path)
    p.add_argument("--harvest", type=Path, nargs="+", default=[])
    mode = p.add_mutually_exclusive_group()
    mode.add_argument("--initial", action="store_true", help="stop after the first pass")
    mode.add_argument("--ci", action="store_true", help="wait for the local sweep, then rotate")
    mode.add_argument("--propose", action="store_true", help="prepare a review batch, without moving the cursor")
    p.add_argument("--limit", type=int, default=200)
    p.add_argument("--workers", type=int, choices=range(1, 5), default=1)
    p.add_argument("--seconds", type=int, default=600)
    p.add_argument("--stale", action="store_true", help="resume an abandoned first pass in CI")
    args = p.parse_args()
    if args.dump:
        seed(args)
    else:
        rows = list(map(json.loads, args.catalog.read_text().splitlines()))
        path = args.catalog.with_name("progress.json")
        state = json.loads(path.read_text()) if path.exists() else {"cursor": 0, "pending": {}}
        if args.propose:
            propose(state, rows, args.limit)
            raise SystemExit(0)
        if args.ci and not ready(state, len(rows), args.stale):
            print(f"Local initial fill: {state['cursor']}/{len(rows)}; {len(state['pending'])} pending")
            raise SystemExit(0)
        if args.ci and args.stale:
            state["ci"] = True
        if not args.initial and state["cursor"] >= len(rows):
            state["cursor"] = 0
            state["passes"] = state.get("passes", 0) + 1
        scan(rows, state, path, args.limit, args.workers, args.seconds)
