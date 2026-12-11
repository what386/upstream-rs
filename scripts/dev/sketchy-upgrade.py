"""Support the local developer upgrade run by sketchy-upgrade.sh."""

from contextlib import ExitStack, closing
from datetime import datetime, timezone
import argparse
import fcntl
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import sys
from tempfile import TemporaryDirectory

PACKAGE_ID = "github:what386/upstream-rs"


def print_artifacts(build_log):
    executables = {}
    with build_log.open(encoding="utf-8") as build_output:
        for line in build_output:
            message = json.loads(line)
            if message.get("reason") == "compiler-artifact" and message.get("executable"):
                executables[message["target"]["name"]] = message["executable"]
    for name in ("upstream", "completions"):
        print(executables[name])


def xdg_directory(variable, default):
    value = Path(os.environ.get(variable, ""))
    return value if value.is_absolute() else default


def completion_files(home, work, alias):
    config = (work / "completion-config").read_text()
    setting = re.search(r"^\s*integration\.shell_completions:\s+(true|false)\s*$", config, re.M)
    if not setting:
        raise ValueError("Could not read integration.shell_completions")
    if setting[1] == "false":
        return []

    if sys.platform == "darwin":
        data_dir = config_dir = home / "Library/Application Support"
    else:
        data_dir = xdg_directory("XDG_DATA_HOME", home / ".local/share")
        config_dir = xdg_directory("XDG_CONFIG_HOME", home / ".config")
    nu_data_dir = xdg_directory("XDG_DATA_HOME", data_dir)
    destinations = (
        ("bash", "bash", data_dir / "bash-completion/completions" / alias),
        ("fish", "fish", config_dir / "fish/completions" / f"{alias}.fish"),
        ("zsh", "zsh", data_dir / "zsh/site-functions" / f"_{alias}"),
        ("nu", "nu", nu_data_dir / "nushell/vendor/autoload" / f"{alias}.nu"),
    )
    shells_file = Path("/etc/shells")
    login_shells = {Path(line).name for line in shells_file.read_text().splitlines()
                    if line.strip().startswith("/")} if shells_file.is_file() else set()
    return [(work / "completions" / f"completions.{extension}", destination)
            for shell, extension, destination in destinations
            if shell in login_shells or shutil.which(shell)]


def replace_file(source, destination, temporary, rollback):
    destination.parent.mkdir(parents=True, exist_ok=True)
    stage = Path(temporary.enter_context(TemporaryDirectory(dir=destination.parent)))
    new_file = stage / "new"
    shutil.copy2(source, new_file)
    backup = stage / "previous"
    if destination.is_symlink():
        backup.symlink_to(destination.readlink())
    elif destination.exists():
        os.link(destination, backup)
    if backup.exists() or backup.is_symlink():
        rollback.callback(restore_file, backup, destination, temporary)
    else:
        rollback.callback(destination.unlink, missing_ok=True)
    os.replace(new_file, destination)


def restore_file(backup, destination, temporary):
    try:
        os.replace(backup, destination)
    except OSError as error:
        temporary.pop_all()
        raise OSError(f"Could not restore {destination}. Backup kept at {backup}: {error}") from error


def invalidate_cached_update(data_dir):
    cache = data_dir / "cache/updates/available.json"
    try:
        snapshot = json.loads(cache.read_text())
        if snapshot["schema_version"] == 1 and PACKAGE_ID in snapshot["updates"]:
            del snapshot["updates"][PACKAGE_ID]
            with TemporaryDirectory(dir=cache.parent) as directory:
                staged = Path(directory) / cache.name
                staged.write_text(json.dumps(snapshot))
                os.replace(staged, cache)
    except FileNotFoundError:
        pass
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"Warning: could not invalidate cached update for {PACKAGE_ID}: {error}", file=sys.stderr)


