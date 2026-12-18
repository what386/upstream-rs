#!/usr/bin/env python3
"""Exercise mutating commands that update local upstream state."""

from __future__ import annotations

from contextlib import closing
import json
import os
import sqlite3
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from tests.framework.commands import read_json, run_upstream, run_upstream_json, run_upstream_result
from tests.framework.environment import FAKEHOME, ROOT, reset_fakehome
from tests.framework.packages import package_from_list


PACKAGE = "fixture-tool"


def seed_installed_package() -> None:
    # Initialize the schema through the CLI before seeding an installed package.
    run_upstream("list", "--json")
    database_path = FAKEHOME / ".upstream" / "metadata" / "packages.db"
    fixture = ROOT / "tests" / "fixtures" / "storage" / "installed-fixture-tool.sql"
    with closing(sqlite3.connect(database_path)) as database:
        database.executescript(fixture.read_text(encoding="utf-8"))


def scenario() -> None:
    reset_fakehome()

    # Config and auth updates persist through their respective read paths, and
    # --yes makes the reset operations suitable for unattended integration runs.
    run_upstream("config", "set", "download.low_threads=3")
    config = run_upstream("config", "get", "download.low_threads").stdout
    assert "download.low_threads" in config and "3" in config, config
    run_upstream("--yes", "config", "reset")
    config = run_upstream("config", "get", "download.low_threads").stdout
    assert "download.low_threads" in config and "2" in config, config

    run_upstream("auth", "set", "github.api_token=test-token")
    auth = run_upstream("auth", "get", "github.api_token").stdout
    assert "github.api_token" in auth and "test-token" in auth, auth
    run_upstream("--yes", "auth", "reset")
    auth = run_upstream("auth", "list").stdout
    assert "test-token" not in auth, auth

    run_upstream("hooks", "init")
    if os.name != "nt":
        assert (FAKEHOME / ".upstream" / "generated" / "paths.sh").is_file()
    run_upstream("hooks", "check")
    run_upstream("hooks", "clean")

    seed_installed_package()
    package = package_from_list(PACKAGE)
    package_id = package["id"]
    assert package["executables"][0]["name"] == PACKAGE, package
    run_upstream("package", "pin", package_id)
    assert package_from_list(PACKAGE)["is_pinned"] is True
    run_upstream("package", "unpin", package_id)
    assert package_from_list(PACKAGE)["is_pinned"] is False

    run_upstream(
        "package",
        "set",
        package_id,
        "match_pattern=linux,x86_64,linux",
        "exclude_pattern=debug",
        "trust_mode=checksum",
    )
    settings = run_upstream_json("package", "get", package_id)
    assert settings["match_pattern"] == ["linux", "x86_64"], settings
    assert settings["exclude_pattern"] == ["debug"], settings
    assert settings["trust_mode"] == "Checksum", settings
    run_upstream("package", "unset", package_id, "exclude_pattern", "trust_mode")
    settings = run_upstream_json("package", "get", package_id)
    assert settings["exclude_pattern"] == [], settings
    assert settings["trust_mode"] is None, settings

    docs_cache = FAKEHOME / ".upstream" / "cache" / "docs"
    docs_cache.mkdir(parents=True, exist_ok=True)
    (docs_cache / "fixture").write_text("cached", encoding="utf-8")
    cache_report = run_upstream_json("cache", "list")
    assert any(item["kind"] == "docs" for item in cache_report["caches"])
    run_upstream("--yes", "cache", "clean", "docs")
    assert not docs_cache.exists()

    print("config, auth, package settings, and cache mutations passed")


