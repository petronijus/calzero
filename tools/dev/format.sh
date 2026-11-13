#!/usr/bin/env bash
# Format (or, with --check, verify) files by type. The single formatter entry
# point for `just fmt`, the lefthook pre-commit hook and the Claude Code
# PostToolUse hook, so all three agree.
#
#   tools/dev/format.sh [--check] <file>...
#   tools/dev/format.sh [--check] --all
#   tools/dev/format.sh --edit <file>...   (the Claude Code hook, after every edit)
#
# Rust: rustfmt with rustfmt.toml. Python (dev tooling only): ruff with
# ruff.toml. --edit leaves unused Python imports alone: an edit that adds an
# import usually comes before the edit that uses it. (rustfmt never removes
# imports, and clippy runs in `just lint`, not here.)
#
# Exit 1 when --check finds unformatted files, a linter reports something the
# formatter cannot fix, or a required formatter is missing.
# Plain bash 3.2 (macOS /bin/bash) compatible.
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
cd "$root" || exit 1

check=false mid_edit=false
case "${1:-}" in
  --check) check=true; shift ;;
  --edit) mid_edit=true; shift ;;
esac

files=()
if [[ "${1:-}" == "--all" ]]; then
  while IFS= read -r f; do files+=("$f"); done < <(git ls-files --cached --others --exclude-standard \
    '*.rs' '*.py')
else
  files=("$@")
fi

python=() rust=()
for f in ${files[@]+"${files[@]}"}; do
  [[ -f "$f" ]] || continue
  case "$f" in
    target/*) ;; # build output
    *.py) python+=("$f") ;;
    *.rs) rust+=("$f") ;;
  esac
done

status=0
run() { "$@" || status=1; }
need() { command -v "$1" >/dev/null 2>&1 || { echo "format.sh: $1 is required for $2 files (just doctor)" >&2; status=1; return 1; }; }

if ((${#rust[@]})) && need rustfmt Rust; then
  # rustfmt.toml sets the edition; --config-path keeps it found for files
  # passed from outside the crate root.
  if $check; then run rustfmt --check --config-path rustfmt.toml "${rust[@]}"
  else run rustfmt --config-path rustfmt.toml "${rust[@]}"; fi
fi

if ((${#python[@]})) && need uvx Python; then
  lint_opts=()
  if $mid_edit; then lint_opts=(--ignore F401); fi
  if $check; then
    run uvx ruff format --check --quiet "${python[@]}"
    run uvx ruff check --quiet "${python[@]}"
  else
    # Fix lint first (removing an import can leave lines only the formatter
    # cleans), format, then report only what is still wrong.
    uvx ruff check --fix --exit-zero --quiet ${lint_opts[@]+"${lint_opts[@]}"} "${python[@]}" >/dev/null
    run uvx ruff format --quiet "${python[@]}"
    run uvx ruff check --quiet ${lint_opts[@]+"${lint_opts[@]}"} "${python[@]}"
  fi
fi

exit $status
