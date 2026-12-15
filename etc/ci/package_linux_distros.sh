#!/usr/bin/env bash

# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Build .deb and .rpm from the Linux tarball produced by `./mach package`.
set -o errexit
set -o nounset
set -o pipefail

ARCH="${1:?architecture (x86_64 or arm64)}"
TARBALL="${2:?path to servo-tech-demo.tar.gz}"
OUT_DIR="${3:?output directory}"

NFPM_VERSION="2.43.1"

case "${ARCH}" in
  x86_64)
    NFPM_ARCH="amd64"
    ;;
  arm64 | aarch64)
    NFPM_ARCH="arm64"
    ;;
  *)
    echo "Unsupported architecture: ${ARCH}" >&2
    exit 1
    ;;
esac

RAW_VERSION="${RELEASE_TAG:-0.0.0}"
VERSION="${RAW_VERSION#v}"
VERSION="${VERSION//-/.}"
if [[ ! "${VERSION}" =~ ^[0-9] ]]; then
  VERSION="0.0.0"
fi

RUNNER_ARCH="$(uname -m)"
case "${RUNNER_ARCH}" in
  x86_64) NFPM_ASSET_ARCH="x86_64" ;;
  aarch64 | arm64) NFPM_ASSET_ARCH="arm64" ;;
  *)
    echo "Unsupported runner architecture: ${RUNNER_ARCH}" >&2
    exit 1
    ;;
esac

WORKDIR="$(mktemp -d)"
trap 'rm -rf "${WORKDIR}"' EXIT

NFPM="${WORKDIR}/nfpm"
curl -fsSL \
  "https://github.com/goreleaser/nfpm/releases/download/v${NFPM_VERSION}/nfpm_${NFPM_VERSION}_Linux_${NFPM_ASSET_ARCH}.tar.gz" \
  | tar -xz -C "${WORKDIR}" nfpm
chmod +x "${NFPM}"

mkdir -p "${WORKDIR}/stage"
tar -xzf "${TARBALL}" -C "${WORKDIR}/stage"

if [[ ! -x "${WORKDIR}/stage/aether/aether" ]]; then
  echo "Expected ${TARBALL} to contain aether/aether" >&2
  exit 1
fi

cat > "${WORKDIR}/nfpm.yaml" <<EOF
name: aether
arch: ${NFPM_ARCH}
platform: linux
version: "${VERSION}"
section: web
priority: optional
maintainer: Aether Browser <https://github.com/AetherBrowser/aether>
description: |
  Aether web browser.
homepage: https://github.com/AetherBrowser/aether
license: MPL-2.0
contents:
  - src: ${WORKDIR}/stage/aether/aether
    dst: /opt/aether/aether
    file_info:
      mode: 0755
  - src: ${WORKDIR}/stage/aether/resources
    dst: /opt/aether/resources
  - src: /opt/aether/aether
    dst: /usr/bin/aether
    type: symlink
EOF

mkdir -p "${OUT_DIR}"
"${NFPM}" package --config "${WORKDIR}/nfpm.yaml" --packager deb --target "${WORKDIR}/"
"${NFPM}" package --config "${WORKDIR}/nfpm.yaml" --packager rpm --target "${WORKDIR}/"

mv "${WORKDIR}"/*.deb "${OUT_DIR}/aether.deb"
mv "${WORKDIR}"/*.rpm "${OUT_DIR}/aether.rpm"

echo "Packaged aether.deb and aether.rpm for ${ARCH} (nfpm arch ${NFPM_ARCH})"
