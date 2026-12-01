# Git workflow

## Branch names

Use `<type>/<short-kebab-case-description>` for contribution branches. Choose
a prefix that describes the work, such as `feat/`, `fix/`, `docs/`, or
`chore/`. Examples include `fix/admin-api-path` and
`docs/debug-logging-guide`.

The `codex/` prefix is prohibited. AI-assisted work follows the same branch
naming convention as other contributions.

## Commits and publication

- Check the working tree and stage only changes in the requested scope.
  Preserve unrelated changes and keep secrets and local build artifacts out
  of commits.
- Use Conventional Commits when practical. When asked for a signed commit,
  use the configured signing key and verify the resulting signature.
- Use the repository's [pull request template](../../.github/pull_request_template.md)
  when opening a PR. Push directly to `main` when explicitly requested.
- For stale-branch cleanup, compare branch tips with `origin/main` and check
  PR status and linked worktrees. List deletion candidates for approval before
  deleting them.
