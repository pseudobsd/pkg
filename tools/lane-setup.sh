#!/bin/sh
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
git -C "$root" submodule update --init psshd
exec "$root/psshd/tools/package-kit/setup.sh" "$root"
