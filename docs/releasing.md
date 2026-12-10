# GitHub release process

The first public milestone for Unstaged is a preview release for Windows x64. Developers can still build on Linux. Keep the executable portable and distribute optional Wasm language packs as separate release assets. The release workflow leaves a draft for review.

## Before the first push

1. Use `Mesya82/unstaged` for the public repository. Unstaged's own code is licensed under [GPL-3.0-only](../LICENSE). Confirm who owns the rights to publish the code.
2. Audit the source and Git history to be uploaded for credentials, private paths, proprietary material, and test data. Review the contents of the first push. If Git history is unavailable, confirm whether to publish a clean source snapshot with a new initial commit.
3. Configure the public repository with `main` as its default branch, GitHub Issues, and read-only workflow permissions by default. Require the build checks on changes to `main` once they have run at least once. Restrict release tags to maintainers. Enable private security reports and immutable releases where available. [Secure use of GitHub Actions](https://docs.github.com/en/actions/reference/security/secure-use) · [Immutable releases](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases)

## Continuous integration

[Build and verify](../.github/workflows/ci.yml) runs on pull requests, pushes to `main`, and manual dispatch. Linux runs formatting and the Rust suite. An Ubuntu job builds and verifies the Wasm ZIPs using the pinned WASI SDK. Windows runs the native x64 MSVC release build and Rust suite and loads the generated packs in runtime tests. The native Windows SDK compiles the shaders used by GPUI. Each run produces a downloadable executable and the three pack ZIPs. [GitHub-hosted runner images](https://github.com/actions/runner-images)

The default jobs cover Git parsing and real repository fixtures, pack loading, the Bash side of the WSL bridge, and first Wasm initialization on Windows. The interactive D3D11 and WSL 2 review checks and real language-server navigation run on a qualified Windows/WSL setup before publishing. [UI and platform checks](implementation-plan.md#automated-ui-verification) · [Language fixtures](../tests/language-packs/README.md)

## Draft a preview

1. Merge the final source and set `Cargo.toml` to the intended release version. Use a matching tag such as `v0.1.0-alpha.1` for the first preview.
2. Push the version tag for a commit on `main`. [Draft release](../.github/workflows/release.yml) validates the tag and downloads artifacts from successful `main` CI for that exact commit. If those artifacts are unavailable, it runs CI at the tag. The draft includes the portable Windows ZIP, separate Wasm packs, `unstaged-source.tar.gz`, and `SHA256SUMS`. The source archive contains the tagged source tree and locked Cargo dependency sources. Tags with a prerelease suffix are marked as prereleases. [GitHub release drafts](https://docs.github.com/en/repositories/releasing-projects-on-github/managing-releases-in-a-repository)
3. Download the draft assets and verify the checksums. Extract the application ZIP, open a native Git worktree and a WSL worktree, then check first highlighting, hunk navigation, comments and clipboard, and language navigation with an approved installed server. Record the results against the draft asset digests.
4. Review the draft, its install notes, and platform qualification before publication. Provide access to the exact build's Corresponding Source alongside the executable download, including the required dependency sources and build scripts. Keep the build's Authenticode status explicit. If using a signing credential in a later release, sign before generating final digests and qualify that exact signed executable. [GPLv3, sections 1 and 6](../LICENSE)

The release packager generates `pack-catalog-v2.json` from the pack ZIPs and includes it in `SHA256SUMS`. Publish the catalog and its ZIPs as assets on the same release so the Languages panel can discover them. [Official downloads](language-pack-download-plan.md)
