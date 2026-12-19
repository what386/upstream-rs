#!/usr/bin/env python3
"""Probe a real AppImageHub listing through the openDesktop OCS API."""

from __future__ import annotations

import unittest

from tests.framework.commands import run_upstream_json
from tests.framework.environment import reset_fakehome


CONTENT_ID = "2259793"  # Krita AppImage
PRODUCT_URL = f"https://www.appimagehub.com/p/{CONTENT_ID}"


class AppImageHubLiveTests(unittest.TestCase):
    def test_search_catalog(self) -> None:
        reset_fakehome()

        result = run_upstream_json("search", "krita", "--provider", "appimagehub", "--limit", "5")

        self.assertEqual(result["provider"], "appimagehub")
        results = result["results"]
        self.assertLessEqual(len(results), 5)
        self.assertTrue(any("krita" in item["display_name"].lower() for item in results), results)

    def test_probe_release(self) -> None:
        reset_fakehome()

        result = run_upstream_json("probe", PRODUCT_URL, "--include-incompatible")
        self.assertEqual(result["source"]["repo_slug"], CONTENT_ID)
        self.assertEqual(result["source"]["provider"], "appimagehub")
        release, = result["releases"]
        self.assertTrue(
            any(
                candidate["filetype"] == "AppImage"
                and candidate["name"].lower().startswith("krita")
                and candidate["download_url"].startswith("https://")
                for candidate in release["candidates"]
            ),
            release,
        )


if __name__ == "__main__":
    unittest.main()
