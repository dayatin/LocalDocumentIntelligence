# Recommended GitHub Branch Protection & Commit Conventions

## 1. Branch Protection Rules (`main`)

Configure the following rules on GitHub (`Settings → Branches → Branch protection rules` for `main`):

- **Require a pull request before merging:** Enabled (require at least 1 approving review + `CODEOWNERS` review for security/CI paths).
- **Dismiss stale pull request approvals when new commits are pushed:** Enabled.
- **Require status checks to pass before merging:** Enabled (require branches to be up to date):
  - `rust-ci (fmt, clippy, test)`
  - `flutter-ci (analyze, test)`
  - `security-audit (cargo-deny, sbom)`
  - `offline-isolation-test (unshare -n)`
- **Require conversation resolution before merging:** Enabled.
- **Require linear history:** Recommended (squash or rebase merges).
- **Restrict force pushes & deletions:** Enabled (no force-push to `main` or release tags `v*`).
- **Signed commits:** Recommended for release tags and maintainers.

## 2. Conventional Commit Format

Use [Conventional Commits](https://www.conventionalcommits.org/):
`<type>(<scope>): <imperative summary>`

Allowed types: `feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `ci`, `build`, `chore`, `security`.
Example: `feat(pdf): implement PDFium tiled renderer with ResourceLimits (2.1.2)`

## 3. Feature Branch Naming

- `subphase/<id>-<short-slug>` (e.g., `subphase/1.1.1-cargo-workspace`)
- `fix/<issue-or-slug>`
- `release/vX.Y.Z`
