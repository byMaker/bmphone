#!/usr/bin/env bash
# Builds isolated production Linux release packages for bmphone inside dev or CI:
#   - bmphone_<ver>_amd64.deb             (Ubuntu / Debian / Mint / Pop!_OS)
#   - bmphone-<ver>-1.x86_64.rpm          (Fedora / RHEL / Rocky / openSUSE)
#   - bmphone-<ver>-1-x86_64.pkg.tar.zst  (Arch / Manjaro / EndeavourOS)
#   - bmphone-v<ver>-linux-x86_64.tar.gz  (Portable universal bundle)
#   - SHA256SUMS                          (Checksums for all release assets)
#
# Local target/release/bmphone (dev build with symbols) is never touched.

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_ROOT}"

for tool in cargo strip dpkg-deb rpmbuild bsdtar zstd tar sha256sum file; do
    if ! command -v "${tool}" >/dev/null 2>&1; then
        echo "error: required packaging tool '${tool}' is not installed" >&2
        exit 1
    fi
done

VERSION="$(grep -m1 '^version = "' "${REPO_ROOT}/Cargo.toml" | cut -d'"' -f2)"
if [[ -z "${VERSION}" ]]; then
    echo "error: failed to parse workspace version from Cargo.toml" >&2
    exit 1
fi

if [[ -n "${GITHUB_REF_NAME:-}" && "${GITHUB_REF_NAME}" == v* ]]; then
    if [[ "${GITHUB_REF_NAME}" != "v${VERSION}" ]]; then
        echo "error: git tag '${GITHUB_REF_NAME}' does not match Cargo.toml version 'v${VERSION}'" >&2
        exit 1
    fi
fi

ARCH_DEB="amd64"
ARCH_RPM="x86_64"
ARCH_PAC="x86_64"
DIST_BUILD_DIR="${REPO_ROOT}/target/dist-build"
OUT_DIR="${REPO_ROOT}/target/dist/v${VERSION}"

STAGE="$(mktemp -d)"
trap 'rm -rf "${STAGE}"' EXIT

echo "==> Building clean production binary bmphone v${VERSION} (BMPHONE_BUILD_MODE=prod)..."
BMPHONE_BUILD_MODE=prod \
CARGO_TARGET_DIR="${DIST_BUILD_DIR}" \
    cargo build --release --locked -p bmphone-app

cp "${DIST_BUILD_DIR}/release/bmphone" "${STAGE}/bmphone"
strip --strip-all "${STAGE}/bmphone"
chmod 0755 "${STAGE}/bmphone"

if ! file "${STAGE}/bmphone" | grep -q "stripped"; then
    echo "error: packaged binary is not stripped" >&2
    exit 1
fi
if "${STAGE}/bmphone" --help | grep -q -- "--aec-dump"; then
    echo "error: dev-only --aec-dump flag leaked into production binary" >&2
    exit 1
fi
VERSION_OUT="$("${STAGE}/bmphone" --version | head -n1)"
if [[ "${VERSION_OUT}" != "bmphone ${VERSION} "* ]]; then
    echo "error: unexpected --version output '${VERSION_OUT}' (expected prefix 'bmphone ${VERSION} ')" >&2
    exit 1
fi
echo "==> Verified stripped prod binary: ${VERSION_OUT} ($(du -sh "${STAGE}/bmphone" | awk '{print $1}'))"

mkdir -p "${STAGE}/share"
cat > "${STAGE}/share/bmphone.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Version=1.5
Name=bmphone
GenericName=SIP Softphone
Comment=Minimalist Linux desktop SIP & SRTP softphone
Exec=/usr/bin/bmphone %u
TryExec=/usr/bin/bmphone
Icon=bmphone
Terminal=false
Categories=Network;Telephony;AudioVideo;
StartupWMClass=bmphone
StartupNotify=true
MimeType=x-scheme-handler/sip;x-scheme-handler/sips;x-scheme-handler/tel;
EOF

