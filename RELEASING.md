# Releasing Rustier

This guide walks through publishing the `rustier` workspace (`rustier-versions`, `rustier-core`, `rustier-cache`, and `rustier`) to [crates.io](https://crates.io).

> **Important:** Published versions on crates.io are **immutable**—they can never be overwritten or deleted (only yanked). Always test with `--dry-run` before publishing.

---

## 1. One-Time Setup

### crates.io Account & Crate Names
1. Verify that all four crate names are available (or owned by you) on crates.io (`-` and `_` are treated as identical):
   - `rustier-versions`
   - `rustier-core`
   - `rustier-cache`
   - `rustier`
2. Sign in to [crates.io](https://crates.io) with your GitHub account and verify your email address under **Account Settings**.
3. Create an API token under **Account Settings → API Tokens**:
   - Name: e.g. `rustier-release`
   - Scopes: `publish-new` (needed for the first release of each crate) and `publish-update`.

### GitHub Repository Environment (for Automated Releases)
1. In your GitHub repository, open **Settings → Environments** and create an environment named **`release`** (optionally add yourself as a required reviewer).
2. Add an environment secret named **`CARGO_REGISTRY_TOKEN`** containing your crates.io API token.

*(Optional later improvement: once the crates exist on crates.io, you can configure crates.io **Trusted Publishing** with GitHub OIDC in each crate's settings on crates.io instead of a long-lived API token.)*

---

## 2. Preparing a Release

1. Update the version in root [`Cargo.toml`](Cargo.toml):
   - `[workspace.package].version`
   - Internal `[workspace.dependencies]` versions (`rustier-versions`, `rustier-core`, `rustier-cache`)
2. Refresh the standalone consumer after changing the local crate versions.
   Run `cargo test --manifest-path tests/unlocked/Cargo.toml` and include the updated
   `tests/unlocked/Cargo.lock` in the release PR. CI checks this lock with `--locked`.
3. Update [`CHANGELOG.md`](CHANGELOG.md) (move `[Unreleased]` items under the new `[X.Y.Z]` heading with the release date).
4. Run the full local verification suite and packaging dry-run:
   ```sh
   ./scripts/fetch-test-fixtures.sh
   mise run check
   mise run publish-dry-run
   ```
5. Open a PR, wait for all CI checks to pass, and merge into `main`.

---

## 3. Cutting a Release

### Option A: Automated GitHub Actions Release (Recommended)
1. *(Optional)* Run the **`release`** workflow manually from the GitHub Actions tab (**Actions → release → Run workflow**) with `dry_run: true` to confirm the pipeline succeeds cleanly.
2. Create and push the annotated version tag from `main` (matching `Cargo.toml`, e.g. `v0.2.0`):
   ```sh
   git checkout main
   git pull origin main
   git tag -a v0.2.0 -m "v0.2.0"
   git push origin v0.2.0
   ```
3. The `.github/workflows/release.yml` workflow will:
   - Verify the tag matches `[workspace.package].version` and internal `[workspace.dependencies]`.
   - Run formatting, clippy, rustdoc, tests, doctests, and `cargo publish --workspace --dry-run`.
   - Publish all four crates in dependency order (`rustier-versions` → `rustier-core` → `rustier-cache` → `rustier`).
   - Create a GitHub Release with auto-generated release notes.

### Option B: Manual First Publish from Your Machine
If you prefer to publish `0.2.0` manually first:
```sh
cargo login
cargo publish --workspace --dry-run
cargo publish --workspace
```
Then create and push the git tag (`git tag -a v0.2.0 -m "v0.2.0" && git push origin v0.2.0`) and create a GitHub Release (`gh release create v0.2.0 --generate-notes`).

---

## 4. Post-Release Checks & Yanking

1. Confirm all four crates appear on crates.io:
   - `https://crates.io/crates/rustier-versions`
   - `https://crates.io/crates/rustier-core`
   - `https://crates.io/crates/rustier-cache`
   - `https://crates.io/crates/rustier`
2. Check [docs.rs](https://docs.rs) once crates.io finishes indexing to verify API documentation builds cleanly for all four crates.
3. If a published version has a critical bug, do **not** try to republish the same version—publish a patch release (`0.2.1`) and yank the broken version if needed:
   ```sh
   cargo yank --version 0.2.0 -p rustier
   ```
