// These tests intentionally run real external build toolchains. They are gated to Linux because
// cargo xwin executes the test binary under Wine, where the host's Cargo, Go, Zig, CMake, and
// .NET installations are not available.
#![cfg(target_os = "linux")]

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use upstream_rs::routines::build::profiles::{
    BuildProfileHandler, cmake::CmakeProfile, dotnet::DotnetProfile, go::GoProfile,
    rust::RustProfile, zig::ZigProfile,
};
use walkdir::WalkDir;

fn tool_available(tool: &str) -> bool {
    let path = env::var_os("PATH").unwrap_or_else(|| "/bin:/usr/bin".into());
    let available = env::split_paths(&path).any(|directory| {
        match fs::symlink_metadata(directory.join(tool)) {
            // A broken link or non-executable file is present and should fail the build.
            Ok(metadata) => !metadata.is_dir(),
            Err(error) => !matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ),
        }
    });

    if !available {
        eprintln!("Skipping source-build fixture: {tool} is missing from PATH");
    }

    available
}

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/repositories")
        .join(name)
}

fn copy_fixture(name: &str) -> (PathBuf, impl Drop) {
    let destination = std::env::temp_dir().join(format!(
        "upstream-build-fixture-{}-{}",
        name,
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ));

    let source = fixture_path(name);

    for entry in WalkDir::new(&source) {
        let entry = entry.expect("walk fixture");
        let relative = entry.path().strip_prefix(&source).expect("fixture prefix");
        let path = destination.join(relative);
        if entry.file_type().is_dir() {
            fs::create_dir_all(path).expect("create fixture directory");
        } else {
            fs::create_dir_all(path.parent().expect("fixture parent"))
                .expect("create fixture parent");
            fs::copy(entry.path(), path).expect("copy fixture file");
        }
    }

    struct Cleanup(PathBuf);

    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    (destination.clone(), Cleanup(destination))
}

fn build_fixture<P: BuildProfileHandler>(
    profile: P,
    name: &str,
    target_hint: &str,
    expected_artifact: &str,
) -> (PathBuf, impl Drop) {
    let (workspace, cleanup) = copy_fixture(name);
    let mut callback = None;

    assert!(profile.detect(&workspace));
    let artifact = profile
        .run_build(&workspace, target_hint, &mut callback)
        .expect("build fixture repository");

    assert_eq!(artifact.len(), 1);
    let artifact = &artifact[0];

    assert_eq!(
        artifact.file_name().and_then(|name| name.to_str()),
        Some(expected_artifact)
    );

    assert!(
        artifact.is_file(),
        "missing artifact at {}",
        artifact.display()
    );

    (artifact.clone(), cleanup)
}

fn assert_dotnet_launches(fixture: &str) {
    if !tool_available("dotnet") {
        return;
    }

    let (artifact, _cleanup) =
        build_fixture(DotnetProfile, fixture, "friendly-dotnet", "dotnet-fixture");

    let isolated = artifact.parent().unwrap().join("isolated");
    fs::create_dir(&isolated).unwrap();
    let installed = isolated.join("dotnet-fixture");
    fs::copy(&artifact, &installed).unwrap();
    let result = Command::new(installed)
        .current_dir(&isolated)
        .env("DOTNET_BUNDLE_EXTRACT_BASE_DIR", isolated.join("cache"))
        .output()
        .expect("run standalone .NET artifact");

    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    assert_eq!(
        String::from_utf8_lossy(&result.stdout).trim(),
        "dotnet fixture"
    );
}

#[test]
fn builds_a_real_single_package_repository() {
    build_fixture(RustProfile, "rust", "friendly-single", "single-fixture");
}

#[test]
fn builds_a_real_virtual_workspace_member() {
    build_fixture(RustProfile, "rust-workspace", "app", "workspace-fixture");
}

#[test]
fn builds_a_real_go_repository() {
    if tool_available("go") {
        build_fixture(GoProfile, "go", "friendly-go", "fixture-go");
    }
}

#[test]
fn builds_a_real_dotnet_repository() {
    assert_dotnet_launches("dotnet-sln");
}

#[test]
fn builds_a_real_dotnet_slnx_repository() {
    assert_dotnet_launches("dotnet-slnx");
}

#[test]
fn builds_a_real_zig_repository() {
    if tool_available("zig") {
        build_fixture(ZigProfile, "zig", "friendly-zig", "zig-fixture");
    }
}

#[test]
fn builds_a_real_cmake_repository() {
    build_fixture(CmakeProfile, "cmake", "friendly-cmake", "cmake-fixture");
}
