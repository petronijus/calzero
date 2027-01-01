@AGENTS.md

## Claude Code in this repo

Project configuration lives in `.claude/` (committed). What it does for you:

- **Hooks** (`.claude/settings.json`):
  - every file you write — with the edit tools or from the shell (`sed -i`,
    `>`, heredocs) — is formatted with `tools/dev/format.sh`; a complaint it
    cannot fix comes back to you;
  - writing OAuth secrets or token files, `Cargo.lock` and anything under
    `target/` is refused, from the shell too, and so is a shell command that
    prints key material;
  - when you finish a turn with code changes, `just check` runs; if it fails
    — it runs in the background, so the reply is not held — you are woken
    with the output in a turn of your own to fix it.
- **Rules** (`.claude/rules/`) load when you read files under `src/`,
  `tests/`, `tools/dev/` or `.claude/hooks/`.

## Subagents — delegate to them

| Agent | Model / effort | When |
|---|---|---|
| `test-runner` | haiku / low | after code changes and before calling work done; read-only verdict |
| `test-writer` | sonnet / high | when test-runner reports red, and to write tests; pass `model: "opus"` for a cross-module, racy or flaky failure |
| `calendar-integrity-reviewer` | session / high | before committing anything that touches sync, the store, auth, event editing or input handling |
| `docs-writer` | sonnet / medium | never by hand for a finished change: `just docs-review` runs it and records the review |

Each agent runs on the cheapest model that matches the session's result;
the reviewer keeps the session model. Escalate one call with the Agent
tool's `model` parameter rather than editing the frontmatter.

## Docs

When a change is finished and about to be committed for a push, run
`just docs-review` in the background (minutes; it edits Markdown files only).
Read what it changed, settle its `TO DO` lines yourself (it cannot write under
`.claude/`), and commit all of it with `.claude/docs-reviewed`. The pre-push
hook refuses the push otherwise, from any session or directory; it lets through
only an autosync and a machine without `claude`.

## Committing

When the owner asks to run the checks and commit a stretch of work, follow the
global `commit-in-background` skill: snapshot the finished tree, let a
background agent (haiku for a fully written plan, sonnet when it must split
hunks or write tests) make small commits and verify each one in its own
git worktree (`just ci` after the last), keep working meanwhile, then adopt
its commits with `git reset --mixed`. Small diffs are committed inline.
Never push without its own word.
