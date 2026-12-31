#!/usr/bin/env bash
set -euo pipefail

BINARY=${1:?usage: check_glibc_floor.sh <binary>}
MAX_MINOR=${2:-31}

if command -v objdump >/dev/null 2>&1; then
    SYMBOLS=$(objdump -T "${BINARY}" 2>/dev/null | grep -o 'GLIBC_[0-9.]*' || true)
elif command -v readelf >/dev/null 2>&1; then
    SYMBOLS=$(readelf -V "${BINARY}" 2>/dev/null | grep -o 'GLIBC_[0-9.]*' || true)
else
    echo "neither objdump nor readelf is available; cannot verify the glibc floor" >&2
    exit 1
fi

TOO_NEW=$(printf '%s\n' "${SYMBOLS}" | sort -u | awk -F. -v max="${MAX_MINOR}" '
    /^GLIBC_2\./ { if ($2 + 0 > max) print }
    /^GLIBC_[3-9]/ { print }
')

if [ -n "${TOO_NEW}" ]; then
    echo "ERROR: ${BINARY} requires glibc newer than 2.${MAX_MINOR}:" >&2
    printf '  %s\n' ${TOO_NEW} >&2
    exit 1
fi

echo "OK: ${BINARY} stays within glibc 2.${MAX_MINOR}"
printf '%s\n' "${SYMBOLS}" | sort -u | tr '\n' ' '
echo
