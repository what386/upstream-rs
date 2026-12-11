#!/usr/bin/env python3
"""Interrupt a local upgrade during download and verify the old install survives."""

from __future__ import annotations

import signal
import os
import unittest

from tests.framework.commands import run_upstream, run_upstream_json, start_upstream
from tests.framework.environment import FAKEHOME, reset_fakehome
from tests.framework.packages import assert_executable_version, package_from_list, package_path
from tests.framework.server import PACKAGE, Server, write_release_page, write_upgrade_fixtures


def scenario() -> None:
    reset_fakehome()
    server = Server(throttle_pattern="v2.0.0", throttle_delay=0.05, start=False)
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
        process = start_upstream("upgrade", package_id, "--yes", "--trust", "none")
        server.wait_for_request()
        process.send_signal(signal.CTRL_BREAK_EVENT if os.name == "nt" else signal.SIGINT)
        stdout, stderr = process.communicate(timeout=30)
        assert process.returncode == 130, (process.returncode, stdout, stderr)
        assert list((FAKEHOME / ".upstream" / "temp").iterdir()) == []

        restored = run_upstream_json("info", package_id)
        assert restored["version"] == {
            "major": 1,
            "minor": 0,
            "patch": 0,
            "is_prerelease": False,
        }, restored
        assert_working(restored)
    finally:
        server.close()

    print("interrupted upgrade restored the working package")


def assert_working(package: dict[str, object]) -> None:
    if os.name == "nt":
        assert package_path(package).is_file(), package
    else:
        assert_executable_version(package, "fixture-tool 1.0.0")


class EndToEndUpgradeInterruptTests(unittest.TestCase):
    def test_interrupted_upgrade_restores_previous_install(self) -> None:
        scenario()

    def test_interrupted_check_preserves_cache_and_skips_queued_package(self) -> None:
        reset_fakehome()
        server = Server(throttle_pattern="releases.html", throttle_delay=0.25, start=False)
        self.addCleanup(server.close)
        write_upgrade_fixtures(server)
        server.write_bytes("queued-tool.bin", b"#!/bin/sh\n# queued tool\n")
        server.start()

        run_upstream("install", server.url_for("releases.html"), "--kind", "archive",
                     "--yes", "--trust", "none")
        run_upstream("install", server.url_for("queued-tool.bin"), "--kind", "binary",
                     "--yes", "--trust", "none")
        first = package_from_list(PACKAGE)["id"]
        queued = package_from_list("queued-tool.bin")["id"]
        run_upstream("config", "set", "concurrency.check_concurrency=1")

        write_release_page(server, 2)
        rows = run_upstream_json("upgrade", "--check", first)
        self.assertEqual(rows[0]["state"], "update_available")
        cache = FAKEHOME / ".upstream" / "cache" / "updates" / "available.json"
        saved_cache = cache.read_bytes()

        with (server.directory / "releases.html").open("ab") as page:
            page.write(b"<!--" + b"x" * (2 * 1024 * 1024) + b"-->")
        server.request_marker.unlink()
        before = len(server.requests())

        process = start_upstream("upgrade", "--check", "--json", first, queued)
        try:
            server.wait_for_request()
            process.send_signal(signal.CTRL_BREAK_EVENT if os.name == "nt" else signal.SIGINT)
            stdout, stderr = process.communicate(timeout=5)
            self.assertEqual(process.returncode, 130, (stdout, stderr))
            self.assertEqual(stdout.strip(), "")
            self.assertEqual(cache.read_bytes(), saved_cache)
            self.assertFalse(any(entry["path"] == "/artifacts/queued-tool.bin"
                                 for entry in server.requests()[before:]))
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate()


if __name__ == "__main__":
    unittest.main()
