#!/usr/bin/env python3
"""Record the Upstream install and upgrade workflow with VHS."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import tomllib


DEMO = Path(__file__).resolve().parents[2] / "media" / "demo"
DEFAULT_TAPE = DEMO / "demo.tape"
DEFAULT_CONFIG = DEMO / "cfg.toml"


def record(workspace, upstream, config_file, tape, video, github_token):
    demo_home = workspace / "home"
    tools = workspace / "bin"
    tools.mkdir()
    (tools / "upstream").symlink_to(upstream)
    config = demo_home / ".upstream" / "config.toml"
    config.parent.mkdir(parents=True)
    shutil.copyfile(config_file, config)
    if github_token:
        auth_file = config.parent / "metadata" / "auth.toml"
        auth_file.parent.mkdir()
        descriptor = os.open(auth_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(descriptor, "w", encoding="utf-8") as auth:
            auth.write(f"[github]\napi_token = {json.dumps(github_token)}\n")

    commands = config.parent / "state" / "symlinks"
    # Resolve the toolchain before switching homes so Go shims aren't needed.
    go_bin = (
        Path(subprocess.check_output(["go", "env", "GOROOT"], text=True).strip())
        / "bin"
    )
    environment = dict(
        os.environ,
        HOME=str(demo_home),
        APPIMAGE_EXTRACT_AND_RUN="1",
        PATH=os.pathsep.join(map(str, (tools, commands, go_bin, os.environ["PATH"]))),
    )
    for kind in ("CONFIG", "DATA", "STATE", "CACHE"):
        environment[f"XDG_{kind}_HOME"] = str(demo_home / kind.lower())
    # Prepare an AppImage delta, a release archive, and a source rebuild off-screen.
    for args in (
        (
            "install",
            "neovim/neovim",
            "--tag",
            "v0.12.7",
            "--kind",
            "app-image",
            "--desktop=false",
        ),
        ("install", "BurntSushi/ripgrep", "--tag", "15.1.0"),
        ("build", "muesli/duf", "--tag", "v0.9.0"),
    ):
        subprocess.run(
            [upstream, *args, "--yes"],
            cwd=workspace,
            env=environment,
            stdout=subprocess.DEVNULL,
            check=True,
        )
    # --output overrides the tape's Output lines, so any tape name works.
    subprocess.run(
        ["vhs", tape, "--output", video], cwd=workspace, env=environment, check=True
    )


def make_previews(video):
    animation = video.with_suffix(".webp")
    still = video.with_name(f"{video.stem}-still.webp")
    scale = "scale=1120:-2:flags=lanczos"
    subprocess.run(
        [
            "ffmpeg",
            "-v",
            "error",
            "-i",
            video,
            "-vf",
            f"fps=10,{scale}",
            "-c:v",
            "libwebp_anim",
            "-quality",
            "88",
            "-compression_level",
            "5",
            "-loop",
            "0",
            animation,
        ],
        check=True,
    )
    subprocess.run(
        [
            "ffmpeg",
            "-v",
            "error",
            "-sseof",
            "-1",
            "-i",
            video,
            "-vf",
            scale,
            "-frames:v",
            "1",
            "-c:v",
            "libwebp",
            "-quality",
            "90",
            still,
        ],
        check=True,
    )
    return animation, still


def main():
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog="Set UPSTREAM_DEMO_GITHUB_TOKEN to supply a GitHub token through the environment.",
    )
    parser.add_argument(
        "--upstream", type=Path, required=True, help="Upstream binary to record"
    )
    parser.add_argument(
        "--config",
        type=Path,
        default=DEFAULT_CONFIG,
        help="Upstream config.toml to use for the recording (default: %(default)s)",
    )
    parser.add_argument(
        "--tape",
        type=Path,
        default=DEFAULT_TAPE,
        help="VHS tape to record; the MP4 and WebP previews are written "
        "alongside it (default: %(default)s)",
    )
    parser.add_argument(
        "--auth-file",
        type=Path,
        help="Use the GitHub token from this Upstream auth.toml if present",
    )
    args = parser.parse_args()
    if not args.config.is_file():
        parser.error(f"config file not found: {args.config}")
    if not args.tape.is_file():
        parser.error(f"tape file not found: {args.tape}")
    github_token = os.environ.pop("UPSTREAM_DEMO_GITHUB_TOKEN", "").strip()
    if not github_token and args.auth_file:
        try:
            with args.auth_file.open("rb") as auth:
                github_token = (
                    tomllib.load(auth).get("github", {}).get("api_token", "").strip()
                )
        except FileNotFoundError:
            pass

    upstream = args.upstream.resolve()
    config_file = args.config.resolve()
    tape = args.tape.resolve()
    output = tape.with_suffix(".mp4")
    with tempfile.TemporaryDirectory(prefix="upstream-recording-") as temp:
        workspace = Path(temp)
        video = workspace / output.name
        record(workspace, upstream, config_file, tape, video, github_token)
        animation, still = make_previews(video)
        files = tuple(
            (source, output.with_name(source.name))
            for source in (video, animation, still)
        )
        # Copy all three files onto the destination filesystem before replacing any originals.
        with tempfile.TemporaryDirectory(
            prefix=".demo-output-", dir=output.parent
        ) as staging:
            for source, destination in files:
                shutil.copyfile(source, Path(staging) / destination.name)
            for _, destination in files:
                (Path(staging) / destination.name).replace(destination)
    for _, destination in files:
        print(f"Generated {destination}")


if __name__ == "__main__":
    main()
