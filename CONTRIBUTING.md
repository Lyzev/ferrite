# Contributing

## Development workflow

- Keep `main` stable. Work on a topic branch (`fix/...`, `feat/...`, `docs/...`) and merge it back
  after checks pass.
- Use [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/):
  `<type>(<scope>): <description>`, for example `fix(lyrics): keep panel open on track change`.
  Common types are `feat`, `fix`, `docs`, `refactor`, `test`, `chore`, `ci`, and `perf`. Mark
  breaking changes with `!` or a `BREAKING CHANGE:` footer.
- Keep commits focused. Before merging, run:

  ```sh
  cargo fmt --all --check
  cargo test --locked
  cargo clippy --locked --all-targets -- -D warnings
  ```

- Ferrite is free software under the [GNU Affero General Public License v3.0](LICENSE). By contributing, you agree to license
  your changes under the same terms.

## Reporting problems

State the actual problem in your first message. Do not open with a greeting or ask whether you may
ask a question; include the details directly.

Describe what you were trying to do, what you expected, and what happened instead. "It didn't
work" is not a report: include the exact error message or behavior. If you tried a workaround or
fix that failed, include the command and output and explain what problem it did not solve.

Before opening an issue:

- Search existing issues and reproduce the problem on the latest `main`.
- Reduce code examples to a short, self-contained, correct example that reproduces the problem.
- Include the version or commit, OS and desktop session (Wayland/X11), install format (AppImage,
  Flatpak, tarball, Windows zip, or source), and exact reproduction steps.
- Remove tokens, account names, and personal data from logs and screenshots.
