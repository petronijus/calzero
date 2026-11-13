---
paths:
  - "tools/dev/**"
  - ".claude/hooks/**"
---
# Dev tooling (tools/dev/, .claude/hooks/)

- Shell scripts stay bash 3.2 compatible (macOS `/bin/bash`): no `mapfile`,
  guard empty arrays under `set -u` with `${arr[@]+"${arr[@]}"}`.
- Python is standard library only, Python ≥ 3.9; formatted and linted by
  ruff with `ruff.toml`.
- The hooks come from Petr's `project-setup` harness (version in
  `.claude/harness-version`); change them in a way `/project-setup upgrade`
  can merge — keep the template's structure, add project patterns.
- After changing a hook, feed it sample JSON (see `docs/development.md`,
  Coding agents) and check deny / ask / allow for root and nested paths.
