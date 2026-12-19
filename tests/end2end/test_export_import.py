#!/usr/bin/env python3
"""Restore an exported package by downloading it again."""

from __future__ import annotations

import os
import tempfile
import unittest
from pathlib import Path

from tests.framework.commands import run_upstream
from tests.framework.environment import reset_fakehome
from tests.framework.packages import (
    assert_executable_version,
    package_from_list,
    package_path,
    package_version,
)
from tests.framework.server import start_fixture_server


PACKAGE = "fixture-tool"


class EndToEndExportImportTests(unittest.TestCase):
    def test_export_and_import_packages(self) -> None:
        reset_fakehome()
        server = start_fixture_server()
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
            with tempfile.TemporaryDirectory() as directory:
                packages_path = Path(directory) / "packages.json"
                run_upstream("export", "packages", str(packages_path))

                reset_fakehome()
                run_upstream("import", "packages", str(packages_path))
                restored = package_from_list(PACKAGE)
                assert package_version(restored) == (1, 0, 0), restored
                if os.name == "nt":
                    assert package_path(restored).is_file(), restored
                else:
                    assert_executable_version(restored, "fixture-tool 1.0.0")
        finally:
            server.close()


if __name__ == "__main__":
    unittest.main()
