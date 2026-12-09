# Contributing

Use a synthetic Git fixture for bugs, tests, and screenshots. Include whether the worktree is on Windows or inside WSL, along with relevant Git, distro, and language-server versions. A minimal patch or steps to generate a reproduction are enough for most reports.

Read the [architecture guide](docs/architecture.md) before changing behavior. Run `cargo fmt --all -- --check` and `cargo test --locked`. The [implementation plan](docs/implementation-plan.md) documents the Windows build from WSL and the interactive release checks.

For a Git review fixture, run `python3 tests/create_review_fixture.py <new-directory>`. For language changes, see the [pack build instructions](packs/README.md) and [language fixtures](tests/language-packs/README.md).
