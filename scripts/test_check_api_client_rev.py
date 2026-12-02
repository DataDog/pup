#!/usr/bin/env python3
"""Unit and integration tests for scripts/check_api_client_rev.py."""

from __future__ import annotations

import contextlib
import io
import pathlib
import subprocess
import sys
import tempfile
import unittest

SCRIPTS_DIR = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS_DIR))

import check_api_client_rev as mod  # noqa: E402


def _git(cwd: pathlib.Path, *args: str) -> str:
    res = subprocess.run(
        ["git", "-C", str(cwd), *args],
        check=True,
        capture_output=True,
        text=True,
    )
    return res.stdout.strip()


def _init_git_repo(path: pathlib.Path, branch: str = "main") -> None:
    path.mkdir(parents=True, exist_ok=True)
    _git(path, "init", "-b", branch)
    _git(path, "config", "user.email", "test@example.com")
    _git(path, "config", "user.name", "Test User")


def _commit_file(repo: pathlib.Path, filename: str, content: str, msg: str) -> str:
    (repo / filename).write_text(content, encoding="utf-8")
    _git(repo, "add", filename)
    _git(repo, "commit", "-m", msg)
    return _git(repo, "rev-parse", "HEAD")


def _cargo_toml(dep_line: str | None = None, rev: str = "") -> str:
    if dep_line is None:
        dep_line = (
            'datadog-api-client = { git = "https://github.com/DataDog/datadog-api-client-rust", '
            f'rev = "{rev}", optional = true, default-features = false }}'
        )
    return (
        '[package]\nname = "pup"\nversion = "0.1.0"\n\n'
        "[dependencies]\n"
        f"{dep_line}\n"
    )


def _cargo_lock(
    rev: str,
    repo_url: str = "https://github.com/DataDog/datadog-api-client-rust",
    query: str | None = None,
) -> str:
    q = f"?rev={rev}" if query is None else query
    return (
        "version = 4\n\n"
        "[[package]]\n"
        'name = "datadog-api-client"\n'
        'version = "0.38.0"\n'
        f'source = "git+{repo_url}{q}#{rev}"\n'
    )


class NormalizeUrlTests(unittest.TestCase):
    def test_canonical_variants_accepted(self) -> None:
        for url in (
            "https://github.com/DataDog/datadog-api-client-rust",
            "https://github.com/DataDog/datadog-api-client-rust.git",
            "https://github.com/datadog/datadog-api-client-rust/",
            "https://GITHUB.COM/DataDog/datadog-api-client-rust.GIT/",
        ):
            self.assertTrue(mod.is_canonical_repo(url), msg=f"expected canonical: {url}")

    def test_non_canonical_urls_rejected(self) -> None:
        for url in (
            "https://github.com/evil/datadog-api-client-rust",
            "http://github.com/DataDog/datadog-api-client-rust",
            "ssh://git@github.com/DataDog/datadog-api-client-rust.git",
            "https://user@github.com/DataDog/datadog-api-client-rust",
            "https://github.com/DataDog/datadog-api-client-rust?foo=bar",
            "https://github.com/DataDog/datadog-api-client-rust#main",
            "file:///tmp/datadog-api-client-rust",
        ):
            self.assertFalse(mod.is_canonical_repo(url), msg=f"expected rejected: {url}")


class ParsingTests(unittest.TestCase):
    def test_extracts_standard_and_target_and_renamed_specs(self) -> None:
        sha1 = "a" * 40
        sha2 = "b" * 40
        toml_text = f"""
[dependencies]
datadog-api-client = {{ git = "https://github.com/DataDog/datadog-api-client-rust", rev = "{sha1}" }}

[target.'cfg(unix)'.dependencies]
dd = {{ package = "datadog-api-client", git = "https://github.com/DataDog/datadog-api-client-rust", rev = "{sha2}" }}
"""
        specs = mod.extract_cargo_toml_specs(toml_text)
        self.assertEqual(len(specs), 2)
        self.assertEqual({s.rev for s in specs}, {sha1, sha2})

    def test_ignores_crates_io_dependency(self) -> None:
        toml_text = '[dependencies]\ndatadog-api-client = "0.38.0"\n'
        self.assertEqual(mod.extract_cargo_toml_specs(toml_text), ())

    def test_invalid_toml_raises(self) -> None:
        with self.assertRaises(mod.CheckError):
            mod.extract_cargo_toml_specs("[dependencies\nbroken")

    def test_invalid_lock_raises(self) -> None:
        with self.assertRaises(mod.CheckError):
            mod.extract_cargo_lock_specs("[[package\nbroken")


