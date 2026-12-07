#!/usr/bin/env bash
# Update the managed upstream installation from this checkout, without fetching a release.
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)"
cd -- "$repo_root"
helper=scripts/dev/sketchy-upgrade.py

build_profile=release
if [[ "${1:-}" == --debug && $# == 1 ]]; then
    build_profile=dev
elif (( $# != 0 )); then
    printf 'Usage: %s [--debug]\n' "$0" >&2
    exit 1
fi

if [[ "${HOME:-}" != /* || "$HOME" == / ]]; then
    printf 'Refusing to use unsafe HOME=%q\n' "${HOME:-}" >&2
    exit 1
fi
command -v python3 >/dev/null
database="$HOME/.upstream/metadata/packages.db"
if [[ ! -f "$database" ]]; then
    printf 'No managed upstream installation found\n' >&2
    exit 1
fi

work_dir="$(mktemp -d)"
trap 'rm -rf -- "$work_dir"' EXIT

# Cargo reports actual executable paths, including custom target directories.
# Build without the isolated-test-home feature.
cargo build --locked --profile "$build_profile" --features shell-completions \
    --bin upstream --bin completions \
    --message-format=json-render-diagnostics > "$work_dir/build.jsonl"

python3 "$helper" artifacts "$work_dir/build.jsonl" > "$work_dir/executables"

executables=()
while IFS= read -r executable; do
    executables+=("$executable")
done < "$work_dir/executables"

UPSTREAM_COMPLETION_GENERATOR="${executables[1]}" \
    bash scripts/generate-completions.sh "$work_dir/completions"

# Use the new build to apply schema migrations and read the integration setting.
NO_COLOR=1 "${executables[0]}" --no-pager config get integration.shell_completions \
    > "$work_dir/completion-config"
version_output="$("${executables[0]}" --version)"

python3 "$helper" install "$database" "${executables[0]}" "$work_dir" "$version_output"
