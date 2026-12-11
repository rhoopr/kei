#!/usr/bin/env bash
# Install Ubuntu packages on a GitHub-hosted runner.
#
# Some runners start without the Ubuntu archive in their apt sources.
# apt-get update then reads only third-party repositories, and the install
# fails with "Unable to locate package". When the first install fails, add
# the stock Ubuntu archive and security sources and try once more.
set -euo pipefail

if [ "$#" -eq 0 ]; then
    echo "usage: $0 PACKAGE..." >&2
    exit 2
fi

apt_install() {
    sudo apt-get update
    sudo DEBIAN_FRONTEND=noninteractive apt-get install -y "$@"
}

if apt_install "$@"; then
    exit 0
fi

. /etc/os-release
# archive.ubuntu.com and security.ubuntu.com carry only amd64 and i386; other
# architectures, such as the arm64 runners, use ports.ubuntu.com for both.
case "$(dpkg --print-architecture)" in
    amd64 | i386)
        archive=http://archive.ubuntu.com/ubuntu/
        security=http://security.ubuntu.com/ubuntu/
        ;;
    *)
        archive=http://ports.ubuntu.com/ubuntu-ports/
        security=$archive
        ;;
esac
echo "::warning::apt-get install failed; adding the Ubuntu archive for ${VERSION_CODENAME} and retrying."
sudo tee /etc/apt/sources.list.d/ci-ubuntu-archive.sources >/dev/null <<EOF
Types: deb
URIs: ${archive}
Suites: ${VERSION_CODENAME} ${VERSION_CODENAME}-updates ${VERSION_CODENAME}-backports
Components: main restricted universe multiverse
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg

Types: deb
URIs: ${security}
Suites: ${VERSION_CODENAME}-security
Components: main restricted universe multiverse
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
EOF
apt_install "$@"
