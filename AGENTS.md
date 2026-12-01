# Madmail agent instructions

These instructions apply throughout the Madmail repository. Start with
[CONTRIBUTING.md](CONTRIBUTING.md) and consult the
[project guide](docs/project/README.md) for the area you are changing.

## Git and GitHub

Read the [Git workflow rules](.agents/rules/git.md) before creating or publishing
a branch. Use `<type>/<short-kebab-case-description>` for contribution branches.
The `codex/` prefix is prohibited.

Use the repository skills for GitHub issue work:

- [Bug reports](.agents/skills/madmail-bug-issue/SKILL.md)
- [Feature requests](.agents/skills/madmail-feature-issue/SKILL.md)
- [Issue labels, types, and fields](.agents/skills/madmail-issue-tags/SKILL.md)

Follow [SECURITY.md](SECURITY.md) for undisclosed vulnerabilities.

## Implementation and verification

- Read the relevant [technical design documents](docs/TDD/) before changing
  design or protocol behavior. Preserve Madmail v1 interoperability and document
  intentional differences.
- Keep operator-facing docs under [docs/guide](docs/guide/) and
  [the user guide](docs/project/user-guide/) in sync with behavior. Follow
  neighboring files for translated filenames and links.
- Use the Rust checks in [CONTRIBUTING.md](CONTRIBUTING.md) for Rust changes.
  For landing-site changes, run `bun run test` and `bun run build` from
  `landing/`, as the landing CI job does. Report what you verified and any
  checks you could not run.
