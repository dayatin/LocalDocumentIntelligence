# Contributing Guidelines (`CONTRIBUTING.md`)

All human and AI contributors must adhere to [AGENTS.md](AGENTS.md) and this guide.

## 1. Engineering Standards

- **Real Implementations Only:** No mock, placeholder, hardcoded, or fake success paths in production code; no inert UI controls; no silently ignored errors.
- **Privacy First:** Never introduce network dependencies outside `docintel-models`; never log document text or user file paths.
- **Licensing:** Only Tier 1 permissive licenses (`MIT`, `Apache-2.0`, `BSD-*`, `ISC`, `Zlib`, `CC0-1.0`, `OFL-1.1` for fonts) are auto-allowed. Reject `GPL`, `AGPL`, `SSPL`, `CC-BY-NC`, and unlicensed crates/models.
- **Testing & Coverage:** Target `>= 95%` meaningful test coverage on critical processing/business logic with semantic output assertions (page count, ordering, CER/WER, schema-valid exports).
- **Append-Only Logs:** Never delete or overwrite historical entries in `TODO.md` or `CHANGELOG.md`.

## 2. Commit & Branch Conventions

- Follow **Conventional Commits**: `<type>(<scope>): <imperative summary>` (`feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `ci`, `build`, `chore`, `security`).
- Branch naming: `subphase/<id>-<slug>`, `fix/<slug>`, `release/vX.Y.Z`.
- Use `.github/PULL_REQUEST_TEMPLATE.md` and satisfy all CI checks in `.github/BRANCH_PROTECTION.md`.
