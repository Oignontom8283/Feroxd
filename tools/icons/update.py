#!/usr/bin/env python3
"""Takes the file and folder icons of the explorer from Material Icon Theme (MIT licence, by Material Extensions).

    python3 tools/icons/update.py                 the latest version of the theme
    python3 tools/icons/update.py --version 5.40.0

Downloads the npm package of the theme, checks it against the checksum the npm registry gives, keeps the icons that the
theme gives to file extensions, file names and folder names, paints the folders yellow (their emblem takes the
colour the folder had), and writes:

    crates/feroxd/ui/icons/material.json.gz         the icons and the tables, served compressed by Feroxd
    crates/feroxd/ui/icons/LICENSE-material.txt     the licence of the theme, served beside them

Then build Feroxd and commit both files. Only the Python standard library is used.
"""

import argparse
import base64
import gzip
import hashlib
import io
import json
import re
import sys
import tarfile
import urllib.request
from pathlib import Path

REGISTRY = "https://registry.npmjs.org/material-icon-theme"
OUT = Path(__file__).resolve().parents[2] / "crates" / "feroxd" / "ui" / "icons"

# The colours of the folders: yellow, as most systems draw them; the open folder a little lighter.
FOLDER = "#f0b429"
FOLDER_OPEN = "#f7c948"


def fetch(url):
    request = urllib.request.Request(url, headers={"User-Agent": "feroxd-icons-update"})
    with urllib.request.urlopen(request, timeout=60) as response:
        return response.read()


def paint_folder(svg, open_):
    """The folder shape in yellow; its emblem ("motive") takes the strong colour the folder had."""
    colour = FOLDER_OPEN if open_ else FOLDER
    found = re.search(r'id="folder"[^>]*?fill="(#[0-9a-fA-F]{3,8})"|fill="(#[0-9a-fA-F]{3,8})"[^>]*?id="folder"', svg)
    if found is None:
        # the plain folders: one shape, no emblem
        return re.sub(r'fill="#[0-9a-fA-F]{3,8}"', f'fill="{colour}"', svg)
    original = found.group(1) or found.group(2)

    def element(match):
        tag = match.group(0)
        if 'id="folder"' in tag:
            return re.sub(r'fill="#[0-9a-fA-F]{3,8}"', f'fill="{colour}"', tag)
        if 'id="motive"' in tag:
            return re.sub(r'fill="#[0-9a-fA-F]{3,8}"', f'fill="{original}"', tag)
        return tag

    return re.sub(r"<[^>]+>", element, svg)


def clean(svg):
    """Smaller and safer: no comments, no XML header, no scripts or event attributes (there are none in the theme;
    this only makes sure)."""
    svg = re.sub(r"<\?xml[^>]*\?>|<!--.*?-->", "", svg, flags=re.S)
    if re.search(r"<script|\bon[a-z]+\s*=|javascript:|<foreignObject", svg, flags=re.I):
        raise SystemExit("an icon holds a script or an event attribute: refused")
    return re.sub(r">\s+<", "><", svg).strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--version", help="the version of the theme (default: the latest)")
    args = parser.parse_args()

    info = json.loads(fetch(f"{REGISTRY}/{args.version or 'latest'}"))
    version, dist = info["version"], info["dist"]
    if info.get("license") != "MIT":
        raise SystemExit(f"the licence of version {version} is {info.get('license')!r}, not MIT: stopped")
    package = fetch(dist["tarball"])
    algorithm, expected = dist["integrity"].split("-", 1)
    if algorithm != "sha512" or base64.b64encode(hashlib.sha512(package).digest()).decode() != expected:
        raise SystemExit("the downloaded package does not match the checksum of the registry: stopped")

    with tarfile.open(fileobj=io.BytesIO(package), mode="r:gz") as tar:
        def read(name):
            return tar.extractfile(f"package/{name}").read().decode("utf-8")

        manifest = json.loads(read("dist/material-icons.json"))
        licence = read("LICENSE")
        definitions = manifest["iconDefinitions"]
        folder_icons = set(manifest["folderNames"].values()) | set(manifest["folderNamesExpanded"].values())
        folder_icons |= {manifest["folder"], manifest["folderExpanded"]}
        file_icons = set(manifest["fileExtensions"].values()) | set(manifest["fileNames"].values()) | {manifest["file"]}
        icons = {}
        for name in sorted(file_icons | folder_icons):
            if name not in definitions:
                continue
            svg = clean(read("icons/" + Path(definitions[name]["iconPath"]).name))
            if name in folder_icons:
                svg = paint_folder(svg, open_=name.endswith("-open") or name == manifest["folderExpanded"])
            icons[name] = svg

    def keep(table):
        return {k: v for k, v in sorted(table.items()) if v in icons}

    bundle = {
        "version": version,
        "file": manifest["file"],
        "folder": manifest["folder"],
        "folderOpen": manifest["folderExpanded"],
        "extensions": keep(manifest["fileExtensions"]),
        "names": keep(manifest["fileNames"]),
        "folders": keep(manifest["folderNames"]),
        "foldersOpen": keep(manifest["folderNamesExpanded"]),
        "icons": icons,
    }
    data = json.dumps(bundle, separators=(",", ":"), sort_keys=True).encode("utf-8")
    OUT.mkdir(parents=True, exist_ok=True)
    buffer = io.BytesIO()
    with gzip.GzipFile(fileobj=buffer, mode="wb", compresslevel=9, mtime=0) as gz:  # mtime 0: same input, same file
        gz.write(data)
    (OUT / "material.json.gz").write_bytes(buffer.getvalue())
    (OUT / "LICENSE-material.txt").write_text(
        f"File and folder icons: Material Icon Theme {version}, by Material Extensions\n"
        "https://github.com/material-extensions/vscode-material-icon-theme\n"
        "Modified for Feroxd: folders painted yellow, their emblem in the colour the folder had; unused icons left out.\n\n"
        + licence,
        encoding="utf-8",
    )
    print(f"Material Icon Theme {version}: {len(icons)} icons, {len(data) // 1024} KiB "
          f"({len(buffer.getvalue()) // 1024} KiB compressed) written to {OUT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
