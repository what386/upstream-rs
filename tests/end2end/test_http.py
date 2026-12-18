"""HTTP regressions exercised through the CLI and the shared Ruby test server."""

from __future__ import annotations

import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch

from tests.framework.commands import run_upstream, run_upstream_json, run_upstream_result
from tests.framework.environment import FAKEHOME, ROOT, reset_fakehome
from tests.framework.packages import package_from_list, package_path
from tests.framework.server import Server, platform_architecture


def script(payload: str) -> str:
    return f"#!/bin/sh\n# {payload}\n"


class HttpTests(unittest.TestCase):
    def setUp(self) -> None:
        reset_fakehome()
        self.server = Server()
        self.addCleanup(self.server.close)

    def route(self, path: str, **options: object) -> dict[str, object]:
        return {"path": path, **options}

    def json_route(self, path: str, body: object, **options: object) -> dict[str, object]:
        return self.route(path, body=json.dumps(body), content_type="application/json", **options)

    def probe(self, source: str, *args: str) -> dict[str, object]:
        return run_upstream_json("probe", source, *args)

    def install(self, source: str, *args: str) -> None:
        run_upstream("install", source, "--kind", "binary", "--desktop=false", "--trust", "none", "--yes", *args)

    def release(self, tag: str, name: str = "tool.bin", **options: object) -> dict[str, object]:
        return {
            "id": 1, "tag_name": tag, "name": tag, "draft": False,
            "prerelease": "rc" in tag, "published_at": "2026-02-01T00:00:00Z",
            "assets": [{"id": 1, "name": name, "size": 10,
                        "browser_download_url": self.server.url_for(name)}],
            **options,
        }

    def test_upgrade_continues_after_another_packages_update_check_fails(self) -> None:
        for name in ("broken", "working"):
            self.server.write_bytes(f"{name}.bin", script("initial payload").encode())
        self.server.write_bytes("working-v2.bin", script("updated payload").encode())
        broken_api = "/api/v1/repos/owner/broken/releases"
        working_api = "/api/v1/repos/owner/working/releases"
        self.server.routes(
            self.json_route(f"{broken_api}/tags/v1.0.0", self.release("v1.0.0", "broken.bin")),
            self.json_route(f"{working_api}/tags/v1.0.0", self.release("v1.0.0", "working.bin")),
            self.route(f"{broken_api}/latest", status=503),
            self.json_route(f"{working_api}/latest", self.release("v2.0.0", "working-v2.bin")),
        )
        for name in ("broken", "working"):
            self.install(f"owner/{name}", "--provider", "gitea", "--base-url", self.server.base_url,
                         "--tag", "v1.0.0")

        result = run_upstream_result("upgrade", "--yes", "--trust", "none")

        self.assertEqual(result.returncode, 1, result)
        self.assertIn("Failed to check gitea:owner/broken", result.stderr)
        self.assertIn("1 upgraded, 0 failed", result.stdout)
        self.assertEqual(package_from_list("broken")["release_tag"], "v1.0.0")
        upgraded = package_from_list("working")
        self.assertEqual(upgraded["release_tag"], "v2.0.0")
        self.assertEqual(package_path(upgraded).read_bytes(), script("updated payload").encode())

    @unittest.skipUnless(sys.platform.startswith("linux"), "requires Linux desktop launchers")
    def test_source_upgrade_preserves_the_desktop_launcher_and_build_profile(self) -> None:
        api = "/api/v1/repos/owner/build-tool"
        for version in ("1.0.0", "2.0.0"):
            archive = io.BytesIO()
            with tarfile.open(fileobj=archive, mode="w:gz") as contents:
                files = {
                    "Cargo.toml": f'[package]\nname="build-tool"\nversion="{version}"\nedition="2021"\n',
                    "Cargo.lock": f'version = 3\n\n[[package]]\nname = "build-tool"\nversion = "{version}"\n',
                    "src/main.rs": f'fn main() {{ println!("{version}"); }}\n',
                    "install.sh": "#!/bin/sh\nexit 77\n",
                    "upgrade.sh": "#!/bin/sh\nexit 78\n",
                }
                if version == "2.0.0":
                    # Both Cargo and CMake match this release, so auto-detection would fail.
                    files["CMakeLists.txt"] = "cmake_minimum_required(VERSION 3.10)\n"
                for name, text in files.items():
                    data = text.encode()
                    entry = tarfile.TarInfo(f"build-tool-{version}/{name}")
                    entry.size = len(data)
                    if name.endswith(".sh"):
                        entry.mode = 0o755
                    contents.addfile(entry, io.BytesIO(data))
            self.server.write_bytes(f"source-{version}.tar.gz", archive.getvalue())

        self.server.routes(
            self.json_route(f"{api}/releases/tags/v1.0.0", self.release("v1.0.0")),
            self.json_route(f"{api}/releases/tags/v2.0.0", self.release("v2.0.0")),
            self.json_route(f"{api}/releases/latest", self.release("v2.0.0")),
            self.route(f"{api}/archive/v1.0.0.tar.gz", file="source-1.0.0.tar.gz"),
            self.route(f"{api}/archive/v2.0.0.tar.gz", file="source-2.0.0.tar.gz"),
        )
        run_upstream("build", "owner/build-tool", "--provider", "gitea", "--base-url",
                     self.server.base_url, "--tag", "v1.0.0", "--build-profile", "rust",
                     "--desktop=true", "--yes")
        launcher = FAKEHOME / ".local/share/applications/gitea_owner_build-tool.desktop"
        self.assertTrue(launcher.is_file())

        run_upstream("upgrade", "gitea:owner/build-tool", "--yes")

        installed = package_from_list("build-tool")
        self.assertEqual(installed["release_tag"], "v2.0.0")
        self.assertEqual(installed["build_profile"], "rust")
        self.assertIn("Exec=", launcher.read_text(encoding="utf-8"))

    @unittest.skipUnless(sys.platform.startswith("linux") and shutil.which("bash"), "requires Linux and bash")
    def test_release_completions_and_units_use_the_install_trust_policy(self) -> None:
        for name, verified in (("verifiedtool", True), ("unverifiedtool", False)):
            with self.subTest(name=name):
                binary = f"{name}-linux.bin"
                completion = f"{name}.bash"
                unit = f"{name}.service"
                binaries = {
                    binary: script("fixture binary").encode(),
                    completion: b"# fixture completion\n",
                    unit: f"[Service]\nExecStart={name}\n[Install]\nWantedBy=default.target\n".encode(),
                }
                for filename, contents in binaries.items():
                    self.server.write_bytes(filename, contents)
                hashes = {
                    filename: hashlib.sha256(contents).hexdigest()
                    for filename, contents in binaries.items()
                }
                if not verified:
                    hashes[completion] = "0" * 64
                    del hashes[unit]
                manifest = f"{name}-checksums.txt"
                self.server.write_text(manifest, "".join(
                    f"{digest}  {filename}\n" for filename, digest in hashes.items()
                ))
                release = self.release("v1.0.0", assets=[
                    {"id": index, "name": filename, "size": 10, "browser_download_url": self.server.url_for(filename)}
                    for index, filename in enumerate([*binaries, manifest], 1)
                ])
                self.server.routes(self.json_route(f"/api/v1/repos/owner/{name}/releases/tags/v1.0.0", release))
                run_upstream(
                    "install", f"owner/{name}", "--provider", "gitea", "--base-url", self.server.base_url,
                    "--tag", "v1.0.0", "--kind", "binary", "--desktop=false", "--trust", "checksum", "--yes",
                )
                self.assertEqual(package_path(package_from_list(name)).read_bytes(), binaries[binary])
                self.assertEqual((FAKEHOME / ".local/share/bash-completion/completions" / name).is_file(), verified)
                self.assertEqual((FAKEHOME / ".local/share/systemd/user" / unit).is_file(), verified)

    def test_reinstall_options_dry_run_and_failed_resolution_preserve_install(self) -> None:
        api = "/api/v1/repos/owner/tool/releases"
        old = self.release("v1.0.0", "tool-old.bin")
        new = self.release("v2.0.0", "tool-new.bin")
        self.server.write_bytes("tool-old.bin", script("old binary").encode())
        self.server.write_bytes("tool-new.bin", script("new binary").encode())
        self.server.routes(self.json_route(f"{api}/tags/v1.0.0", old),
                           self.json_route(f"{api}/tags/v2.0.0", new))
        self.install("owner/tool", "--provider", "gitea", "--base-url", self.server.base_url,
                     "--tag", "v1.0.0", "--match-pattern", "old")
        original = package_from_list("tool")
        active = package_path(original)
        failed = run_upstream_result("reinstall", "tool", "--tag", "missing")
        self.assertNotEqual(failed.returncode, 0, failed.stdout)
        self.assertEqual(active.read_bytes(), script("old binary").encode())
        self.assertEqual(package_from_list("tool"), original)
        options = ("--tag", "v2.0.0", "--kind", "binary", "--channel", "preview",
                   "--match-pattern", "new", "--exclude-pattern", "old", "--desktop=false", "--trust", "none")
        before = len(self.server.requests())
        run_upstream("reinstall", "tool", *options, "--dry-run")
        self.assertEqual(active.read_bytes(), script("old binary").encode())
        self.assertEqual(package_from_list("tool"), original)
        self.assertFalse(any(r["path"] == "/artifacts/tool-new.bin" for r in self.server.requests()[before:]))
        run_upstream("reinstall", "tool", *options, "--yes")
        updated = package_from_list("tool")
        self.assertEqual(package_path(updated).read_bytes(), script("new binary").encode())
        self.assertEqual(updated["release_tag"], "v2.0.0")
        self.assertEqual(updated["filetype"], "Binary")
        self.assertEqual(updated["channel"], "Preview")
        self.assertIn("new", str(updated["match_pattern"]))
        self.assertIn("old", str(updated["exclude_pattern"]))

    def test_explicit_gitea_url_and_semver_use_the_correct_endpoints(self) -> None:
        api = "/api/v1/repos/owner/tool/releases"
        self.server.write_bytes("tool.bin", script("new binary").encode())
        self.server.routes(self.json_route(f"{api}/latest", self.release("v2.0.0")),
                           self.json_route(f"{api}/tags/v1.2.4", self.release("v1.2.4")))
        source = f"{self.server.base_url}/owner/tool/releases"
        self.install(source, "--provider", "gitea", "--semver", "1.2.4")
        package = package_from_list("tool")
        self.assertEqual(package["id"], "gitea:owner/tool")
        self.assertEqual(package["base_url"], self.server.base_url)
        self.assertEqual(package["release_tag"], "v1.2.4")
        paths = [r["path"] for r in self.server.requests()]
        self.assertEqual(paths[:2], [f"{api}/latest", f"{api}/tags/v1.2.4"])
        self.assertNotIn(api, paths)

    @unittest.skipUnless(os.name == "posix" and shutil.which("gpg"), "requires GnuPG")
    def test_gpg_verifies_release_assets_with_the_users_keyring(self) -> None:
        with tempfile.TemporaryDirectory(prefix="upstream-gpg-test-") as directory:
            home = Path(directory)
            command = ["gpg", "--no-options", "--homedir", directory, "--batch", "--no-tty",
                       "--pinentry-mode", "loopback", "--passphrase", ""]

            def gpg(*args: str) -> bytes:
                return subprocess.run([*command, *args], check=True, capture_output=True).stdout

            try:
                gpg("--quick-generate-key", "Release Fixture <fixture@example.invalid>",
                    "ed25519", "sign", "0")
                public_key = home / "publisher.asc"
                public_key.write_bytes(gpg("--armor", "--export"))
                keyring = home / "verification-keyring"
                keyring.mkdir(mode=0o700)
                verifier = ["gpg", "--no-options", "--homedir", str(keyring), "--batch", "--no-tty"]
                subprocess.run([*verifier, "--import", str(public_key)], check=True, capture_output=True)
                for version, extension in (("1", "sig"), ("2", "asc")):
                    payload = home / f"gpg-tool-v{version}.bin"
                    payload.write_text(script(f"version {version}"))
                    args = ["--armor"] if extension == "asc" else []
                    gpg(*args, "--detach-sign", "--output", str(payload) + "." + extension, str(payload))
                    self.server.write_bytes(payload.name, payload.read_bytes())
                    signature = Path(str(payload) + "." + extension)
                    self.server.write_bytes(signature.name, signature.read_bytes())

                api = "/api/v1/repos/owner/gpg-tool/releases"
                package_id = "gitea:owner/gpg-tool"
                def signed_release(version: str, extension: str) -> dict[str, object]:
                    name = f"gpg-tool-v{version}.bin"
                    signature = f"{name}.{extension}"
                    release = self.release(f"v{version}.0.0", name)
                    release["assets"].append({
                        "id": 2, "name": signature, "size": 1,
                        "browser_download_url": self.server.url_for(signature),
                    })
                    return release

                self.server.routes(
                    self.json_route(f"{api}/tags/v1.0.0", signed_release("1", "sig")),
                    self.json_route(f"{api}/latest", signed_release("2", "asc")),
                    self.route("/artifacts/gpg-tool-v2.bin", body=script("tampered")),
                )
                install = ("install", "owner/gpg-tool", "--provider", "gitea", "--base-url",
                           self.server.base_url, "--tag", "v1.0.0", "--kind", "binary",
                           "--trust", "signature", "--desktop=false", "--yes")
                with patch.dict(os.environ, {"GNUPGHOME": str(keyring)}):
                    untrusted = run_upstream_result(*install)
                    self.assertNotEqual(untrusted.returncode, 0)
                    self.assertIn("no configured trusted key matched", untrusted.stderr)
                    fingerprint = next(
                        line.split(":")[9]
                        for line in gpg("--with-colons", "--list-keys").decode().splitlines()
                        if line.startswith("fpr:")
                    )
                    subprocess.run([*verifier, "--import-ownertrust"], input=f"{fingerprint}:6:\n",
                                   text=True, check=True, capture_output=True)
                    run_upstream(*install)
                    self.assertEqual(package_from_list(package_id)["release_tag"], "v1.0.0")

                    rejected = run_upstream_result("upgrade", package_id, "--yes", "--trust", "best-effort")
                    self.assertNotEqual(rejected.returncode, 0)
                    self.assertIn("signature is invalid", rejected.stdout + rejected.stderr)
                    self.assertEqual(package_from_list(package_id)["release_tag"], "v1.0.0")

                    self.server.routes(self.json_route(f"{api}/latest", signed_release("2", "asc")))
                    run_upstream("upgrade", package_id, "--yes")
                    self.assertEqual(package_from_list(package_id)["release_tag"], "v2.0.0")
            finally:
                if shutil.which("gpgconf"):
                    subprocess.run(["gpgconf", "--homedir", directory, "--kill", "gpg-agent"],
                                   check=False, capture_output=True)

    def test_tag_glob_selects_the_same_release_stream_for_install_and_updates(self) -> None:
        api = "/api/v1/repos/owner/monorepo/releases"
        artifact = "/artifacts/tool.bin"
        old = self.release("cli-v1.0.0")
        matching = self.release("cli-v2.0.0")
        unrelated = self.release("server-v9.0.0")
        self.server.routes(
            self.json_route(api, [unrelated, old]),
            self.route(artifact, body=script("tool")),
        )
        self.install("owner/monorepo", "--provider", "gitea", "--base-url",
                     self.server.base_url, "--tag-pattern", "cli-v*")
        package_id = "gitea:owner/monorepo"
        installed = package_from_list(package_id)
        self.assertEqual(installed["release_tag"], "cli-v1.0.0")
        self.assertEqual(installed["tag_pattern"], "cli-v*")

        self.server.routes(
            self.json_route(api, [unrelated, matching, old]),
            self.route(artifact, body=script("tool")),
        )
        run_upstream("package", "pin", package_id)
        self.assertEqual(run_upstream_json("upgrade", package_id, "--check")[0]["state"], "up_to_date")
        run_upstream("package", "unpin", package_id)

        check = run_upstream_json("upgrade", package_id, "--check")[0]
        self.assertEqual(check["latest"], "2.0.0")
        run_upstream("upgrade", package_id, "--yes")
        upgraded = package_from_list(package_id)
        self.assertEqual(upgraded["release_tag"], "cli-v2.0.0")
        self.assertEqual(upgraded["tag_pattern"], "cli-v*")

    def test_reinstall_refreshes_direct_and_scraper_packages(self) -> None:
        for provider in ("direct", "scraper"):
            with self.subTest(provider=provider):
                name = f"{provider}-reinstall.bin"
                artifact = f"/artifacts/{name}"
                page = f"/{provider}-reinstall.html"

                def serve(payload: str) -> None:
                    self.server.routes(
                        self.route(artifact, body=script(payload), content_type="application/octet-stream"),
                        self.route(page, body=f'<a href="{artifact}" download>Download</a>', content_type="text/html"),
                    )

                serve("original")
                self.install(self.server.base_url + (artifact if provider == "direct" else page),
                             "--provider", provider)
                installed = package_from_list(name if provider == "direct" else page.lstrip("/"))
                package_id = installed["id"]
                serve("replacement")
                run_upstream("reinstall", package_id, "--dry-run")
                self.assertEqual(package_path(installed).read_bytes(), script("original").encode())
                run_upstream("reinstall", package_id, "--yes")
                self.assertEqual(package_path(package_from_list(package_id)).read_bytes(), script("replacement").encode())

    def test_update_check_uses_the_installed_preview_channel(self) -> None:
        api = "/api/v1/repos/owner/tool/releases"
        self.server.write_bytes("tool.bin", script("old binary").encode())
        self.server.routes(self.json_route(f"{api}/tags/v1.0.0", self.release("v1.0.0")),
                           self.json_route(f"{api}/latest", self.release("v2.0.0")),
                           self.json_route(api, [self.release("v2.1.0-rc1")]))
        self.install("owner/tool", "--provider", "gitea", "--base-url", self.server.base_url,
                     "--tag", "v1.0.0", "--channel", "preview")
        checks = run_upstream_json("upgrade", "tool", "--check")
        self.assertEqual(checks[0]["state"], "update_available")
        self.assertIn("2.1.0", checks[0]["latest"])
        self.assertFalse(any(r["path"] == f"{api}/latest" for r in self.server.requests()))

    def test_update_check_logs_package_and_provider_error_in_each_output_mode(self) -> None:
        endpoint = "/api/v1/repos/owner/tool/releases/latest"
        self.server.write_bytes("tool.bin", script("old binary").encode())
        self.server.routes(self.json_route(endpoint, self.release("v1.0.0")))
        self.install("owner/tool", "--provider", "gitea", "--base-url", self.server.base_url)
        self.server.routes(self.route(endpoint, status=503))
        log_path = FAKEHOME / ".upstream" / "upstream.log"

        for flags in ((), ("--json",), ("--machine-readable",)):
            with self.subTest(flags=flags):
                before = len(log_path.read_text(encoding="utf-8").splitlines())
                result = run_upstream_result("upgrade", "tool", "--check", *flags)
                self.assertNotEqual(result.returncode, 0)
                events = [
                    json.loads(line)
                    for line in log_path.read_text(encoding="utf-8").splitlines()[before:]
                ]
                errors = [e for e in events if e["fields"]["message"] == "Package update check failed"]
                self.assertEqual(len(errors), 1, events)
                self.assertEqual(errors[0]["level"], "ERROR")
                fields = errors[0]["fields"]
                self.assertEqual(fields["package"], "gitea:owner/tool")
                self.assertEqual(fields["provider"].lower(), "gitea")
                self.assertIn("503", fields["error"])

    def test_http_updates_follow_the_artifact_and_warn_without_validators(self) -> None:
        for provider in ("direct", "scraper"):
            with self.subTest(provider=provider):
                name = f"{provider}-tool.bin"
                artifact = f"/artifacts/{name}"
                page = f"/{provider}-downloads.html"

                def serve(payload: str, etag: str | None, page_note: str = "", *, fail_download: bool = False) -> None:
                    headers = {} if etag is None else {"ETag": etag}
                    failures = [self.route(artifact, method="GET", status=503)] if fail_download else []
                    self.server.routes(
                        *failures,
                        self.route(artifact, body=script(payload), headers=headers, content_type="application/octet-stream"),
                        self.route(
                            page, content_type="text/html",
                            headers={"Last-Modified": "Thu, 01 Jan 2026 00:00:00 GMT"},
                            body=f'<a href="{artifact}" download>Download</a>{page_note}',
                        ),
                    )

                serve("old payload", '"old"')
                source = self.server.base_url + (artifact if provider == "direct" else page)
                self.install(source, "--provider", provider)
                installed = package_from_list(name if provider == "direct" else page.lstrip("/"))
                package_id = installed["id"]
                self.assertIsNone(installed["release_tag"])

                serve("old payload", '"old"', "Page edited")
                checks = run_upstream_json("upgrade", package_id, "--check")
                self.assertEqual(checks[0]["state"], "up_to_date")

                serve("new payload", '"new"', "Page edited")
                checks = run_upstream_json("upgrade", package_id, "--check")
                self.assertEqual(checks[0]["state"], "update_available")
                serve("new payload", '"new"', "Page edited", fail_download=True)
                failed = run_upstream_result("upgrade", package_id, "--yes", "--trust", "none")
                self.assertIn("0 upgraded, 1 failed", failed.stdout)
                self.assertEqual(package_path(package_from_list(package_id)).read_bytes(), script("old payload").encode())

                serve("new payload", '"new"', "Page edited")
                run_upstream("upgrade", package_id, "--yes", "--trust", "none")
                self.assertEqual(package_path(package_from_list(package_id)).read_bytes(), script("new payload").encode())
                checks = run_upstream_json("upgrade", package_id, "--check")
                self.assertEqual(checks[0]["state"], "up_to_date")

                serve("new payload", None, "Page edited again")
                before = len(self.server.requests())
                result = run_upstream("upgrade", package_id, "--check", "--json")
                self.assertEqual(json.loads(result.stdout)[0]["state"], "up_to_date")
                self.assertIn("Assuming no update", result.stderr)
                requests = self.server.requests()[before:]
                self.assertFalse(any(r["method"] == "GET" and r["path"] == artifact for r in requests))

    def test_download_parallel_ranges_and_ignored_range_fallback(self) -> None:
        run_upstream("config", "set", "download.low_threshold_mb=0", "download.high_threshold_mb=0",
                     "download.low_threads=2", "download.high_threads=4")
        body = b"#!/bin/sh\n# " + bytes(97 + index % 26 for index in range(4096)) + b"\n"
        for mode in ("honor", "ignore"):
            with self.subTest(mode=mode):
                name = f"tool-{mode}.bin"
                self.server.write_bytes(name, body)
                self.server.routes(self.route(f"/artifacts/{name}", file=name, ranges=mode))
                before = len(self.server.requests())
                self.install(self.server.url_for(name), "--provider", "direct")
                package = package_from_list(name)
                self.assertEqual(package_path(package).read_bytes(), body)
                requests = [r for r in self.server.requests()[before:] if r["method"] == "GET"]
                ranges = sorted(r["headers"]["range"] for r in requests if "range" in r["headers"])
                self.assertTrue(ranges, requests)
                if mode == "ignore":
                    self.assertNotIn("range", requests[-1]["headers"])

    @unittest.skipIf(os.name == "nt", "fixture zsync executable requires Unix")
    def test_zsync_uses_descriptor_url_as_relative_payload_base(self) -> None:
        api = "/api/v1/repos/owner/tool/releases"
        browser = f"{self.server.base_url}/owner/tool/releases/download/v2.0.0/tool.bin.zsync"
        old = self.release("v1.0.0")
        new = self.release("v2.0.0")
        new["assets"].append({
            "id": 3, "name": "tool.bin.zsync", "size": 10,
            "browser_download_url": browser,
        })
        self.server.routes(
            self.json_route(f"{api}/latest", old),
            self.route("/artifacts/tool.bin", body=script("old binary")),
        )
        self.install("owner/tool", "--provider", "gitea", "--base-url", self.server.base_url,
                     "--exclude-pattern", "zsync")
        self.server.routes(
            self.json_route(f"{api}/latest", new),
            self.route("/owner/tool/releases/download/v2.0.0/tool.bin.zsync", body="URL: tool.bin\n"),
        )
        # Stand in for zsync and check its URL base at the process boundary.
        executable = self.server.write_text("bin/zsync", f"""#!{sys.executable}
import pathlib
import sys
if '-V' in sys.argv:
    sys.exit(0)
assert {('-u=' + browser)!r} in sys.argv, sys.argv
descriptor = pathlib.Path(sys.argv[-1]).read_text()
assert descriptor == 'URL: tool.bin\\n', descriptor
output = next(arg[3:] for arg in sys.argv if arg.startswith('-o='))
pathlib.Path(output).write_bytes({script('new binary').encode()!r})
""")
        executable.chmod(0o755)
        with patch.dict(os.environ, {"PATH": str(executable.parent) + os.pathsep + os.environ.get("PATH", "")}):
            run_upstream("upgrade", "tool", "--yes")
        self.assertEqual(package_path(package_from_list("tool")).read_bytes(), script("new binary").encode())
        paths = [request["path"] for request in self.server.requests()]
        self.assertIn("/owner/tool/releases/download/v2.0.0/tool.bin.zsync", paths)
        self.assertEqual(paths.count("/artifacts/tool.bin"), 1)

    def test_download_logs_actual_bytes_and_redacts_source(self) -> None:
        run_upstream("config", "set", "logging.level=debug")
        body = b"#!/bin/sh\n# " + b"x" * (128 * 1024) + b"\n"
        self.server.write_bytes("tool", body)
        source = self.server.base_url.replace("http://", "http://user:private-password@") + "/tool?token=private-query#private-fragment"
        release = self.release("v1.0.0")
        release["assets"][0]["browser_download_url"] = source
        self.server.routes(self.route("/tool", method="GET", file="tool", omit_length=True),
                           self.json_route("/api/v1/repos/owner/tool/releases/latest", release))
        self.install("owner/tool", "--provider", "gitea", "--base-url", self.server.base_url)
        log_path = FAKEHOME / ".upstream" / "upstream.log"
        log = log_path.read_text()
        events = [json.loads(line) for line in log.splitlines()]
        downloads = [e for e in events if e["target"].endswith("download_handler")]
        completed = [e for e in downloads if e["fields"]["message"] == "Download completed"]
        self.assertEqual(len(completed), 1)
        self.assertEqual(completed[0]["fields"]["bytes"], len(body))
        self.assertEqual(completed[0]["fields"]["source"], f"{self.server.base_url}/tool")
        for secret in ("private-password", "private-query", "private-fragment"):
            self.assertNotIn(secret, json.dumps(downloads))
        before = len(events)
        self.server.routes(self.route("/bad-tool.bin", method="HEAD", file="tool"),
                           self.route("/bad-tool.bin", method="GET", status=500))
        result = run_upstream_result("install", f"{self.server.base_url}/bad-tool.bin", "--kind", "binary", "--provider", "direct", "--trust", "none", "--yes")
        self.assertNotEqual(result.returncode, 0)
        events = [json.loads(line) for line in log_path.read_text().splitlines()][before:]
        self.assertTrue(any(e["fields"].get("message") == "Download started" for e in events))
        self.assertFalse(any(e["fields"].get("message") == "Download completed" for e in events))

    def content(self, version: str, name: str = "Example.AppImage", content_id: int = 2259793) -> dict[str, object]:
        return {"id": content_id, "name": "Example AppImage", "version": version,
                "changed": "2026-01-02T03:04:05+00:00", "created": "2020-01-01T00:00:00+00:00",
                "downloadlink1": self.server.url_for(f"Example-{version}.AppImage"), "downloadname1": name,
                "download_version1": version, "download_package_type1": "appimage",
                "download_package_arch1": "arm64" if platform_architecture() == "aarch64" else "x86-64"}

    def ocs(self, *items: object, **options: object) -> dict[str, object]:
        return {"status": "ok", "statuscode": 100, "data": list(items), **options}

    def test_appimagehub_search_filters_paginates_and_preserves_ids(self) -> None:
        first = self.content("v1.0.0")
        second = {**self.content("v1.0.0", content_id=2259794), "name": "Painting tool",
                  "summary": "Paint & draw ...", "description": "<b>Paint</b> &amp; draw\n pictures"}
        query = {"format": "json", "search": "paint & draw", "categories": "239x244", "pagesize": "10", "sortmode": "new"}
        self.server.routes(
            self.json_route("/ocs/v1/content/categories", self.ocs({"id": "239", "xdg_type": "bin"}, {"id": 244, "xdg_type": "bin"}, {"id": 999, "xdg_type": "wallpaper"})),
            self.json_route("/ocs/v1/content/data", self.ocs({"id": 10, "downloadlink1": "https://example.test/downloads/", "downloadname1": "downloads"}, first, totalitems=20), query={**query, "page": "0"}),
            self.json_route("/ocs/v1/content/data", self.ocs(first, second, totalitems=20), query={**query, "page": "1"}),
        )
        result = run_upstream_json("search", "paint & draw", "--provider", "appimagehub", "--base-url", f"{self.server.base_url}/ocs/v1/", "--limit", "2")
        results = result["results"]
        self.assertEqual([r["repo_slug"] for r in results], ["2259793", "2259794"])
        self.assertEqual(results[1]["display_name"], "Painting tool")
        self.assertEqual(results[1]["description"], "Paint & draw pictures")

    @unittest.skipUnless(os.name != "nt" and sys.platform != "darwin", "AppImage installation requires Linux")
    def test_appimagehub_archived_release_install_and_updates(self) -> None:
        api = "/ocs/v1/content/data/2259793"
        current = self.json_route(api, self.ocs(self.content("v1.1.0")))
        archived = self.json_route(f"{api}/archived", self.ocs(self.content("v1.0.0")))
        fixture = ROOT / "test-server/artifacts/appimages/fixture-tool-desktop-1.0.0-x86_64.AppImage"
        artifact = fixture.read_bytes()
        self.server.write_bytes("Example-v1.0.0.AppImage", artifact)
        self.server.routes(current, archived)
        run_upstream("install", "2259793", "--provider", "appimagehub", "--base-url", f"{self.server.base_url}/ocs/v1/",
                     "--tag", "v1.0.0", "--desktop=false", "--trust", "none", "--yes")
        package = package_from_list("appimagehub:2259793")
        self.assertEqual(Path(package["install_path"]).read_bytes(), artifact)
        self.assertEqual(package["release_tag"], "v1.0.0")
        self.assertEqual(package["provider"], "AppImageHub")
        checks = run_upstream_json("upgrade", "appimagehub:2259793", "--check")
        self.assertEqual(checks[0]["state"], "update_available")
        self.assertIn("1.1.0", checks[0]["latest"])


if __name__ == "__main__":
    unittest.main()
