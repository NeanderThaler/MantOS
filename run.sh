#!/usr/bin/env bash
set -euo pipefail

repo_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$repo_dir"

if [[ ! -f mantoshdd.img ]]; then
    echo "Error: mantoshdd.img is missing from $repo_dir" >&2
    echo "Create a FAT32 disk image with its partition starting at sector 2048." >&2
    exit 1
fi

exec make runMant
