# Notes for contributors and coding agents

- Documentation, ADRs, PRDs, code comments and commit messages are in English.
- Commits follow Conventional Commits (`feat(scope): …`, `fix(scope): …`,
  `docs: …`, `test(scope): …`, `refactor(scope): …`, `chore: …`,
  `build: …`). Scopes are crate names without the `brabbel-` prefix
  (`protocol`, `crypto`, `session`, `audio`, `ui`). One logical change per
  commit; every commit builds.
- Significant decisions get an ADR in `docs/adr/` (see ADR 0001); scope
  changes go into a PRD in `docs/prd/`.
- Work inside `nix develop`. Before committing run
  `cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`.
- `unsafe` is forbidden workspace-wide.
- Audio callbacks must never block, lock or allocate (ADR 0005, ADR 0006).
- `brabbel-crypto` is security-relevant: keep it byte-compatible with upstream
  Mumble's `CryptStateOCB2` and keep the ported tests green (ADR 0004).
