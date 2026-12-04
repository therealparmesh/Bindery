#!/bin/sh
set -eu
here=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
: "${KINDLE_REFERENCE_ZIP:?Set KINDLE_REFERENCE_ZIP to the official 0.5.1 ZIP}"
export KINDLE_REFERENCE_ZIP
exec sh "$here/../record-source.sh" "$here" contracts::kindle_cover_recordings "$@"
