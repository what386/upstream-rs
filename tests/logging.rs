#![cfg(feature = "testing_donotuseinrelease")]

use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

struct TestHome(PathBuf);

impl TestHome {
    fn new(config: &str) -> Self {
        // Clock resolution varies by platform; parallel tests can share a timestamp.
        static NEXT_HOME: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_HOME.fetch_add(1, Ordering::Relaxed);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();

        let home = Self(std::env::temp_dir().join(format!(
            "upstream-tracing-{}-{nonce}-{id}",
            std::process::id()
        )));

        let config_dir = home.0.join(".config/upstream");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(config_dir.join("config.toml"), config).unwrap();
        home
    }

    fn run(&self, args: &[&str], filter: Option<&str>) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_upstream"));
        command
            .env("UPSTREAM_TEST_HOME", &self.0)
            .env_remove("RUST_LOG");
        if let Some(filter) = filter {
            command.env("RUST_LOG", filter);
        }

        command.arg("--no-pager").args(args).output().unwrap()
    }

    fn events(&self) -> Vec<Value> {
        fs::read_to_string(self.0.join(".upstream/upstream.log"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn update_cache_write_failure_is_logged_without_failing_check() {
    let home = TestHome::new("");
    fs::create_dir_all(home.0.join(".upstream/cache/updates/available.json")).unwrap();

    let result = home.run(&["upgrade", "--check", "--json"], None);

    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{stderr}");
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        serde_json::json!([])
    );

    assert!(stderr.contains("could not save update cache"), "{stderr}");

    let events = home.events();
    let warnings: Vec<_> = events
        .iter()
        .filter(|event| event["fields"]["message"] == "Could not save update cache")
        .collect();

    assert_eq!(warnings.len(), 1, "{events:?}");
    assert_eq!(warnings[0]["level"], "WARN");
    assert!(
        warnings[0]["fields"]["error"]
            .as_str()
            .unwrap()
            .contains("available.json")
    );
}

#[cfg(unix)]
#[test]
fn invalid_utf8_argument_exits_with_a_cli_error() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    let result = Command::new(env!("CARGO_BIN_EXE_upstream"))
        .args(["info", "--"])
        .arg(OsString::from_vec(vec![0xff]))
        .output()
        .unwrap();

    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("Invalid UTF-8 in command-line argument"),
        "{stderr}"
    );

    assert!(!stderr.contains("panicked"), "{stderr}");
}

#[test]
fn failed_update_check_logs_package_and_provider_context() {
    use upstream_rs::{
        models::{
            common::enums::{Channel, Filetype, Provider},
            upstream::Package,
        },
        storage::database::PackageDatabase,
    };

    let home = TestHome::new("");
    let package_id = "gitea:owner/tool";
    let mut package = Package::with_defaults(
        package_id.into(),
        "owner/tool".into(),
        Filetype::Binary,
        None,
        None,
        Channel::Stable,
        Provider::Gitea,
        None,
    );

    package.tag_pattern = Some("[".into()); // Invalid saved glob fails before any provider request.
    PackageDatabase::open(&home.0.join(".upstream/metadata/packages.db"))
        .unwrap()
        .upsert_package(&package)
        .unwrap();

    let output = home.run(&["upgrade", "--check", "--json"], None);
    let rows: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(rows[0]["state"], "failed");
    let events = home.events();
    let error = events
        .iter()
        .find(|event| event["fields"]["message"] == "Package update check failed")
        .expect("failed package check event");

    assert_eq!(error["level"], "ERROR");
    assert_eq!(error["fields"]["package"], package_id);
    assert_eq!(
        error["fields"]["provider"].as_str().unwrap().to_lowercase(),
        "gitea"
    );

    assert!(
        error["fields"]["error"]
            .as_str()
            .unwrap()
            .contains("fetch latest release")
    );
}

#[test]
fn successful_read_only_command_logs_outcome_without_changing_json_output() {
    let home = TestHome::new("");
    let result = home.run(&["list", "--json"], None);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    assert!(result.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        serde_json::json!([])
    );

    let events = home.events();
    assert!(
        events
            .iter()
            .any(|event| event["fields"]["message"] == "Command started")
    );

    let completed = events
        .iter()
        .find(|event| event["fields"]["outcome"] == "success")
        .unwrap();

    assert_eq!(completed["span"]["command"], "list");
    assert!(completed["fields"]["elapsed_ms"].is_u64());
    assert!(!events.iter().any(|event| event["level"] == "DEBUG"));
    assert!(!home.0.join(".upstream/log.jsonl").exists());
}

#[test]
fn debug_level_adds_diagnostics_and_error_filter_preserves_command_context() {
    let home = TestHome::new("[logging]\nlevel = 'debug'\n");
    assert!(home.run(&["list", "--json"], None).status.success());
    assert!(home.events().iter().any(|event| event["level"] == "DEBUG"));
    fs::remove_file(home.0.join(".upstream/upstream.log")).unwrap();
    let result = home.run(&["info", "missing-package", "--json"], Some("error"));
    assert!(!result.status.success());
    let events = home.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["fields"]["outcome"], "failure");
    assert_eq!(events[0]["span"]["command"], "info");
    assert!(events[0]["fields"]["error"].is_string());
}

