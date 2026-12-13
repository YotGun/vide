"""Collect version-checked Homebrew sources for the macOS release."""
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.parse import urlparse


def collect(formula):
    name = formula["name"]
    version = formula["versions"]["stable"]
    if version not in {i["version"].split("_")[0] for i in formula["installed"]}:
        raise ValueError(f"{name}: installed version differs from Homebrew stable {version}")
    source = formula["urls"]["stable"]
    url = source["url"]
    if url.endswith(".git"):
        # x264 is pinned to a commit. The repository URL serves an HTML page.
        rev = source["revision"]
        if not rev:
            raise ValueError(f"{name}: missing Git revision")
        with tempfile.TemporaryDirectory() as repo:
            git = ["git", "-C", repo]
            subprocess.run(git + ["init", "-q"], check=True)
            subprocess.run(git + ["fetch", "-q", "--depth=1", url, rev], check=True)
            subprocess.run(git + ["archive", "--prefix=" + name + "-" + rev + "/",
                                  "-o", out / f"{name}-{rev}.tar.gz", rev], check=True)
        return

    # Different formulae (e.g. vulkan-headers and vulkan-loader) can share a basename.
    filename = name + "-" + Path(urlparse(url).path).name
    cached = cache / filename
    checksum = source["checksum"]
    if not cached.exists() or hashlib.sha256(cached.read_bytes()).hexdigest() != checksum:
        subprocess.run(["curl", "-fsSL", "--retry", "3", "-o", cached, url], check=True)
        if hashlib.sha256(cached.read_bytes()).hexdigest() != checksum:
            raise ValueError(f"{name}: checksum mismatch for {url}")
    shutil.copyfile(cached, out / filename)


if __name__ == "__main__":
    out, cache = map(Path, sys.argv[1:])
    cache.mkdir(parents=True, exist_ok=True)
    deps = subprocess.check_output(
        ["brew", "deps", "--installed", "--union", "mpv", "ffmpeg"], text=True
    ).split()
    info = subprocess.check_output(["brew", "info", "--json=v2", "mpv", "ffmpeg", *deps])
    with ThreadPoolExecutor(max_workers=5) as pool:
        list(pool.map(collect, json.loads(info)["formulae"]))
