"""Check the Linux release's Rust attribution index against the locked build."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[1]
NOTICE = ROOT / "crates/app/assets/passkey-notices.txt"
TARGET = "x86_64-unknown-linux-gnu"


def packages(folder, executable):
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--offline", "--locked", "--format-version", "1",
        "--filter-platform", TARGET,
    ], cwd=folder))
    by_id = {pkg["id"]: pkg for pkg in metadata["packages"]}
    dependencies = {node["id"]: node["deps"] for node in metadata["resolve"]["nodes"]}
    lock = tomllib.loads((folder / "Cargo.lock").read_text())
    sums = {(p["name"], p["version"], p["source"]): p["checksum"]
            for p in lock["package"] if "checksum" in p}
    [start] = [i for i, pkg in by_id.items() if not pkg["source"] and pkg["name"] == executable]
    seen, queue = set(), [start]
    while queue:
        key = queue.pop()
        if key in seen:
            continue
        seen.add(key)
        pkg = by_id[key]
        if pkg["source"]:
            identity = (pkg["name"], pkg["version"], pkg["source"])
            if pkg["source"] != "registry+https://github.com/rust-lang/crates.io-index":
                raise ValueError(f"Review non-registry source for {pkg['name']}")
            yield (pkg["name"], pkg["version"]), (pkg["license"], sums[identity])
        for dep in dependencies[key]:
            if any(edge["kind"] is None for edge in dep["dep_kinds"]):
                queue.append(dep["pkg"])


def check(archives=None, *, edition=None):
    header, documents = NOTICE.read_text().split("\nNotice texts\n")
    sources, index = header.split("Package index | name version | license | notice numbers | source SHA-256\n")
    texts = re.split(r"(?m)^--- Notice (\d+) ---\n", documents)
    found = dict(zip(texts[1::2], texts[2::2]))
    if len(found) * 2 != len(texts) - 1 or any(not text.strip() for text in found.values()):
        raise ValueError("Duplicate or empty notice")
    listed, used = {}, set()
    for row in index.splitlines():
        if not row or row.startswith("  Upstream authors: "):
            continue
        ident, license_id, refs, checksum = row.split(" | ")
        name, version = ident.split()
        if (name, version) in listed:
            raise ValueError(f"Duplicate package: {ident}")
        listed[name, version] = (license_id, checksum)
        numbers = refs.split(",")
        used.update(numbers)
        if license_id == "MPL-2.0":
            url = f"https://static.crates.io/crates/{name}/{name}-{version}.crate"
            if f"{ident}\n{url}\nSHA-256: {checksum}\n" not in sources or not any(
                "Mozilla Public License Version 2.0" in found[n] for n in numbers
            ):
                raise ValueError(f"Review source availability for {ident}")
    if used != found.keys():
        raise ValueError("Missing or unreferenced notice")
    builds = {"core": (ROOT, "openemployee")}
    if edition != "core" and (ROOT / "enterprise/Cargo.toml").is_file():
        builds["enterprise"] = (ROOT / "enterprise", "openemployee-enterprise")
    if edition is not None and edition not in builds:
        raise ValueError(f"Missing or unsupported build: {edition}")
    for folder, executable in ([builds[edition]] if edition is not None else builds.values()):
        expected = dict(packages(folder, executable))
        changed = sorted(k for k in expected.keys() | listed.keys() if expected.get(k) != listed.get(k))
        if changed:
            raise ValueError(f"Review {executable} notices for {changed}")
        print(f"{executable}: {len(expected)} locked dependencies; {len(found)} notices.")
    if archives is not None:
        for (name, version), (_, checksum) in listed.items():
            path = archives / f"{name}-{version}.crate"
            if path.is_symlink() or not path.is_file():
                raise ValueError(f"Missing or linked source archive: {path.name}")
            with path.open("rb") as source:
                if hashlib.file_digest(source, "sha256").hexdigest() != checksum:
                    raise ValueError(f"Source archive does not match Cargo.lock: {path.name}")
        print(f"{len(listed)} source archives match the locked checksums.")
    return listed


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archives", type=Path,
                        help="Also verify each .crate in this flat source directory, without downloading anything.")
    parser.add_argument("--edition", choices=("core", "enterprise"),
                        help="Check one CI workspace. By default verify all editions in this checkout.")
    args = parser.parse_args()
    check(args.archives, edition=args.edition)