# Canonical 128x128 Yaru squircle icon matching APP_ICON_SQUIRCLE_SVG in bmphone-platform/src/icon.rs.
cat > "${STAGE}/share/bmphone.svg" <<'EOF'
<svg width="128" height="128" viewBox="0 0 128 128" fill="none" xmlns="http://www.w3.org/2000/svg">
<g transform="translate(8 8) scale(0.875)">
<rect width="128" height="128" rx="20" fill="#252C2E"/>
<rect x="0.5" y="0.5" width="127" height="127" rx="19.5" stroke="#364043" stroke-opacity="0.7"/>
<circle cx="22" cy="43" r="7" fill="#E95420"/>
<circle cx="22" cy="64" r="7" fill="#E95420"/>
<circle cx="22" cy="85" r="7" fill="#E95420"/>
<circle cx="43" cy="85" r="7" fill="#E95420"/>
<circle cx="22" cy="106" r="7" fill="#E95420"/>
<circle cx="43" cy="106" r="7" fill="#E95420"/>
<circle cx="64" cy="64" r="7" fill="#62A0EA"/>
<circle cx="85" cy="64" r="7" fill="#62A0EA"/>
<circle cx="64" cy="85" r="7" fill="#62A0EA"/>
<circle cx="85" cy="85" r="7" fill="#62A0EA"/>
<circle cx="106" cy="85" r="7" fill="#62A0EA"/>
<circle cx="64" cy="106" r="7" fill="#62A0EA"/>
<circle cx="85" cy="106" r="7" fill="#62A0EA"/>
<circle cx="106" cy="106" r="7" fill="#62A0EA"/>
</g>
</svg>
EOF

rm -rf "${OUT_DIR}"
mkdir -p "${OUT_DIR}"

# ---------------------------------------------------------------------------
# 1. Debian / Ubuntu / Mint (.deb)
# ---------------------------------------------------------------------------
echo "==> Packaging .deb (${ARCH_DEB})..."
DEB_ROOT="${STAGE}/deb"
install -d -m 0755 \
    "${DEB_ROOT}/DEBIAN" \
    "${DEB_ROOT}/usr/bin" \
    "${DEB_ROOT}/usr/share/applications" \
    "${DEB_ROOT}/usr/share/icons/hicolor/scalable/apps" \
    "${DEB_ROOT}/usr/share/doc/bmphone"
install -m 0755 "${STAGE}/bmphone" "${DEB_ROOT}/usr/bin/bmphone"
install -m 0644 "${STAGE}/share/bmphone.desktop" "${DEB_ROOT}/usr/share/applications/bmphone.desktop"
install -m 0644 "${STAGE}/share/bmphone.svg" "${DEB_ROOT}/usr/share/icons/hicolor/scalable/apps/bmphone.svg"
install -m 0644 "${REPO_ROOT}/LICENSE" "${DEB_ROOT}/usr/share/doc/bmphone/copyright"
install -m 0644 "${REPO_ROOT}/NOTICE" "${DEB_ROOT}/usr/share/doc/bmphone/NOTICE"

INSTALLED_KB="$(du -sk "${DEB_ROOT}/usr" | awk '{print $1}')"
cat > "${DEB_ROOT}/DEBIAN/control" <<EOF
Package: bmphone
Version: ${VERSION}
Section: comm
Priority: optional
Architecture: ${ARCH_DEB}
Installed-Size: ${INSTALLED_KB}
Depends: libc6 (>= 2.35), libasound2 (>= 1.2) | libasound2t64 (>= 1.2), libdbus-1-3 (>= 1.12), libopus0 (>= 1.3)
Recommends: gnome-keyring | kwalletmanager | keepassxc, pipewire-pulse | pulseaudio
Maintainer: Sergei Z. (byMaker) <git@bymaker.com>
Homepage: https://github.com/byMaker/bmphone
Description: Minimalist Linux desktop SIP & SRTP softphone
 Written in safe Rust on top of bmsip with an Ubuntu GNOME (Libadwaita +
 Yaru) single-window UI, multi-account SIP lines, 48 kHz live audio with
 three selectable pure-Rust acoustic echo cancellation engines, WebRTC AGC2
 & noise suppression DSP, RFC 3842/6665 voicemail MWI, and OS Keyring secret
 storage.
EOF
chmod 0644 "${DEB_ROOT}/DEBIAN/control"
dpkg-deb --root-owner-group -Zxz --build "${DEB_ROOT}" "${OUT_DIR}/bmphone_${VERSION}_${ARCH_DEB}.deb"

