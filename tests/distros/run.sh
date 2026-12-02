#!/bin/bash
# Runs check.sh in a fresh container of IMAGE: tests/distros/run.sh IMAGE LAUNCHER UPSTREAM OUT
#   LAUNCHER  an xmem-launcher binary (glibc no newer than the image's)
#   UPSTREAM  a checkout or export of upstream VIctory-xmem main
#   OUT       where results go
set -euo pipefail
image=$1 launcher=$(realpath "$2") upstream=$(realpath "$3") out=$4
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$out"; chmod 777 "$out"
docker run --rm \
  -v "$launcher:/xl/xmem-launcher:ro" -v "$upstream:/up:ro" -v "$out:/out" -v "$here/check.sh:/check.sh:ro" \
  "$image" bash /check.sh
