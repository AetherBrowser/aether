# Copyright 2026 The Servo Project Developers. See the COPYRIGHT
# file at the top-level directory of this distribution.
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

"""Installs pdf.js, which the PDF viewer of Aether loads from `resources/resource_protocol/pdfjs`.

`third_party/pdfjs/package-lock.json` sets the version and the hash. Dependabot updates it."""

import base64
import json
import os
import tarfile

from servo import util

# The parts of the npm package that the viewer loads.
FILES = ("LICENSE", "build/pdf.min.mjs", "build/pdf.worker.min.mjs")
DIRECTORIES = ("cmaps/", "iccs/", "standard_fonts/", "wasm/")


def is_needed(name: str) -> bool:
    # QuickJS runs the scripts of PDF forms, which the viewer does not support.
    return name in FILES or (name.startswith(DIRECTORIES) and "quickjs" not in name.lower())


def ensure_pdfjs(topdir: str) -> None:
    with open(os.path.join(topdir, "third_party", "pdfjs", "package-lock.json")) as lock_file:
        package = json.load(lock_file)["packages"]["node_modules/pdfjs-dist"]
    version = package["version"]
    algorithm, _, digest = package["integrity"].partition("-")

    destination = os.path.join(topdir, "resources", "resource_protocol", "pdfjs")
    version_path = os.path.join(destination, "VERSION")
    if os.path.isfile(version_path):
        with open(version_path) as version_file:
            if version_file.read().strip() == version:
                return

    cache_dir = os.path.join(util.get_default_cache_dir(topdir), "pdfjs")
    os.makedirs(cache_dir, exist_ok=True)
    archive_path = os.path.join(cache_dir, f"pdfjs-dist-{version}.tgz")
    if not os.path.isfile(archive_path):
        util.download_file(f"pdf.js {version}", package["resolved"], archive_path)
    try:
        util.check_hash(archive_path, base64.b64decode(digest).hex(), algorithm)
    except SystemExit:
        os.remove(archive_path)
        raise

    if os.path.isdir(destination):
        util.delete(destination)
    with tarfile.open(archive_path) as archive:
        for member in archive.getmembers():
            name = member.name.removeprefix("package/")
            if not member.isfile() or ".." in name.split("/"):
                continue
            content = archive.extractfile(member)
            if content and is_needed(name):
                path = os.path.join(destination, name)
                os.makedirs(os.path.dirname(path), exist_ok=True)
                with open(path, "wb") as file:
                    file.write(content.read())
    with open(version_path, "w") as version_file:
        version_file.write(f"{version}\n")
    print(f"Installed pdf.js {version} in {destination}")