class StateMutationTests(unittest.TestCase):
    def test_state_mutations(self) -> None:
        scenario()

    def test_exports_profile_and_restores_config_and_keys(self) -> None:
        reset_fakehome()
        seed_installed_package()
        package = package_from_list(PACKAGE)
        install_path = FAKEHOME / ".upstream" / "packages" / "binaries" / PACKAGE
        install_path.write_bytes(b"fixture binary")
        database_path = FAKEHOME / ".upstream" / "metadata" / "packages.db"
        with closing(sqlite3.connect(database_path)) as database, database:
            database.execute("UPDATE packages SET install_path = ?", (str(install_path),))
        publisher = read_json(ROOT / "tests/fixtures/trust/signatures/valid-keys.json")[0]["key"]

        with tempfile.TemporaryDirectory(prefix="upstream-exports-") as directory:
            root = Path(directory)
            key_file = root / "publisher.pub"
            key_file.write_text(publisher + "\n", encoding="utf-8")
            config_path = root / "config.toml"
            keys_path = root / "keys.json"
            profile_path = root / "profile.json"

            run_upstream("config", "set", "download.low_threads=3")
            run_upstream("import", "keys", str(key_file))
            run_upstream("export", "config", str(config_path))
            run_upstream("export", "keys", str(keys_path))
            run_upstream("export", "profile", str(profile_path))

            self.assertIn("low_threads = 3", config_path.read_text(encoding="utf-8"))
            keys = read_json(keys_path)["minisign_public_keys"]
            self.assertEqual([entry["key"] for entry in keys], [publisher])
            profile = read_json(profile_path)
            self.assertEqual(profile["config"]["download"]["low_threads"], 3)
            self.assertEqual(profile["keys"]["minisign_public_keys"], keys)
            reference, = profile["packages"]["packages"]
            self.assertEqual(reference["id"], package["id"])
            self.assertEqual(reference["filetype"], "Archive")

            reset_fakehome()
            run_upstream("import", "config", str(config_path))
            config = run_upstream("config", "get", "download.low_threads").stdout
            self.assertIn("download.low_threads", config)
            self.assertIn("3", config)
            run_upstream("import", "keys", str(keys_path))
            restored = root / "restored-keys.json"
            run_upstream("export", "keys", str(restored))
            self.assertEqual(read_json(restored)["minisign_public_keys"], keys)

    def test_list_shows_full_details_with_verbose_or_json(self) -> None:
        reset_fakehome()
        seed_installed_package()
        install_path = FAKEHOME / "list-only-location" / PACKAGE
        database_path = FAKEHOME / ".upstream" / "metadata" / "packages.db"
        with closing(sqlite3.connect(database_path)) as database, database:
            database.execute("UPDATE packages SET install_path = ?", (str(install_path),))

        compact = run_upstream("list").stdout
        self.assertIn("Kind", compact)
        self.assertIn("release", compact)
        self.assertIn(f"github:fixture/{PACKAGE}", compact)
        self.assertIn("1.0.0", compact)
        self.assertNotIn("Install Path", compact)
        self.assertNotIn("list-only-location", compact)
        self.assertNotIn("Updated", compact)
        _, compact_separator, *_ = compact.splitlines()
        compact_footer = compact.splitlines()[-1]
        self.assertEqual(compact_footer.strip(), "Packages (1)")
        self.assertEqual(len(compact_footer), len(compact_separator))

        verbose = run_upstream("list", "--verbose").stdout
        self.assertIn("Install Path", verbose)
        self.assertIn("list-only-location", verbose)
        self.assertIn("Updated", verbose)
        self.assertIn("Flags: D=desktop, P=pinned", verbose)
        for table in (compact, verbose):
            header, separator, row, *_ = table.splitlines()
            self.assertEqual(separator, "-" * max(len(header.rstrip()), len(row.rstrip())))
        self.assertEqual(run_upstream_json("list")[0]["install_path"], str(install_path))

    def test_output_color_setting_and_flag_apply_to_redirected_output(self) -> None:
        reset_fakehome()
        with patch.dict(os.environ, {"CLICOLOR_FORCE": "0", "NO_COLOR": ""}):
            self.assertNotIn("\x1b[", run_upstream("list").stdout)
            run_upstream("config", "set", "output.color=always")
            self.assertIn("\x1b[", run_upstream("list").stdout)
            self.assertNotIn("\x1b[", run_upstream("list", "--color", "never").stdout)
            self.assertNotIn("\x1b[", run_upstream("list", "--color", "auto").stdout)
            self.assertIn("\x1b[", run_upstream_result("info", "missing").stderr)
            self.assertNotIn("\x1b[", run_upstream_result("info", "missing", "--color", "never").stderr)
            self.assertEqual(run_upstream_json("list", "--color", "always"), [])

        with patch.dict(os.environ, {"CLICOLOR_FORCE": "1", "NO_COLOR": "1"}):
            self.assertNotIn("\x1b[", run_upstream("list", "--color", "auto").stdout)

    def test_install_and_build_require_confirmation_before_resolving_the_version(self) -> None:
        reset_fakehome()

        for command in ("install", "build"):
            args = (command, f"fixture/{PACKAGE}", "--semver", "invalid")
            with self.subTest(command=command):
                result = run_upstream_result(*args, stdin=subprocess.DEVNULL)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Confirmation required for non-interactive input", result.stderr)

            for flag in ("--yes", "--dry-run"):
                with self.subTest(command=command, flag=flag):
                    result = run_upstream_result(*args, flag, stdin=subprocess.DEVNULL)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("Invalid semantic version 'invalid'", result.stderr)

    def test_install_rejects_an_installed_package_before_resolving_the_version(self) -> None:
        reset_fakehome()
        seed_installed_package()

        source = f"fixture/{PACKAGE}"
        result = run_upstream_result("install", source, "--semver", "invalid", "--yes")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f"Package 'github:{source}' already exists", result.stderr)

        preview = run_upstream_result("install", source, "--semver", "invalid", "--dry-run")
        self.assertNotEqual(preview.returncode, 0)
        self.assertIn("Invalid semantic version 'invalid'", preview.stderr)

    def test_build_rejects_an_installed_package_before_resolving_the_version(self) -> None:
        reset_fakehome()
        seed_installed_package()

        result = run_upstream_result("build", f"fixture/{PACKAGE}", "--semver", "invalid", "--yes")

        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f"Package 'github:fixture/{PACKAGE}' already exists", result.stderr)

    def test_bulk_upgrade_can_exclude_every_package(self) -> None:
        reset_fakehome()
        seed_installed_package()
        package = package_from_list(PACKAGE)
        package_id = package["id"]
        cache = FAKEHOME / ".upstream/cache/updates/available.json"
        cache.parent.mkdir(parents=True, exist_ok=True)
        cached_update = {
            "current": "1.0.0",
            "latest": "2.0.0",
            "provider": "github",
            "channel": "Stable",
            "checked_at": "2026-01-01T00:00:00Z",
            "installed_state": package,
        }
        snapshot = {"schema_version": 1, "updates": {package_id: cached_update}}
        cache.write_text(json.dumps(snapshot), encoding="utf-8")

        self.assertEqual(
            run_upstream_json("upgrade", "--check", "--exclude", PACKAGE, "--exclude", package_id),
            [],
        )
        run_upstream("upgrade", "--dry-run", "--exclude", package_id)
        run_upstream("upgrade", "--cached", "--check", "--exclude", PACKAGE)
        self.assertEqual(json.loads(cache.read_text(encoding="utf-8")), snapshot)

        result = run_upstream_result("upgrade", PACKAGE, "--exclude", PACKAGE)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("cannot be used with", result.stderr)

    def test_remove_package_preserves_user_settings(self) -> None:
        reset_fakehome()
        seed_installed_package()
        package_id = package_from_list(PACKAGE)["id"]
        data_dir = FAKEHOME / ".upstream"
        executable = data_dir / "packages" / "binaries" / PACKAGE
        executable.write_bytes(b"fixture binary")
        with closing(sqlite3.connect(data_dir / "metadata" / "packages.db")) as database, database:
            database.execute("UPDATE packages SET install_path = ? WHERE id = ?", (str(executable), package_id))
            database.execute(
                "UPDATE package_executables SET path = ? WHERE package_id = ?", (str(executable), package_id)
            )

        app_config = FAKEHOME / ".config" / PACKAGE / "settings.txt"
        app_config.parent.mkdir(parents=True)
        app_config.write_text("user settings", encoding="utf-8")

        run_upstream("remove", package_id, "--yes")

        self.assertEqual(run_upstream_json("list"), [])
        self.assertFalse(executable.exists())
        self.assertEqual(app_config.read_text(encoding="utf-8"), "user settings")
        self.assertNotEqual(run_upstream_result("info", package_id, "--json").returncode, 0)


if __name__ == "__main__":
    unittest.main()
