#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
exec cargo install --force --path crates/bnx "$@"
