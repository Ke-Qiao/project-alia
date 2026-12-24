#!/usr/bin/env bash
set -euo pipefail

detect_script_path() {
  if [[ -n "${BASH_SOURCE:-}" ]]; then
    printf '%s\n' "${BASH_SOURCE[0]}"
    return
  fi

  if [[ -n "${ZSH_VERSION:-}" ]]; then
    printf '%s\n' "${(%):-%x}"
    return
  fi

  printf '%s\n' "$0"
}

SCRIPT_PATH="$(detect_script_path)"
SCRIPT_DIR="$(cd "$(dirname "$SCRIPT_PATH")" && pwd -P)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd -P)"
if [[ ! -f "$ROOT_DIR/Cargo.toml" ]]; then
  printf 'error: could not locate project root from %s\n' "$SCRIPT_PATH" >&2
  exit 1
fi

MODELS_DIR="${SPEAKER_MODELS_DIR:-$ROOT_DIR/config/models/speaker}"
DOWNLOAD_DIR="$MODELS_DIR/.downloads"

CAMPPLUS_NAME="3dspeaker_speech_campplus_sv_zh-cn_16k-common.onnx"
CAMPPLUS_URL="https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/$CAMPPLUS_NAME"
ERES2NET_NAME="3dspeaker_speech_eres2net_base_200k_sv_zh-cn_16k-common.onnx"
ERES2NET_URL="https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/$ERES2NET_NAME"

TEMP_FILES=()
cleanup() {
  local temp_file
  for temp_file in "${TEMP_FILES[@]:-}"; do
    if [[ -n "$temp_file" && -f "$temp_file" ]]; then
      rm -f -- "$temp_file"
    fi
  done
}
trap cleanup EXIT

download_model() {
  local name="$1"
  local url="$2"
  local target="$MODELS_DIR/$name"
  if [[ -f "$target" ]]; then
    printf 'Using cached %s\n' "$target"
    return
  fi

  local temp_file
  temp_file="$(mktemp "$DOWNLOAD_DIR/${name}.XXXXXX")"
  TEMP_FILES+=("$temp_file")
  printf 'Downloading %s\n' "$url"
  curl --proto '=https' --tlsv1.2 -L --fail --retry 3 --output "$temp_file" "$url"
  mv -- "$temp_file" "$target"
  printf 'Saved %s\n' "$target"
}

print_sha256() {
  local path="$1"
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$path"
  elif command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$path"
  else
    printf 'warning: no SHA-256 utility found; not printing model fingerprint\n' >&2
  fi
}

mkdir -p "$MODELS_DIR" "$DOWNLOAD_DIR"
download_model "$CAMPPLUS_NAME" "$CAMPPLUS_URL"
download_model "$ERES2NET_NAME" "$ERES2NET_URL"

printf '\nSpeaker models are ready. Record these SHA-256 fingerprints before production rollout:\n'
print_sha256 "$MODELS_DIR/$CAMPPLUS_NAME"
print_sha256 "$MODELS_DIR/$ERES2NET_NAME"
