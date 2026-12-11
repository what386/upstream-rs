#!/usr/bin/env python3
"""Install a corrupt local update and verify the previous package is restored."""

from __future__ import annotations

import json
import os
import unittest

from tests.framework.commands import run_upstream, run_upstream_json, run_upstream_result
from tests.framework.environment import FAKEHOME, reset_fakehome
from tests.framework.packages import assert_executable_version, package_from_list, package_path
from tests.framework.server import PACKAGE, Server, write_release_page, write_upgrade_fixtures


def scenario() -> None:
    reset_fakehome()
    server = Server(start=False)
    write_upgrade_fixtures(server)
    server.start()
    try:
        run_upstream(
            "install",
            server.url_for("releases.html"),
            "--kind",
            "archive",
            "--yes",
            "--trust",
            "none",
        )
        old = package_from_list(PACKAGE)
        package_id = old["id"]
        assert_working(old)

        write_release_page(server, 2)
        log_path = FAKEHOME / ".upstream" / "upstream.log"
        for packages in ((package_id,), ()):
            before = len(log_path.read_text(encoding="utf-8").splitlines())
            result = run_upstream_result("upgrade", *packages, "--yes", "--trust", "none")
            assert result.returncode == 1, result
            assert "0 upgraded, 1 failed" in result.stdout, result.stdout
            assert list((FAKEHOME / ".upstream" / "temp").iterdir()) == []

            events = [
                json.loads(line)
                for line in log_path.read_text(encoding="utf-8").splitlines()[before:]
            ]
            failures = [
                event
                for event in events
                if event["level"] == "ERROR"
                and package_id in (event["fields"].get("package"), event["fields"].get("subject"))
            ]
            assert len(failures) == 1, events
            failure = failures[0]
            assert failure["fields"]["message"] == "Package upgrade failed", failure
            assert failure["fields"]["package"] == package_id, failure
            assert failure["fields"]["to_version"] == "2.0.0", failure
            assert "archive" in failure["fields"]["error"].lower(), failure

        restored = run_upstream_json("info", package_id)
        assert restored["version"] == {
            "major": 1,
            "minor": 0,
            "patch": 0,
            "is_prerelease": False,
        }, restored
        assert_working(restored)
        assert not any(
            path.name.endswith(".part") for path in package_path(restored).parent.iterdir()
        )
    finally:
        server.close()

    print("failed update restored the working package")


def assert_working(package: dict[str, object]) -> None:
    if os.name == "nt":
        assert package_path(package).is_file(), package
    else:
        assert_executable_version(package, "fixture-tool 1.0.0")


class EndToEndUpgradeFailureTests(unittest.TestCase):
    def test_failed_upgrade_restores_previous_install(self) -> None:
        scenario()

    def test_update_cache_write_failure_is_logged_without_failing_check(self) -> None:
        reset_fakehome()
        data_dir = FAKEHOME / ".upstream"
        (data_dir / "cache" / "updates" / "available.json").mkdir(parents=True)

        result = run_upstream("upgrade", "--check", "--json")

        self.assertEqual(json.loads(result.stdout), [])
        self.assertIn("could not save update cache", result.stderr)
        events = [
            json.loads(line)
            for line in (data_dir / "upstream.log").read_text(encoding="utf-8").splitlines()
        ]
        warnings = [e for e in events if e["fields"]["message"] == "Could not save update cache"]
        self.assertEqual(len(warnings), 1, events)
        self.assertEqual(warnings[0]["level"], "WARN")
        self.assertIn("available.json", warnings[0]["fields"]["error"])


if __name__ == "__main__":
    unittest.main()
