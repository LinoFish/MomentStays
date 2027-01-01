#!/usr/bin/env python3
"""Validate release packages and attach them to a tag's GitHub Release draft."""

import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys
import tomllib


def command(*args):
    return subprocess.check_output(args, text=True).strip()


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def package_names(version):
    return {
        "packages-macos-arm64": [
            f"MomentStays-{version}-macos-arm64.dmg",
            f"MomentStays-{version}-macos-arm64.zip",
        ],
        "packages-macos-x86_64": [
            f"MomentStays-{version}-macos-x86_64.dmg",
            f"MomentStays-{version}-macos-x86_64.zip",
        ],
        "packages-linux-x86_64": [f"MomentStays-{version}-linux-x86_64.flatpak"],
        "packages-linux-aarch64": [f"MomentStays-{version}-linux-aarch64.flatpak"],
        "packages-appimage-x86_64": [f"MomentStays-{version}-linux-x86_64.AppImage"],
        "packages-appimage-aarch64": [f"MomentStays-{version}-linux-aarch64.AppImage"],
    }


def validate_version():
    with Path("apple/macos/packaging/Info.plist").open("rb") as file:
        mac = plistlib.load(file)
    with Path("linux/Cargo.toml").open("rb") as file:
        linux = tomllib.load(file)["package"]
    version = mac["CFBundleShortVersionString"]
    require(re.fullmatch(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)", version),
            f"Invalid product version {version!r}")
    require(version == linux["version"], "macOS and Linux product versions differ")
    if os.environ["GITHUB_EVENT_NAME"] == "push":
        require(os.environ["GITHUB_REF"] == f"refs/tags/v{version}",
                f"The release tag must be v{version}")
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as output:
        print(f"product={version}", file=output)


def digest(path):
    require(path.is_file() and not path.is_symlink() and path.stat().st_size > 0,
            f"Missing or empty release asset: {path}")
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def checksums(paths):
    return "".join(f"{digest(path)}  {path.name}\n" for path in sorted(paths))


def collect(source, destination, version):
    groups = package_names(version)
    expected = {source / group / name for group, names in groups.items() for name in names}
    actual = {path for path in source.rglob("*") if not path.is_dir()}
    require(actual == expected, f"Unexpected package set. Missing: {expected - actual}; extra: {actual - expected}")
    require(len({path.name for path in expected}) == len(expected), "Duplicate asset names")
    for path in expected:
        digest(path)
    destination.mkdir()
    for path in expected:
        shutil.copyfile(path, destination / path.name)
    (destination / "SHA256SUMS.txt").write_text(checksums(destination.iterdir()), encoding="ascii")


def api(endpoint, *args):
    return json.loads(command("gh", "api", endpoint, *args))


def find_release(repo, tag):
    pages = api(f"{repo}/releases?per_page=100", "--paginate", "--slurp")
    matches = [release for page in pages for release in page if release["tag_name"] == tag]
    require(len(matches) <= 1, f"Multiple releases use {tag}. Resolve the duplicates before retrying.")
    return matches[0] if matches else None


def require_draft(release, tag):
    require(release["draft"] and release["tag_name"] == tag,
            f"Release {release['id']} is no longer a draft for {tag}")


def require_tag(ref, sha):
    # Check both lightweight and annotated tags against the commit built by Actions.
    lines = command("git", "ls-remote", "origin", ref, f"{ref}^{{}}").splitlines()
    refs = dict((name, commit) for commit, name in (line.split() for line in lines))
    require(refs.get(f"{ref}^{{}}", refs.get(ref)) == sha,
            f"{ref} no longer points at the built commit")


def attach(directory, version):
    tag = f"v{version}"
    ref = f"refs/tags/{tag}"
    require(os.environ["GITHUB_EVENT_NAME"] == "push" and os.environ["GITHUB_REF"] == ref,
            "Only a version tag push can write a draft")
    names = {name for group in package_names(version).values() for name in group}
    sums = directory / "SHA256SUMS.txt"
    files = [directory / name for name in sorted(names)]
    require({path.name for path in directory.iterdir()} == names | {sums.name},
            "Unexpected set of release assets")
    require(sums.read_text(encoding="ascii") == checksums(files), "Release checksums do not match")
    files.append(sums)

    sha = command("git", "rev-parse", "HEAD")
    require_tag(ref, sha)
    repository = os.environ["GITHUB_REPOSITORY"]
    repo = f"repos/{repository}"
    release = find_release(repo, tag)
    if release is None:
        subprocess.run(
            ["gh", "release", "create", tag, "--repo", repository, "--verify-tag",
             "--draft", "--title", f"MomentStays {version}", "--notes", ""],
            check=True,
        )
        release = find_release(repo, tag)
    require(release is not None, f"Could not locate the draft for {tag}")
    require_draft(release, tag)
    endpoint = f"{repo}/releases/{release['id']}"
    pages = api(f"{endpoint}/assets?per_page=100", "--paginate", "--slurp")
    existing = {asset["name"]: asset for page in pages for asset in page}
    for path in files:
        if path.name in existing:
            asset = existing[path.name]
            require(asset["state"] == "uploaded" and asset["digest"] == f"sha256:{digest(path)}",
                    f"Conflicting draft attachment {path.name}. Resolve it before retrying.")

    for path in files:
        if path.name in existing:
            continue
        require_tag(ref, sha)
        draft = api(endpoint)
        require_draft(draft, tag)
        upload_url = draft["upload_url"].split("{", 1)[0]
        api(f"{upload_url}?name={path.name}", "--method", "POST",
            "--header", "Content-Type: application/octet-stream", "--input", str(path))
        print(f"Attached {path.name}")
    print(f"Draft ready for review: {release['html_url']}")


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["version"]:
            validate_version()
        case ["collect", source, destination]:
            collect(Path(source), Path(destination), os.environ["PRODUCT_VERSION"])
        case ["draft", directory]:
            attach(Path(directory), os.environ["PRODUCT_VERSION"])
        case _:
            raise SystemExit("Usage: draft_release.py version | collect SOURCE DESTINATION | draft DIRECTORY")