class EndToEndCheckTests(unittest.TestCase):
    """End-to-end tests using temporary local git repositories."""

    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp_path = pathlib.Path(self._tmp.name)

        # Build a fake upstream datadog-api-client-rust repository with:
        # - main_c1 (older commit on main)
        # - merged_c (commit on a branch merged into main)
        # - main_c2 (tip of main)
        # - unmerged_c (commit on a feature branch NOT on main)
        upstream_work = self.tmp_path / "upstream-work"
        _init_git_repo(upstream_work, branch="main")
        self.main_c1 = _commit_file(upstream_work, "lib.rs", "v1\n", "main 1")

        _git(upstream_work, "checkout", "-b", "merged-pr")
        self.merged_c = _commit_file(upstream_work, "merged.rs", "m\n", "merged pr")
        _git(upstream_work, "checkout", "main")
        _git(upstream_work, "merge", "--no-ff", "merged-pr", "-m", "merge pr")

        self.main_c2 = _commit_file(upstream_work, "lib.rs", "v2\n", "main 2")

        _git(upstream_work, "checkout", "-b", "datadog-api-spec/generated/9999", self.main_c1)
        self.unmerged_c = _commit_file(
            upstream_work, "unmerged.rs", "u\n", "generated unmerged commit"
        )

        self.upstream_bare = self.tmp_path / "upstream.git"
        subprocess.run(
            ["git", "clone", "--bare", str(upstream_work), str(self.upstream_bare)],
            check=True,
            capture_output=True,
        )
        _git(self.upstream_bare, "config", "uploadpack.allowFilter", "true")
        self.upstream_url = f"file://{self.upstream_bare}"

        # Build a fake pup repository with base commit pinned to main_c1
        self.pup_repo = self.tmp_path / "pup"
        _init_git_repo(self.pup_repo, branch="main")
        (self.pup_repo / "Cargo.toml").write_text(_cargo_toml(rev=self.main_c1), encoding="utf-8")
        (self.pup_repo / "Cargo.lock").write_text(_cargo_lock(self.main_c1), encoding="utf-8")
        _git(self.pup_repo, "add", "Cargo.toml", "Cargo.lock")
        _git(self.pup_repo, "commit", "-m", "base commit")
        self.base_sha = _git(self.pup_repo, "rev-parse", "HEAD")

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def _run_check(
        self,
        base_ref: str | None = None,
        git_remote: str | None = None,
    ) -> tuple[bool, str]:
        return mod.check_repository(
            repo_dir=self.pup_repo,
            base_ref=base_ref,
            git_remote=git_remote or self.upstream_url,
            branch="main",
        )

    # --- Positive tests ---

    def test_bump_to_main_tip_passes(self) -> None:
        (self.pup_repo / "Cargo.toml").write_text(_cargo_toml(rev=self.main_c2), encoding="utf-8")
        (self.pup_repo / "Cargo.lock").write_text(_cargo_lock(self.main_c2), encoding="utf-8")
        ok, msg = self._run_check(base_ref=self.base_sha)
        self.assertTrue(ok, msg=msg)
        self.assertIn(self.main_c2, msg)

    def test_bump_to_older_main_commit_and_merged_pr_commit_passes(self) -> None:
        (self.pup_repo / "Cargo.toml").write_text(_cargo_toml(rev=self.merged_c), encoding="utf-8")
        (self.pup_repo / "Cargo.lock").write_text(_cargo_lock(self.merged_c), encoding="utf-8")
        ok, msg = self._run_check(base_ref=self.base_sha)
        self.assertTrue(ok, msg=msg)

    def test_short_sha_on_main_passes(self) -> None:
        short = self.main_c2[:12]
        (self.pup_repo / "Cargo.toml").write_text(_cargo_toml(rev=short), encoding="utf-8")
        (self.pup_repo / "Cargo.lock").write_text(
            _cargo_lock(self.main_c2, query=f"?rev={short}"), encoding="utf-8"
        )
        ok, msg = self._run_check(base_ref=self.base_sha)
        self.assertTrue(ok, msg=msg)

    def test_unchanged_dependency_skips_remote_check(self) -> None:
        # Modify an unrelated field in Cargo.toml; dependency is unchanged so an
        # unreachable git_remote must never be contacted.
        (self.pup_repo / "README.md").write_text("hello\n", encoding="utf-8")
        ok, msg = self._run_check(
            base_ref=self.base_sha,
            git_remote="file:///nonexistent/should-not-be-cloned.git",
        )
        self.assertTrue(ok, msg=msg)
        self.assertIn("unchanged", msg)

    def test_no_base_ref_verifies_current_pin(self) -> None:
        ok, msg = self._run_check(base_ref=None)
        self.assertTrue(ok, msg=msg)
        self.assertIn(self.main_c1, msg)

    def test_branch_main_with_main_lock_commit_passes(self) -> None:
        dep = (
            'datadog-api-client = { git = "https://github.com/DataDog/datadog-api-client-rust", '
            'branch = "main" }'
        )
        (self.pup_repo / "Cargo.toml").write_text(_cargo_toml(dep_line=dep), encoding="utf-8")
        (self.pup_repo / "Cargo.lock").write_text(
            _cargo_lock(self.main_c2, query="?branch=main"), encoding="utf-8"
        )
        ok, msg = self._run_check(base_ref=self.base_sha)
        self.assertTrue(ok, msg=msg)

    def test_switch_to_crates_io_passes(self) -> None:
        (self.pup_repo / "Cargo.toml").write_text(
            _cargo_toml(dep_line='datadog-api-client = "0.38.0"'), encoding="utf-8"
        )
        (self.pup_repo / "Cargo.lock").write_text(
            'version = 4\n\n[[package]]\nname = "datadog-api-client"\n'
            'version = "0.38.0"\n'
            'source = "registry+https://github.com/rust-lang/crates.io-index"\n',
            encoding="utf-8",
        )
        ok, msg = self._run_check(base_ref=self.base_sha)
        self.assertTrue(ok, msg=msg)

    # --- Negative tests ---

    def test_bump_to_unmerged_branch_commit_fails(self) -> None:
        (self.pup_repo / "Cargo.toml").write_text(
            _cargo_toml(rev=self.unmerged_c), encoding="utf-8"
        )
        (self.pup_repo / "Cargo.lock").write_text(
            _cargo_lock(self.unmerged_c), encoding="utf-8"
        )
        ok, msg = self._run_check(base_ref=self.base_sha)
        self.assertFalse(ok, msg="expected unmerged commit to fail")
        self.assertIn(self.unmerged_c, msg)
        self.assertIn("not on the 'main' branch", msg)

    def test_cargo_toml_on_main_but_cargo_lock_on_unmerged_commit_fails(self) -> None:
        (self.pup_repo / "Cargo.toml").write_text(_cargo_toml(rev=self.main_c2), encoding="utf-8")
        (self.pup_repo / "Cargo.lock").write_text(
            _cargo_lock(self.unmerged_c), encoding="utf-8"
        )
        ok, msg = self._run_check(base_ref=self.base_sha)
        self.assertFalse(ok, msg="expected unmerged Cargo.lock commit to fail")
        self.assertIn("Cargo.lock", msg)
        self.assertIn(self.unmerged_c, msg)

    def test_nonexistent_commit_fails(self) -> None:
        fake_sha = "deadbeef" * 5
        (self.pup_repo / "Cargo.toml").write_text(_cargo_toml(rev=fake_sha), encoding="utf-8")
        (self.pup_repo / "Cargo.lock").write_text(_cargo_lock(fake_sha), encoding="utf-8")
        ok, msg = self._run_check(base_ref=self.base_sha)
        self.assertFalse(ok, msg="expected nonexistent commit to fail")
        self.assertIn(fake_sha, msg)

    def test_non_main_branch_in_cargo_toml_fails(self) -> None:
        dep = (
            'datadog-api-client = { git = "https://github.com/DataDog/datadog-api-client-rust", '
            'branch = "datadog-api-spec/generated/9999" }'
        )
        (self.pup_repo / "Cargo.toml").write_text(_cargo_toml(dep_line=dep), encoding="utf-8")
        with self.assertRaises(mod.CheckError) as ctx:
            self._run_check(base_ref=self.base_sha)
        self.assertIn("pins branch", str(ctx.exception))

    def test_fork_repo_url_fails(self) -> None:
        dep = (
            'datadog-api-client = { git = "https://github.com/someone-else/datadog-api-client-rust", '
            f'rev = "{self.main_c2}" }}'
        )
        (self.pup_repo / "Cargo.toml").write_text(_cargo_toml(dep_line=dep), encoding="utf-8")
        with self.assertRaises(mod.CheckError) as ctx:
            self._run_check(base_ref=self.base_sha)
        self.assertIn("expected", str(ctx.exception))

    def test_non_sha_rev_fails(self) -> None:
        (self.pup_repo / "Cargo.toml").write_text(
            _cargo_toml(rev="--upload-pack=evil"), encoding="utf-8"
        )
        with self.assertRaises(mod.CheckError) as ctx:
            self._run_check(base_ref=self.base_sha)
        self.assertIn("non-SHA rev", str(ctx.exception))

    def test_branch_main_without_cargo_lock_fails(self) -> None:
        dep = (
            'datadog-api-client = { git = "https://github.com/DataDog/datadog-api-client-rust", '
            'branch = "main" }'
        )
        (self.pup_repo / "Cargo.toml").write_text(_cargo_toml(dep_line=dep), encoding="utf-8")
        (self.pup_repo / "Cargo.lock").unlink()
        with self.assertRaises(mod.CheckError) as ctx:
            self._run_check(base_ref=self.base_sha)
        self.assertIn("Cargo.lock has no locked git commit", str(ctx.exception))

    def test_invalid_base_ref_fails(self) -> None:
        with self.assertRaises(mod.CheckError):
            self._run_check(base_ref="0" * 40)

    def test_cli_exit_codes(self) -> None:
        # Passing exit code 0
        (self.pup_repo / "Cargo.toml").write_text(_cargo_toml(rev=self.main_c2), encoding="utf-8")
        (self.pup_repo / "Cargo.lock").write_text(_cargo_lock(self.main_c2), encoding="utf-8")
        stdout_ok, stderr_ok = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(stdout_ok), contextlib.redirect_stderr(stderr_ok):
            rc_ok = mod.main(
                [
                    "--repo-dir",
                    str(self.pup_repo),
                    "--base",
                    self.base_sha,
                    "--git-remote",
                    self.upstream_url,
                ]
            )
        self.assertEqual(rc_ok, 0)
        self.assertIn(self.main_c2, stdout_ok.getvalue())
        self.assertEqual(stderr_ok.getvalue(), "")

        # Failing exit code 1
        (self.pup_repo / "Cargo.toml").write_text(
            _cargo_toml(rev=self.unmerged_c), encoding="utf-8"
        )
        (self.pup_repo / "Cargo.lock").write_text(
            _cargo_lock(self.unmerged_c), encoding="utf-8"
        )
        stdout_fail, stderr_fail = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(stdout_fail), contextlib.redirect_stderr(stderr_fail):
            rc_fail = mod.main(
                [
                    "--repo-dir",
                    str(self.pup_repo),
                    "--base",
                    self.base_sha,
                    "--git-remote",
                    self.upstream_url,
                ]
            )
        self.assertEqual(rc_fail, 1)
        self.assertEqual(stdout_fail.getvalue(), "")
        self.assertIn(self.unmerged_c, stderr_fail.getvalue())


if __name__ == "__main__":
    unittest.main()
