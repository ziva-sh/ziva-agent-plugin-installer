#!/usr/bin/env bash
set -euo pipefail

BINARY_NAME="ziva-agent-installer"
DIST_ROOT="dist"
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
cd "${HERE}"

version() {
  grep -m1 '^version' Cargo.toml | sed 's/version = "\(.*\)"/\1/'
}

dev() {
  cargo run
}

test_all() {
  cargo fmt --check
  cargo test
}

build_macos() {
  local ver; ver=$(version)
  echo "==> macOS =="
  for entry in "aarch64-apple-darwin:macos-arm64" "x86_64-apple-darwin:macos-x64"; do
    local target=${entry%%:*}
    local platform=${entry##*:}
    local base="${BINARY_NAME}-v${ver}-${platform}"
    local outdir="${DIST_ROOT}/macos/${platform}"

    echo "  -> building ${target}..."
    rustup target add "${target}" >/dev/null 2>&1 || true
    cargo build --release --target "${target}"

    echo "  -> packaging ${platform}..."
    rm -rf "${outdir}"
    mkdir -p "${outdir}"
    scripts/make_macos_app.sh \
      "target/${target}/release/${BINARY_NAME}" \
      "${outdir}/${base}.app" \
      "${ver}"
    (cd "${outdir}" && ditto -c -k --keepParent "${base}.app" "${base}.zip")
    echo "    ${outdir}/${base}.zip"
  done
}

build_linux() {
  local ver; ver=$(version)
  local arch; arch=$(uname -m)
  local platform docker_arch
  case "${arch}" in
    x86_64)        platform="linux-x64";   docker_arch="amd64" ;;
    aarch64|arm64) platform="linux-arm64"; docker_arch="arm64" ;;
    *) echo "Unsupported Linux arch: ${arch}" >&2; return 1 ;;
  esac
  local base="${BINARY_NAME}-v${ver}-${platform}"
  local outdir="${DIST_ROOT}/linux/${platform}"

  echo "==> Linux (${platform}) =="
  echo "  Only the host architecture is built locally; CI builds both."
  docker build --platform "linux/${docker_arch}" -t "ziva-installer-linux-${docker_arch}" -f Dockerfile.linux .
  docker run --rm \
    --platform "linux/${docker_arch}" \
    -v "$(pwd):/src" \
    -w /src \
    "ziva-installer-linux-${docker_arch}" \
    bash -c "set -euo pipefail
      cargo build --release --target-dir target/docker
      cp target/docker/release/${BINARY_NAME} /src/${base}
      strip /src/${base}
      scripts/check_glibc_floor.sh /src/${base}"

  rm -rf "${outdir}"
  mkdir -p "${outdir}"
  mv "${base}" "${outdir}/${base}"
  chmod +x "${outdir}/${base}"
  (cd "${outdir}" && zip -q "${base}.zip" "${base}")
  echo "    ${outdir}/${base}.zip"
}

build_windows() {
  local ver; ver=$(version)
  case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) ;;
    *)
      echo "==> Windows =="
      echo "  Skipped: MSVC targets need a Windows host. CI builds"
      echo "  x86_64-pc-windows-msvc and aarch64-pc-windows-msvc on windows-latest."
      return 0
      ;;
  esac
  for entry in "x86_64-pc-windows-msvc:windows-x64" "aarch64-pc-windows-msvc:windows-arm64"; do
    local target=${entry%%:*}
    local platform=${entry##*:}
    local base="${BINARY_NAME}-v${ver}-${platform}"
    local outdir="${DIST_ROOT}/windows/${platform}"
    rustup target add "${target}" >/dev/null 2>&1 || true
    cargo build --release --target "${target}"
    rm -rf "${outdir}"; mkdir -p "${outdir}"
    cp "target/${target}/release/${BINARY_NAME}.exe" "${outdir}/${base}.exe"
    (cd "${outdir}" && 7z a "${base}.zip" "${base}.exe")
    echo "    ${outdir}/${base}.zip"
  done
}

clean() {
  echo "==> Cleaning..."
  cargo clean
  rm -rf "${DIST_ROOT}"
}

build_all() {
  case "$(uname -s)" in
    Darwin) build_macos; build_windows; build_linux ;;
    Linux)  build_linux ;;
    MINGW*|MSYS*|CYGWIN*) build_windows ;;
    *) echo "Unsupported build host: $(uname -s)" >&2; return 1 ;;
  esac
  echo ""
  echo "All builds complete:"
  find "${DIST_ROOT}" -name '*.zip' 2>/dev/null | sort || true
}

case "${1:-all}" in
  dev)     dev ;;
  test)    test_all ;;
  macos)   build_macos ;;
  linux)   build_linux ;;
  windows) build_windows ;;
  all)     build_all ;;
  clean)   clean ;;
  *)
    echo "Usage: $0 {dev|test|all|macos|linux|windows|clean}"
    exit 1
    ;;
esac