# ---------------------------------------------------------------------------
# 2. Fedora / RHEL / openSUSE (.rpm)
# ---------------------------------------------------------------------------
echo "==> Packaging .rpm (${ARCH_RPM})..."
mkdir -p "${STAGE}/rpmbuild/"{BUILD,RPMS,SOURCES,SPECS,SRPMS}
RPM_SRC="${STAGE}/rpmbuild/SOURCES"
install -m 0755 "${STAGE}/bmphone" "${RPM_SRC}/bmphone"
install -m 0644 "${STAGE}/share/bmphone.desktop" "${RPM_SRC}/bmphone.desktop"
install -m 0644 "${STAGE}/share/bmphone.svg" "${RPM_SRC}/bmphone.svg"
install -m 0644 "${REPO_ROOT}/LICENSE" "${RPM_SRC}/LICENSE"
install -m 0644 "${REPO_ROOT}/NOTICE" "${RPM_SRC}/NOTICE"

cat > "${STAGE}/rpmbuild/SPECS/bmphone.spec" <<EOF
%global debug_package %{nil}
%global __os_install_post %{nil}
%define _build_id_links none
%define _binary_payload w6.xzdio
%define _rpmfilename %%{NAME}-%%{VERSION}-%%{RELEASE}.%%{ARCH}.rpm

Name:           bmphone
Version:        ${VERSION}
Release:        1
Summary:        Minimalist Linux desktop SIP & SRTP softphone
License:        AGPL-3.0-only
URL:            https://github.com/byMaker/bmphone
AutoReqProv:    no
Requires:       libc.so.6(GLIBC_2.35)(64bit)
Requires:       libasound.so.2()(64bit)
Requires:       libdbus-1.so.3()(64bit)
Requires:       libopus.so.0()(64bit)

%description
Minimalist Linux desktop SIP & SRTP softphone written in safe Rust on top of
bmsip with an Ubuntu GNOME single-window UI, multi-account SIP lines, 48 kHz
pure-Rust AEC3 + voice DSP, voicemail MWI, and OS Keyring secret storage.

%install
rm -rf %{buildroot}
install -d -m 0755 %{buildroot}/usr/bin
install -d -m 0755 %{buildroot}/usr/share/applications
install -d -m 0755 %{buildroot}/usr/share/icons/hicolor/scalable/apps
install -d -m 0755 %{buildroot}/usr/share/licenses/bmphone
install -m 0755 %{_sourcedir}/bmphone %{buildroot}/usr/bin/bmphone
install -m 0644 %{_sourcedir}/bmphone.desktop %{buildroot}/usr/share/applications/bmphone.desktop
install -m 0644 %{_sourcedir}/bmphone.svg %{buildroot}/usr/share/icons/hicolor/scalable/apps/bmphone.svg
install -m 0644 %{_sourcedir}/LICENSE %{buildroot}/usr/share/licenses/bmphone/LICENSE
install -m 0644 %{_sourcedir}/NOTICE %{buildroot}/usr/share/licenses/bmphone/NOTICE

%files
%attr(0755,root,root) /usr/bin/bmphone
%attr(0644,root,root) /usr/share/applications/bmphone.desktop
%attr(0644,root,root) /usr/share/icons/hicolor/scalable/apps/bmphone.svg
%license %attr(0644,root,root) /usr/share/licenses/bmphone/LICENSE
%license %attr(0644,root,root) /usr/share/licenses/bmphone/NOTICE
EOF

rpmbuild \
    --define "_dbpath ${STAGE}/rpmdb" \
    --define "_topdir ${STAGE}/rpmbuild" \
    --define "_rpmdir ${OUT_DIR}" \
    --target "${ARCH_RPM}-linux" \
    -bb "${STAGE}/rpmbuild/SPECS/bmphone.spec"

# ---------------------------------------------------------------------------
# 3. Arch / Manjaro / EndeavourOS (.pkg.tar.zst)
# ---------------------------------------------------------------------------
echo "==> Packaging Arch .pkg.tar.zst (${ARCH_PAC})..."
ARCH_ROOT="${STAGE}/archroot"
install -d -m 0755 \
    "${ARCH_ROOT}/usr/bin" \
    "${ARCH_ROOT}/usr/share/applications" \
    "${ARCH_ROOT}/usr/share/icons/hicolor/scalable/apps" \
    "${ARCH_ROOT}/usr/share/licenses/bmphone"
