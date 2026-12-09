"""Create a disposable Git worktree for Unstaged's review checks."""

import argparse
import json
import os
from pathlib import Path
import subprocess


def create_fixture(root: Path) -> None:
    repository_vars = subprocess.check_output(
        ["git", "rev-parse", "--local-env-vars"], text=True
    ).splitlines()
    root.mkdir()
    git_env = {
        **os.environ,
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_AUTHOR_DATE": "2026-01-15T12:00:00Z",
        "GIT_COMMITTER_DATE": "2026-01-15T12:00:00Z",
    }
    for name in repository_vars:
        git_env.pop(name, None)

    def git(*args: str) -> bytes:
        return subprocess.check_output(["git", "-C", str(root), *args], env=git_env)

    def write(path: str, content: str) -> None:
        (root / path).write_text(content, encoding="utf-8", newline="\n")

    git("init", "--quiet", "--initial-branch=main", "--template=")
    git("config", "core.autocrlf", "false")
    (root / "src").mkdir()
    write(".gitignore", "/scratch.txt\n")
    write(
        "tsconfig.json",
        json.dumps({
            "compilerOptions": {
                "module": "ESNext",
                "moduleResolution": "Bundler",
                "target": "ES2022",
                "paths": {"@app/*": ["./src/*"]},
            },
            "include": ["src/**/*.ts"],
        }, indent=2) + "\n",
    )
    write("src/policy.ts", "export const retryLimit = 3;\n")
    retry = 'import { retryLimit } from "@app/policy";\n\nexport const retries = retryLimit;\n'
    staged_retry = retry.replace("= retryLimit", "= retryLimit + 1")
    write("src/retry.ts", retry)
    write("reverted.txt", "baseline\n")
    write("stat-only.txt", "unchanged\n")
    git("add", "--", ".")
    git(
        "-c", "user.name=Unstaged Fixture",
        "-c", "user.email=fixture@example.invalid",
        "-c", "commit.gpgSign=false",
        "commit", "--quiet", "-m", "Set retry defaults",
    )

    write("src/retry.ts", staged_retry)
    write("reverted.txt", "different staged content\n")
    git("add", "--", "src/retry.ts", "reverted.txt")
    write("reverted.txt", "baseline\n")
    write(
        "src/retry.ts",
        staged_retry.replace("export const", "// Retry budget for transient errors 🔁\nexport const"),
    )
    stat_only = root / "stat-only.txt"
    original_times = stat_only.stat()
    os.utime(
        stat_only,
        ns=(original_times.st_atime_ns, original_times.st_mtime_ns + 30_000_000_000),
    )
    write("src/local note.txt", "Document when the retry budget is exhausted.\n")
    write("scratch.txt", "Ignored scratch file.\n")

    index = (root / ".git/index").read_bytes()
    head = (root / ".git/HEAD").read_bytes()
    options = ("--no-optional-locks", "-c", "diff.autoRefreshIndex=false", "-c", "core.fsmonitor=false")
    tracked = git(*options, "diff", "--no-ext-diff", "--no-textconv", "--numstat", "-z", "HEAD")
    untracked = git(*options, "ls-files", "--others", "--exclude-standard", "-z")
    if tracked != b"2\t1\tsrc/retry.ts\x00" or untracked != b"src/local note.txt\x00":
        raise RuntimeError(f"Unexpected review scope: {tracked=!r} {untracked=!r}")
    if index != (root / ".git/index").read_bytes() or head != (root / ".git/HEAD").read_bytes():
        raise RuntimeError("The Git review commands changed the index or HEAD")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="new directory in an existing parent")
    args = parser.parse_args()
    try:
        create_fixture(args.directory.absolute())
    except FileExistsError as error:
        parser.error(str(error))
    print(args.directory.absolute())
