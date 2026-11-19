#!/usr/bin/env bash
# PreToolUse (Edit|Write|NotebookEdit|Bash): enforce what AGENTS.md can only ask for.
#   deny  key material written by an edit tool anywhere (its content would
#         come from the model), or by the shell inside the repo
#   deny  a shell command that prints key material (cat, grep, git diff, …),
#         which would put the secret into the conversation
#   deny  generated files and lockfiles in the repo
#   ask   files that must be changed with a tool, not by hand
# Piping a secret from 1Password into a file outside the repo for a command
# to consume (`op read … > "$tmp/key.p8"`) stays allowed: nothing is printed.
# tool_paths.py resolves which files a call writes or reads, including shell
# redirections, sed -i, tee, cp/mv, heredocs, wrappers (`sudo -u x cat …`) and
# recursive searches (`grep -r`, `rg`, `find -exec cat`); its docstring has the
# limits. If it fails, the call is denied: a guard that cannot read a command
# must not wave it through.
#
# calzero: OAuth client secrets and token dumps count as key material; the
# tokens themselves live only in the Secret Service keyring.
set -uo pipefail

# Normalised the way tool_paths.py normalises the paths it prints: a project
# dir with a trailing slash or a `//` (macOS $TMPDIR ends in `/`) would
# otherwise place every file outside the repo and skip the repo-only rules.
root="$(python3 -c 'import os, sys; print(os.path.normpath(sys.argv[1]))' "${CLAUDE_PROJECT_DIR:?}")"
input="$(cat)"

deny_json() {
  python3 -c 'import json, sys
print(json.dumps({"hookSpecificOutput": {"hookEventName": "PreToolUse",
      "permissionDecision": sys.argv[1], "permissionDecisionReason": sys.argv[2]}}))' "$@"
}

if ! paths="$(printf '%s' "$input" | python3 "$(dirname "$0")/tool_paths.py" 2>/dev/null)"; then
  deny_json deny "guard-edits.sh could not parse this call (tool_paths.py failed); rephrase it."
  exit 0
fi

verdict="" reason=""
# The most restrictive answer wins: deny > ask.
decide() {
  [[ "$verdict" == deny || ("$verdict" == ask && "$1" == ask) ]] && return
  verdict="$1" reason="$2"
}

key_material() {
  case "$1" in
    *.example | *.example.* | *.sample | *.template | *.dist) return 1 ;; # committed templates
    .env | .env.* | *.pem | *.p12 | client_secret*.json | credentials.json | token.json | \
      tokens.json | service-account*.json) return 0 ;;
  esac
  return 1
}

while IFS=$'\t' read -r kind path; do
  [[ -n "$path" ]] || continue
  rel="${path#"$root/"}"
  base="${rel##*/}"
  inside=false
  [[ "$path" == "$root/"* ]] && inside=true
  if key_material "$base"; then
    case "$kind" in
      E) decide deny "$rel holds key material. Secrets live in 1Password and SOPS and never pass through the model." ;;
      W) $inside && decide deny "$rel holds key material. Fetch it with the project's recipe (\`just setup\`), not by hand." ;;
      R) decide deny "$rel holds key material; printing it would put the secret into the conversation. Let the command that needs it read it (\`source\`, \`--env-file\`, \`op read\` piped into it). A recursive search reaches it too: use \`rg\` or \`git grep\` (they skip gitignored and hidden files) or name the paths you mean." ;;
    esac
    continue
  fi
  # Everything below guards the repo's own files against being written.
  if [[ "$kind" == R ]] || ! $inside; then continue; fi
  case "$base" in
    Cargo.lock)
      decide deny "$rel is a lockfile; change Cargo.toml (or run \`cargo add\` / \`cargo update -p\`) and let cargo rewrite it." ;;
  esac
  # Leading slash so top-level directories match too.
  case "/$rel" in
    /target/*)
      decide deny "$rel is generated; change its source instead." ;;
  esac
done <<<"$paths"

[[ -n "$verdict" ]] || exit 0
deny_json "$verdict" "$reason"
