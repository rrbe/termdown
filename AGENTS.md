# termdown — Project Instructions

## Build / lint / test must go through the Makefile

This project uses a `Makefile` as the **single source of truth** for build, format, lint, and test commands. CI (`.github/workflows/ci.yml`) invokes the same targets, so anything that passes locally via `make` will pass CI.

**Do not** invoke `cargo fmt`, `cargo clippy`, `cargo build`, or `cargo test` directly when verifying work. Always go through the Makefile so flags stay consistent with CI (e.g. `clippy --all-targets -- -D warnings`).

### Targets

- `make fmt` — auto-format all code
- `make fmt-check` — formatting gate (CI uses this)
- `make lint` — clippy with warnings-as-errors (CI uses this)
- `make test` — run the test suite
- `make build` — `cargo build --all-targets`
- `make check` — `fmt-check` + `lint` + `test` (run this before declaring work done or pushing)
- `make all` — `fmt` + `check` + `build`
- `make coverage` — local test-coverage summary via `cargo-llvm-cov` (also `coverage-html` / `coverage-lcov`; on-demand, not a CI gate, not part of `make check`)

### Required workflow before finishing any code change

1. Make your edits.
2. Run `make fmt` to auto-format.
3. Run `make check` and ensure it exits clean.
4. Only then report the task as complete.

If `make check` fails, fix the underlying issue — do not bypass with `#[allow(...)]` or `--no-verify` unless the user explicitly asks for it.

### When you add a new build/lint/test command

Add it as a Makefile target first, then reference the target from CI. Never let CI and local commands diverge.

## Git workflow

**Do not commit or push to `master` directly.** All changes land on `master` via PR merges. For any code or docs change:

1. Create a feature branch (e.g. `feat/...`, `fix/...`, `docs/...`).
2. Commit there, push the branch, open a PR.
3. Never run `git commit` while `HEAD` is on `master`, and never run `git push origin master` — even for "small" doc tweaks. Committing to local master (even without pushing) tends to contaminate the merge base of later feature branches.

If you notice you're on `master` with uncommitted changes, stash them, switch to a new branch, and pop the stash before committing.

### Local builds, version bumps, and releases

**Local build and install.** Use the version declared by the requested revision. Run `make build-release`, install the binary, and verify it with `termdown --version`.

**Version bump.** Fetch `origin` and check `Cargo.toml` on `origin/master`. If it declares the requested version, the bump is complete. Otherwise, use a standalone version PR, reusing any open bump PR for the same version.

1. Once the changes intended for the version have merged, sync `master` with `git pull --ff-only` and create `chore/bump-X.Y.Z` from it.
2. Set the version in `Cargo.toml`, refresh `Cargo.lock` with `make build`, and rename the `CHANGELOG.md` `[Unreleased]` section to `[X.Y.Z] - YYYY-MM-DD`.
3. Commit `chore: bump version to X.Y.Z`, push the branch, and open the PR. Squash-merge it once CI passes.

**Release.** For a publish request, push an annotated `vX.Y.Z` tag on the commit that merged the version bump into `master`.

```sh
git tag -a vX.Y.Z -m "termdown X.Y.Z" BUMP_COMMIT_SHA
git push origin vX.Y.Z
```

The tag triggers two independent workflows. Verify that `release.yml` creates the GitHub Release with its archives, checksums, and installers, and that `publish-crate.yml` publishes `X.Y.Z` to crates.io.
