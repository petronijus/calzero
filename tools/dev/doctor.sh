#!/usr/bin/env bash
# Checks this machine against the toolchain pinned in AGENTS.md and prints
# the fix for anything missing. Exit 1 when something required is wrong.
# `check && ok … || bad …` is if/else here: ok and warn only print.
# shellcheck disable=SC2015
set -uo pipefail

fail=0
ok() { printf '  \033[32m✓\033[0m %s\n' "$1"; }
bad() { printf '  \033[31m✗\033[0m %s\n      → %s\n' "$1" "$2"; fail=1; }
warn() { printf '  \033[33m!\033[0m %s\n      → %s\n' "$1" "$2"; }
has() { command -v "$1" >/dev/null 2>&1; }

# The first version number in a command's output.
ver() { "$@" 2>/dev/null | grep -Eo '[0-9]+\.[0-9]+(\.[0-9]+)?' | head -1; }
# at_least <have> <want>: version comparison by sort -V.
at_least() { [[ -n "$1" && "$(printf '%s\n%s\n' "$2" "$1" | sort -V | head -1)" == "$2" ]]; }
# The pacman package that owns a tool, if pacman installed it.
pacman_pkg() { has pacman && has "$1" && pacman -Qqo "$(command -v "$1")" 2>/dev/null; }
# tool_ver <tool> <args…>: the tool's own answer, else its package's version
# (distro builds can lack the stamp: Arch's gitleaks prints "version is set
# by build process").
tool_ver() {
  local v pkg
  v="$(ver "$@")"
  if [[ -z "$v" ]] && pkg="$(pacman_pkg "$1")"; then
    v="$(pacman -Q "$pkg" | awk '{print $2}' | grep -Eo '^[0-9]+\.[0-9]+(\.[0-9]+)?')"
  fi
  printf '%s' "$v"
}
# How to install a package on this machine.
install() {
  if has pacman; then echo "sudo pacman -S $1"
  elif has brew; then echo "brew install $1"
  else echo "install $1 (docs/development.md, Toolchain)"; fi
}
rust_fix() {
  if has rustup; then echo "rustup update stable"
  elif has pacman; then echo "sudo pacman -Syu rust"
  else echo "brew install rustup && rustup-init"; fi
}

echo "Toolchain"
# Edition 2024 needs ≥ 1.85; GPUI and gpui-component track recent stable,
# and 1.99 is the oldest release this repo has been built with.
v="$(ver rustc --version)"
at_least "$v" 1.99 && ok "rustc $v" || bad "rustc ${v:-missing} (want ≥ 1.99: edition 2024, GPUI tracks recent stable)" "$(rust_fix)"
v="$(ver cargo --version)"
at_least "$v" 1.99 && ok "cargo $v" || bad "cargo ${v:-missing} (want ≥ 1.99, same as rustc)" "$(rust_fix)"
has rustfmt && ok "rustfmt" || bad "rustfmt missing (just fmt)" "$(has rustup && echo "rustup component add rustfmt" || rust_fix)"
cargo clippy --version >/dev/null 2>&1 && ok "clippy" \
  || bad "clippy missing (just lint)" "$(has rustup && echo "rustup component add clippy" || rust_fix)"

echo "System libraries (GPUI)"
if [[ "$(uname)" == Linux ]]; then
  # GPUI renders through Vulkan and speaks Wayland/X11 itself; these are what
  # it links or loads at build and run time.
  if has pacman; then
    for p in vulkan-icd-loader wayland libxkbcommon libxkbcommon-x11 fontconfig freetype2 openssl; do
      pacman -Q "$p" >/dev/null 2>&1 && ok "$p" || bad "$p missing (GPUI runtime)" "sudo pacman -S $p"
    done
  else
    warn "not an Arch system: GPUI's libraries are not checked" "see docs/development.md, Linux"
  fi
else
  ok "macOS: GPUI uses Metal, no extra libraries"
fi

echo "Dev tools"
for t in just lefthook python3 uvx; do
  case "$t" in
    python3) pkg=python ;;
    uvx) pkg=uv ;;
    *) pkg="$t" ;;
  esac
  has "$t" && ok "$t" || bad "$t missing" "$(install "$pkg")"
done
# The pre-commit hook runs `gitleaks git --pre-commit --staged` (8.19+).
v="$(tool_ver gitleaks version)"
at_least "$v" 8.19 && ok "gitleaks $v" || bad "gitleaks ${v:-missing or unknown version} (want ≥ 8.19)" "$(install gitleaks)"
# `just sweep` keeps target/ from growing with every toolchain and dependency bump.
has cargo-sweep && ok "cargo-sweep" || warn "cargo-sweep missing (\`just sweep\`)" "$(install cargo-sweep)"

echo "Project"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
# --git-path: in a linked worktree `.git` is a file and the hooks live in the
# main checkout's git directory.
pre_commit="$(git -C "$root" rev-parse --path-format=absolute --git-path hooks/pre-commit)"
[[ -x "$pre_commit" ]] && grep -q lefthook "$pre_commit" \
  && ok "git hooks installed" || warn "git hooks not installed" "lefthook install"

exit $fail