#[test]
fn disabled_logging_and_early_requests_do_not_create_a_log() {
    let home = TestHome::new("[logging]\nenabled = false\n");
    assert!(
        home.run(&["list", "--json"], Some("trace"))
            .status
            .success()
    );

    assert!(!home.0.join(".upstream/upstream.log").exists());
    let home = TestHome::new("");
    assert!(home.run(&["--help"], None).status.success());
    let completion = home.run(&["__complete", "info", "0", "--", "missing"], None);
    assert!(completion.status.success());
    assert!(completion.stdout.is_empty());
    assert!(completion.stderr.is_empty());

    assert!(!home.0.join(".upstream/upstream.log").exists());
}

#[test]
fn tab_completion_leaves_an_old_package_database_for_normal_startup_to_migrate() {
    use upstream_rs::{
        models::{
            common::enums::{Channel, Filetype, Provider},
            upstream::Package,
        },
        storage::database::{PACKAGE_DB_SCHEMA_VERSION, PackageDatabase},
    };

    let home = TestHome::new("");
    let path = home.0.join(".upstream/metadata/packages.db");
    let mut database = PackageDatabase::open(&path).unwrap();
    database
        .upsert_package(&Package::with_defaults(
            "github:owner/fixture".into(),
            "owner/fixture".into(),
            Filetype::Binary,
            None,
            None,
            Channel::Stable,
            Provider::Github,
            None,
        ))
        .unwrap();

    let completion = ["__complete", "info", "0", "--", "fix"];
    assert_eq!(home.run(&completion, None).stdout, b"fixture\n");

    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "ALTER TABLE packages DROP COLUMN tag_pattern;
             ALTER TABLE packages DROP COLUMN build_profile;
             ALTER TABLE package_executables DROP COLUMN position;
             PRAGMA user_version = 14;",
        )
        .unwrap();
    let output = home.run(&completion, None);
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
    let version = || {
        connection
            .query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .unwrap()
    };

    assert_eq!(version(), 14);

    let output = home.run(&["list", "--json"], None);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert_eq!(version(), PACKAGE_DB_SCHEMA_VERSION);
    assert_eq!(home.run(&completion, None).stdout, b"fixture\n");
}

#[test]
fn auth_commands_do_not_log_token_values() {
    let home = TestHome::new("[logging]\nlevel = 'debug'\n");
    let token = "tracing-test-private-token";
    assert!(
        home.run(&["auth", "set", &format!("github.api_token={token}")], None)
            .status
            .success()
    );

    let result = home.run(&["auth", "get", "github.api_token"], None);
    assert!(result.status.success());
    assert!(String::from_utf8_lossy(&result.stdout).contains(token));
    let log = fs::read_to_string(home.0.join(".upstream/upstream.log")).unwrap();
    assert!(!log.contains(token));
    assert!(log.contains("auth set"));
    assert!(log.contains("auth get"));
}

#[test]
fn invalid_auth_assignments_fail_without_exposing_tokens() {
    let home = TestHome::new("[logging]\nlevel = 'debug'\n");
    let secret = "fake-token-for-redaction-test";
    let result = home.run(
        &[
            "auth",
            "set",
            "github.api_token=valid-test-value",
            &format!("gitub.api_token={secret}"),
            secret,
        ],
        None,
    );

    assert!(!result.status.success());
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(!stdout.contains("Auth saved."));
    assert!(!stdout.contains(secret));
    assert!(!String::from_utf8_lossy(&result.stderr).contains(secret));
    let log = home.0.join(".upstream/upstream.log");
    assert!(!fs::read_to_string(log).unwrap().contains(secret));
}

#[test]
fn invalid_configuration_still_logs_command_failure() {
    let home = TestHome::new("invalid toml");
    assert!(!home.run(&["list", "--json"], None).status.success());
    assert!(
        home.events()
            .iter()
            .any(|event| event["fields"]["outcome"] == "failure")
    );
}

#[test]
fn config_reset_recovers_from_invalid_toml() {
    let home = TestHome::new("invalid toml");
    let result = home.run(&["config", "reset", "--yes"], None);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    assert!(home.run(&["list", "--json"], None).status.success());
}

#[cfg(unix)]
#[test]
fn read_only_commands_and_config_edit_work_while_locked() {
    let home = TestHome::new("");
    assert!(home.run(&["list", "--json"], None).status.success());
    let lock = fs::OpenOptions::new()
        .write(true)
        .open(home.0.join(".upstream/state/lock"))
        .unwrap();

    lock.try_lock().unwrap();
    assert!(home.run(&["list", "--json"], None).status.success());

    fs::write(home.0.join(".config/upstream/config.toml"), "invalid toml").unwrap();
    let editor = home.0.join("editor");
    fs::write(
        &editor,
        "#!/bin/sh\nprintf '[download]\\nlow_threads = 6\\n' > \"$1\"\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&editor, fs::Permissions::from_mode(0o700)).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_upstream"))
        .env("UPSTREAM_TEST_HOME", &home.0)
        .env("EDITOR", &editor)
        .env_remove("VISUAL")
        .args(["--no-pager", "config", "edit"])
        .output()
        .unwrap();

    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    assert!(home.run(&["list", "--json"], None).status.success());
}
