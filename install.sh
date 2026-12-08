#!/usr/bin/env bash
set -euo pipefail

REPO="YangEhz/wt-ledger"
INSTALL_DIR="${WT_LEDGER_INSTALL_DIR:-$HOME/.local/bin}"

detect_target() {
  local os arch
  os="$(uname -s)"
  arch="$(uname -m)"

  case "$os" in
    Darwin)
      case "$arch" in
        arm64|aarch64) echo "aarch64-apple-darwin" ;;
        x86_64)        echo "x86_64-apple-darwin" ;;
        *)
          echo "Unsupported macOS architecture: $arch" >&2
          exit 1
          ;;
      esac
      ;;
    Linux)
      case "$arch" in
        x86_64) echo "x86_64-unknown-linux-gnu" ;;
        *)
          echo "Unsupported Linux architecture: $arch (try building from source with cargo)" >&2
          exit 1
          ;;
      esac
      ;;
    *)
      echo "Unsupported OS: $os" >&2
      exit 1
      ;;
  esac
}

verify_sha256() {
  local file="$1"
  local expected_file="$2"
  local expected actual
  expected="$(awk '{print $1}' "$expected_file")"
  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$file" | awk '{print $1}')"
  elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "$file" | awk '{print $1}')"
  else
    echo "Warning: neither sha256sum nor shasum found; skipping checksum verification." >&2
    return 0
  fi

  if [ "$actual" != "$expected" ]; then
    echo "Checksum mismatch! expected=$expected actual=$actual" >&2
    exit 1
  fi
}

tmp_dir=""

main() {
  local target archive base_url
  target="$(detect_target)"
  archive="wt-ledger-${target}.tar.gz"
  base_url="https://github.com/${REPO}/releases/latest/download"

  tmp_dir="$(mktemp -d)"
  trap 'rm -rf "${tmp_dir:-}"' EXIT

  echo "Downloading ${archive} from ${REPO}..."
  curl -fsSL "${base_url}/${archive}" -o "${tmp_dir}/${archive}"
  curl -fsSL "${base_url}/${archive}.sha256" -o "${tmp_dir}/${archive}.sha256"

  echo "Verifying SHA-256 checksum..."
  verify_sha256 "${tmp_dir}/${archive}" "${tmp_dir}/${archive}.sha256"

  tar -xzf "${tmp_dir}/${archive}" -C "$tmp_dir"
  mkdir -p "$INSTALL_DIR"
  install -m 755 "${tmp_dir}/wt-ledger" "${INSTALL_DIR}/wt-ledger"

  echo "Installed wt-ledger to ${INSTALL_DIR}/wt-ledger"
  case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
      echo ""
      echo "Note: ${INSTALL_DIR} is not in your PATH. Add this line to your shell profile (~/.zshrc or ~/.bashrc):"
      echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
      ;;
  esac
}

main "$@"