def update(database, binary, work, version_output):
    home = Path(os.environ["HOME"])
    data_dir = home / ".upstream"
    version = re.match(r"upstream ((\d+)\.(\d+)\.(\d+)(-[\w.-]+)?(?:\+[\w.-]+)?)(?:\s|$)", version_output)
    if not version:
        raise ValueError(f"Could not read version from {version_output!r}")
    version_text, major, minor, patch, prerelease = version.groups()
    version_kind = "Unknown" if version_text == "0.0.0" else "Semver"
    version_value = version_text if prerelease or "+" in version_text else None

    # Use the same persistent lock file and advisory lock as the CLI.
    lock = data_dir / "state/lock"
    lock.parent.mkdir(parents=True, exist_ok=True)
    with lock.open("a+b") as lock_file, ExitStack() as cleanup:
        try:
            fcntl.flock(lock_file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise ValueError("Another upstream operation holds the lock. Try again after it finishes.") from None

        owner = lock.with_suffix(".owner")
        with TemporaryDirectory(dir=lock.parent) as directory:
            record = Path(directory) / "owner"
            record.write_text(f"install-local-build (PID {os.getpid()})")
            os.replace(record, owner)
        cleanup.callback(owner.unlink, missing_ok=True)

        with ExitStack() as temporary, ExitStack() as rollback:
            with closing(sqlite3.connect(database.as_uri() + "?mode=rw", uri=True)) as connection:
                connection.execute("PRAGMA foreign_keys = ON")
                with connection:
                    connection.execute("BEGIN IMMEDIATE")
                    package = connection.execute(
                        "SELECT filetype, install_path FROM packages WHERE id = ?", (PACKAGE_ID,)
                    ).fetchone()
                    if package is None:
                        raise ValueError(f"Managed {PACKAGE_ID} package not found")
                    filetype, install_path = package
                    if filetype not in ("Binary", "WinExe") or not install_path:
                        raise ValueError("Local updates require a managed binary with an install path")
                    installed = Path(install_path)
                    binaries = (data_dir / "packages/binaries").resolve()
                    if (not installed.is_absolute() or not installed.is_file() or installed.is_symlink()
                            or not installed.resolve().is_relative_to(binaries)):
                        raise ValueError("Installed upstream binary is missing or outside the managed binaries directory")

                    aliases = connection.execute(
                        "SELECT name, path FROM package_executables WHERE package_id = ? ORDER BY name",
                        (PACKAGE_ID,),
                    ).fetchall()
                    if not aliases or any(Path(path) != installed for _, path in aliases):
                        raise ValueError("Expected upstream's executable aliases to refer to its managed binary")
                    alias = re.sub(r"[^A-Za-z0-9_.-]", "_", aliases[0][0])
                    if alias in ("", ".", ".."):
                        raise ValueError("Invalid primary executable alias")
                    files = [(binary, installed), *completion_files(home, work, alias)]
                    for source, destination in files:
                        replace_file(source, destination, temporary, rollback)

                    updated = connection.execute(
                        """UPDATE packages SET version_kind = ?, version_major = ?,
                           version_minor = ?, version_patch = ?, version_is_prerelease = ?,
                           version_value = ?, release_tag = NULL, release_published_at = NULL,
                           version_tag_template = NULL, last_upgraded = ? WHERE id = ?""",
                        (version_kind, int(major), int(minor), int(patch), bool(prerelease), version_value,
                         datetime.now(timezone.utc).isoformat().replace("+00:00", "Z"), PACKAGE_ID),
                    )
                    if updated.rowcount != 1:
                        raise ValueError(f"Could not update metadata for {PACKAGE_ID}")
            rollback.pop_all()
        invalidate_cached_update(data_dir)
    print(f"Updated {PACKAGE_ID} to local build {version_text}")
    print("Restart your shell to reload installed completions.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    artifacts = commands.add_parser("artifacts", help="Print the executables reported by Cargo")
    artifacts.add_argument("build_log", type=Path)
    install = commands.add_parser("install", help="Install the built binary and completions")
    install.add_argument("database", type=Path)
    install.add_argument("binary", type=Path)
    install.add_argument("work", type=Path)
    install.add_argument("version_output")
    args = parser.parse_args()

    if args.command == "artifacts":
        print_artifacts(args.build_log)
    else:
        try:
            update(args.database, args.binary, args.work, args.version_output)
        except (OSError, ValueError, sqlite3.Error) as error:
            sys.exit(f"Local build update failed: {error}")


if __name__ == "__main__":
    main()