install -m 0755 "${STAGE}/bmphone" "${ARCH_ROOT}/usr/bin/bmphone"
install -m 0644 "${STAGE}/share/bmphone.desktop" "${ARCH_ROOT}/usr/share/applications/bmphone.desktop"
install -m 0644 "${STAGE}/share/bmphone.svg" "${ARCH_ROOT}/usr/share/icons/hicolor/scalable/apps/bmphone.svg"
install -m 0644 "${REPO_ROOT}/LICENSE" "${ARCH_ROOT}/usr/share/licenses/bmphone/LICENSE"
install -m 0644 "${REPO_ROOT}/NOTICE" "${ARCH_ROOT}/usr/share/licenses/bmphone/NOTICE"

ARCH_SIZE="$(du -sb "${ARCH_ROOT}/usr" | awk '{print $1}')"
BUILD_DATE="$(date -u +%s)"
cat > "${ARCH_ROOT}/.PKGINFO" <<EOF
# Generated by bmphone scripts/package-linux.sh
pkgname = bmphone
pkgbase = bmphone
pkgver = ${VERSION}-1
pkgdesc = Minimalist Linux desktop SIP & SRTP softphone
url = https://github.com/byMaker/bmphone
builddate = ${BUILD_DATE}
packager = Sergei Z. (byMaker) <git@bymaker.com>
size = ${ARCH_SIZE}
arch = ${ARCH_PAC}
license = AGPL-3.0-only
depend = glibc
depend = alsa-lib
depend = dbus
depend = opus
depend = hicolor-icon-theme
optdepend = org.freedesktop.secrets: OS Keyring credential storage (gnome-keyring, kwallet, keepassxc)
EOF
chmod 0644 "${ARCH_ROOT}/.PKGINFO"

(
    cd "${ARCH_ROOT}"
    LANG=C bsdtar -czf .MTREE --format=mtree \
        --options='!all,use-set,type,uid,gid,mode,time,size,md5,sha256,link' \
        --uid 0 --gid 0 .PKGINFO usr
    chmod 0644 .MTREE
    LANG=C bsdtar --uid 0 --gid 0 -cf - .PKGINFO .MTREE usr \
        | zstd -q -19 -T0 -o "${OUT_DIR}/bmphone-${VERSION}-1-${ARCH_PAC}.pkg.tar.zst"
)

# ---------------------------------------------------------------------------
# 4. Portable Universal Archive (.tar.gz)
# ---------------------------------------------------------------------------
echo "==> Packaging portable .tar.gz..."
PORTABLE_NAME="bmphone-v${VERSION}-linux-${ARCH_RPM}"
PORTABLE_DIR="${STAGE}/tar/${PORTABLE_NAME}"
install -d -m 0755 "${PORTABLE_DIR}"
install -m 0755 "${STAGE}/bmphone" "${PORTABLE_DIR}/bmphone"
install -m 0644 "${REPO_ROOT}/README.md" "${PORTABLE_DIR}/README.md"
install -m 0644 "${REPO_ROOT}/LICENSE" "${PORTABLE_DIR}/LICENSE"
install -m 0644 "${REPO_ROOT}/NOTICE" "${PORTABLE_DIR}/NOTICE"
tar --owner=0 --group=0 -czf "${OUT_DIR}/${PORTABLE_NAME}.tar.gz" -C "${STAGE}/tar" "${PORTABLE_NAME}"

# ---------------------------------------------------------------------------
# 5. SHA256 Checksums
# ---------------------------------------------------------------------------
(
    cd "${OUT_DIR}"
    sha256sum \
        "bmphone_${VERSION}_${ARCH_DEB}.deb" \
        "bmphone-${VERSION}-1.${ARCH_RPM}.rpm" \
        "bmphone-${VERSION}-1-${ARCH_PAC}.pkg.tar.zst" \
        "${PORTABLE_NAME}.tar.gz" \
        > SHA256SUMS
    sha256sum -c SHA256SUMS
)

echo ""
echo "==> Release artifacts created in ${OUT_DIR}:"
ls -lh "${OUT_DIR}"

