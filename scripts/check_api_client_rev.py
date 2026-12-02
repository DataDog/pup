#!/usr/bin/env python3
"""Verify that the datadog-api-client git dependency points to a commit on main.

Used in GitHub Actions to fail PRs that bump the datadog-api-client dependency
in Cargo.toml or Cargo.lock to a commit that is not on the `main` branch of
DataDog/datadog-api-client-rust.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib
from urllib.parse import parse_qs, urlsplit

PACKAGE_NAME = "datadog-api-client"
CANONICAL_REPO_URL = "https://github.com/DataDog/datadog-api-client-rust"
DEFAULT_GIT_REMOTE = "https://github.com/DataDog/datadog-api-client-rust.git"
DEFAULT_BRANCH = "main"

FULL_SHA_RE = re.compile(r"^[0-9a-fA-F]{40}$")
SHA_RE = re.compile(r"^[0-9a-fA-F]{7,40}$")


class CheckError(Exception):
    """Raised when the datadog-api-client pin check fails."""


@dataclass(frozen=True, order=True)
class TomlGitSpec:
    location: str
    git: str
    rev: str | None = None
    branch: str | None = None
    tag: str | None = None


@dataclass(frozen=True, order=True)
class LockGitSpec:
    repo_url: str
    commit: str
    rev: str | None = None
    branch: str | None = None
    tag: str | None = None


def normalize_repo_url(url: str) -> str | None:
    """Normalize an HTTPS git repository URL for comparison."""
    parts = urlsplit(url.strip())
    if parts.scheme.lower() != "https" or not parts.netloc:
        return None
    if parts.username or parts.password or parts.query or parts.fragment:
        return None
    path = parts.path.rstrip("/")
    if path.lower().endswith(".git"):
        path = path[:-4]
    if not path:
        return None
    return f"https://{parts.netloc.lower()}{path.lower()}"


CANONICAL_REPO_KEY = normalize_repo_url(CANONICAL_REPO_URL)


def is_canonical_repo(url: str) -> bool:
    """Return True if url refers to DataDog/datadog-api-client-rust over HTTPS."""
    normalized = normalize_repo_url(url)
    return normalized is not None and normalized == CANONICAL_REPO_KEY


def _optional_str(entry: dict[str, object], key: str, location: str) -> str | None:
    if key not in entry:
        return None
    value = entry[key]
    if not isinstance(value, str) or not value.strip():
        raise CheckError(
            f"{PACKAGE_NAME} in Cargo.toml ({location}) has invalid '{key}' value: {value!r}"
        )
    return value.strip()


def _collect_dep_table(
    table: object, location: str, specs: list[TomlGitSpec]
) -> None:
    if not isinstance(table, dict):
        return
    for dep_key, entry in table.items():
        if not isinstance(entry, dict):
            continue
        pkg_name = entry.get("package", dep_key)
        if pkg_name != PACKAGE_NAME:
            continue
        if "git" not in entry:
            continue
        git_url = _optional_str(entry, "git", location)
        assert git_url is not None
        specs.append(
            TomlGitSpec(
                location=location,
                git=git_url,
                rev=_optional_str(entry, "rev", location),
                branch=_optional_str(entry, "branch", location),
                tag=_optional_str(entry, "tag", location),
            )
        )


def extract_cargo_toml_specs(toml_text: str) -> tuple[TomlGitSpec, ...]:
    """Extract all git dependency entries for datadog-api-client from Cargo.toml."""
    try:
        data = tomllib.loads(toml_text)
    except tomllib.TOMLDecodeError as exc:
        raise CheckError(f"failed to parse Cargo.toml: {exc}") from exc

    specs: list[TomlGitSpec] = []
    for section in ("dependencies", "dev-dependencies", "build-dependencies"):
        _collect_dep_table(data.get(section), section, specs)

    workspace = data.get("workspace")
    if isinstance(workspace, dict):
        _collect_dep_table(
            workspace.get("dependencies"), "workspace.dependencies", specs
        )

    targets = data.get("target")
    if isinstance(targets, dict):
        for cfg, target_table in targets.items():
            if not isinstance(target_table, dict):
                continue
            for section in ("dependencies", "dev-dependencies", "build-dependencies"):
                _collect_dep_table(
                    target_table.get(section), f"target.{cfg}.{section}", specs
                )

    patches = data.get("patch")
    if isinstance(patches, dict):
        for source_name, patch_table in patches.items():
            _collect_dep_table(patch_table, f"patch.{source_name}", specs)

    return tuple(sorted(specs))


def extract_cargo_lock_specs(lock_text: str) -> tuple[LockGitSpec, ...]:
    """Extract all git package entries for datadog-api-client from Cargo.lock."""
    try:
        data = tomllib.loads(lock_text)
    except tomllib.TOMLDecodeError as exc:
        raise CheckError(f"failed to parse Cargo.lock: {exc}") from exc

    packages = data.get("package", [])
    if not isinstance(packages, list):
        raise CheckError("unexpected Cargo.lock format: 'package' is not a list")

    specs: list[LockGitSpec] = []
    for pkg in packages:
        if not isinstance(pkg, dict) or pkg.get("name") != PACKAGE_NAME:
            continue
        source = pkg.get("source")
        if not isinstance(source, str) or not source.startswith("git+"):
            continue
        raw_url = source[len("git+") :]
        parts = urlsplit(raw_url)
        repo_url = f"{parts.scheme}://{parts.netloc}{parts.path}"
        query = parse_qs(parts.query)
        specs.append(
            LockGitSpec(
                repo_url=repo_url,
                commit=parts.fragment,
                rev=query.get("rev", [None])[0],
                branch=query.get("branch", [None])[0],
                tag=query.get("tag", [None])[0],
            )
        )

    return tuple(sorted(specs))


def _run_git(
    args: list[str], cwd: Path | None = None
) -> subprocess.CompletedProcess[str]:
    env = {**os.environ, "GIT_TERMINAL_PROMPT": "0"}
    return subprocess.run(
        ["git", *args],
        cwd=str(cwd) if cwd is not None else None,
        capture_output=True,
        text=True,
        env=env,
        check=False,
    )


def verify_git_ref(repo_dir: Path, ref: str) -> None:
    """Verify that a git ref resolves to a commit in repo_dir."""
    if not ref or ref.startswith("-"):
        raise CheckError(f"invalid git base ref: {ref!r}")
    res = _run_git(["rev-parse", "--verify", "--quiet", f"{ref}^{{commit}}"], cwd=repo_dir)
    if res.returncode != 0:
        raise CheckError(
            f"base git ref '{ref}' could not be resolved; ensure it is fetched locally"
        )


def read_git_file(repo_dir: Path, ref: str, rel_path: str) -> str | None:
    """Read rel_path at git ref, returning None if the file did not exist at ref."""
    exists = _run_git(["cat-file", "-e", f"{ref}:{rel_path}"], cwd=repo_dir)
    if exists.returncode != 0:
        return None
    res = _run_git(["show", f"{ref}:{rel_path}"], cwd=repo_dir)
    if res.returncode != 0:
        raise CheckError(
            f"failed to read {rel_path} at ref '{ref}': {res.stderr.strip()}"
        )
    return res.stdout


def collect_commits_to_verify(
    toml_specs: tuple[TomlGitSpec, ...],
    lock_specs: tuple[LockGitSpec, ...],
    target_branch: str,
) -> dict[str, list[str]]:
    """Validate git specs and return {commit_sha_lower: [source_labels]}."""
    commits: dict[str, list[str]] = {}

    def record(sha: str, label: str) -> None:
        commits.setdefault(sha.lower(), []).append(label)

    for spec in toml_specs:
        label = f"Cargo.toml ({spec.location})"
        if not is_canonical_repo(spec.git):
            raise CheckError(
                f"{PACKAGE_NAME} in {label} points to '{spec.git}', "
                f"expected '{CANONICAL_REPO_URL}'"
            )
        if spec.branch is not None and spec.branch != target_branch:
            raise CheckError(
                f"{PACKAGE_NAME} in {label} pins branch '{spec.branch}', "
                f"expected commits on '{target_branch}'"
            )
        if spec.rev is not None:
            if not SHA_RE.match(spec.rev):
                raise CheckError(
                    f"{PACKAGE_NAME} in {label} has non-SHA rev '{spec.rev}'; "
                    f"pin a commit SHA on '{target_branch}'"
                )
            record(spec.rev, label)
        elif not lock_specs:
            raise CheckError(
                f"{PACKAGE_NAME} in {label} does not specify 'rev' and "
                f"Cargo.lock has no locked git commit to verify"
            )

    for lock in lock_specs:
        label = "Cargo.lock"
        if not is_canonical_repo(lock.repo_url):
            raise CheckError(
                f"{PACKAGE_NAME} in {label} points to '{lock.repo_url}', "
                f"expected '{CANONICAL_REPO_URL}'"
            )
        if lock.branch is not None and lock.branch != target_branch:
            raise CheckError(
                f"{PACKAGE_NAME} in {label} pins branch '{lock.branch}', "
                f"expected commits on '{target_branch}'"
            )
        if not FULL_SHA_RE.match(lock.commit):
            raise CheckError(
                f"{PACKAGE_NAME} in {label} has invalid locked commit '{lock.commit}'"
            )
        record(lock.commit, label)
        if lock.rev is not None:
            if not SHA_RE.match(lock.rev):
                raise CheckError(
                    f"{PACKAGE_NAME} in {label} has non-SHA rev query '{lock.rev}'"
                )
            if not lock.commit.lower().startswith(lock.rev.lower()):
                record(lock.rev, f"{label} (rev query)")

    return commits


def fetch_branch_commits(git_remote: str, branch: str) -> set[str]:
    """Fetch commit SHAs reachable from branch in git_remote via a treeless bare clone."""
    if not branch or branch.startswith("-"):
        raise CheckError(f"invalid branch name: {branch!r}")
    if not git_remote or git_remote.startswith("-"):
        raise CheckError(f"invalid git remote: {git_remote!r}")

    with tempfile.TemporaryDirectory(prefix="datadog-api-client-check-") as tmp:
        bare_dir = Path(tmp) / "repo.git"
        clone_res = _run_git(
            [
                "clone",
                "--bare",
                "--filter=tree:0",
                "--single-branch",
                "--branch",
                branch,
                "--no-tags",
                "--",
                git_remote,
                str(bare_dir),
            ]
        )
        if clone_res.returncode != 0:
            raise CheckError(
                f"failed to fetch branch '{branch}' from {git_remote}: "
                f"{clone_res.stderr.strip()}"
            )

        rev_list_res = _run_git(
            ["--git-dir", str(bare_dir), "rev-list", f"refs/heads/{branch}"]
        )
        if rev_list_res.returncode != 0:
            raise CheckError(
                f"failed to list commits on '{branch}': {rev_list_res.stderr.strip()}"
            )
        return {line.strip().lower() for line in rev_list_res.stdout.splitlines() if line.strip()}


def verify_commits_on_branch(
    commits: dict[str, list[str]],
    branch_commits: set[str],
    branch: str,
) -> list[str]:
    """Return error messages for any commit not uniquely present in branch_commits."""
    errors: list[str] = []
    for sha, sources in commits.items():
        source_desc = ", ".join(dict.fromkeys(sources))
        if len(sha) == 40:
            if sha not in branch_commits:
                errors.append(
                    f"commit {sha} (from {source_desc}) is not on the '{branch}' branch "
                    f"of {CANONICAL_REPO_URL}"
                )
        else:
            matches = [c for c in branch_commits if c.startswith(sha)]
            if not matches:
                errors.append(
                    f"commit {sha} (from {source_desc}) is not on the '{branch}' branch "
                    f"of {CANONICAL_REPO_URL}"
                )
            elif len(matches) > 1:
                errors.append(
                    f"short commit {sha} (from {source_desc}) is ambiguous on '{branch}'; "
                    f"pin the full 40-character commit SHA"
                )
    return errors


def check_repository(
    repo_dir: Path,
    base_ref: str | None = None,
    git_remote: str = DEFAULT_GIT_REMOTE,
    branch: str = DEFAULT_BRANCH,
) -> tuple[bool, str]:
    """Check that any (or bumped) datadog-api-client git commit is on branch."""
    cargo_toml_path = repo_dir / "Cargo.toml"
    cargo_lock_path = repo_dir / "Cargo.lock"

    if not cargo_toml_path.is_file():
        raise CheckError(f"Cargo.toml not found in {repo_dir}")

    head_toml_specs = extract_cargo_toml_specs(cargo_toml_path.read_text(encoding="utf-8"))
    head_lock_specs = (
        extract_cargo_lock_specs(cargo_lock_path.read_text(encoding="utf-8"))
        if cargo_lock_path.is_file()
        else ()
    )

    if base_ref is not None:
        verify_git_ref(repo_dir, base_ref)
        base_toml_text = read_git_file(repo_dir, base_ref, "Cargo.toml")
        base_lock_text = read_git_file(repo_dir, base_ref, "Cargo.lock")
        base_toml_specs = (
            extract_cargo_toml_specs(base_toml_text) if base_toml_text is not None else ()
        )
        base_lock_specs = (
            extract_cargo_lock_specs(base_lock_text) if base_lock_text is not None else ()
        )
        if (base_toml_specs, base_lock_specs) == (head_toml_specs, head_lock_specs):
            return (
                True,
                f"{PACKAGE_NAME} dependency unchanged compared to base {base_ref}; "
                f"skipping '{branch}' branch check.",
            )

    if not head_toml_specs and not head_lock_specs:
        return (
            True,
            f"{PACKAGE_NAME} is not configured as a git dependency; nothing to check.",
        )

    commits = collect_commits_to_verify(head_toml_specs, head_lock_specs, branch)
    branch_commits = fetch_branch_commits(git_remote, branch)
    errors = verify_commits_on_branch(commits, branch_commits, branch)
    if errors:
        detail = "\n".join(f"  - {err}" for err in errors)
        return (
            False,
            f"ERROR: {PACKAGE_NAME} dependency check failed:\n{detail}\n"
            f"Wait for the corresponding {CANONICAL_REPO_URL} PR to merge into "
            f"'{branch}' and pin Cargo.toml/Cargo.lock to a commit on '{branch}'.",
        )

    verified = ", ".join(
        f"{sha} ({', '.join(dict.fromkeys(sources))})"
        for sha, sources in commits.items()
    )
    return (
        True,
        f"Verified {PACKAGE_NAME} commit(s) on '{branch}' of {CANONICAL_REPO_URL}: {verified}",
    )


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Verify that the datadog-api-client git dependency commit is on the "
            "main branch of DataDog/datadog-api-client-rust."
        )
    )
    parser.add_argument(
        "--repo-dir",
        type=Path,
        default=Path.cwd(),
        help="Path to the repository containing Cargo.toml/Cargo.lock (default: cwd).",
    )
    parser.add_argument(
        "--base",
        dest="base_ref",
        default=None,
        help=(
            "Optional git ref for PR base. If datadog-api-client is unchanged "
            "relative to --base, skip the remote branch check."
        ),
    )
    parser.add_argument(
        "--git-remote",
        default=DEFAULT_GIT_REMOTE,
        help=f"Git remote URL to fetch the branch history from (default: {DEFAULT_GIT_REMOTE}).",
    )
    parser.add_argument(
        "--branch",
        default=DEFAULT_BRANCH,
        help=f"Branch name that commits must belong to (default: {DEFAULT_BRANCH}).",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        ok, message = check_repository(
            repo_dir=args.repo_dir,
            base_ref=args.base_ref,
            git_remote=args.git_remote,
            branch=args.branch,
        )
    except CheckError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1

    stream = sys.stdout if ok else sys.stderr
    print(message, file=stream)
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
