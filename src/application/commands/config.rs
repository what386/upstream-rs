use std::{collections::HashMap, fs, io::ErrorKind, path::Path};

use anyhow::{Context, Result, anyhow, ensure};

use super::format_settings;
use crate::{
    application::{cancellation, operations::config_op::ConfigUpdater},
    output::{
        self, Status,
        editor::{Draft, Editor, Field, Input, Section},
        pager,
    },
    storage::system::{config::ConfigStorage, lock::LockStorage},
    utils::static_paths::UpstreamPaths,
};

pub fn run_set(set_keys: Vec<String>, paths: &UpstreamPaths) -> Result<()> {
    if set_keys.is_empty() {
        return Err(anyhow!("At least one configuration assignment is required"));
    }

    let mut config_storage = ConfigStorage::new(&paths.config.config_file)?;
    let mut config_updater = ConfigUpdater::new(&mut config_storage);

    output::println(output::title("Config set"));

    if set_keys.len() > 1 {
        let results = config_updater.set_bulk(&set_keys);
        for applied in &results.applied {
            output::status_line(
                Status::Ok,
                &applied.key,
                format!("set to '{}'", applied.display_value),
            );
        }

        for (key, err) in &results.failures {
            output::status_line(Status::Fail, key, err);
        }
    } else {
        let applied = config_updater.set_key(&set_keys[0])?;
        output::status_line(
            Status::Ok,
            &applied.key,
            format!("set to '{}'", applied.display_value),
        );
    }

    output::println(output::success("Configuration saved."));
    Ok(())
}

pub fn run_get(get_keys: Vec<String>, paths: &UpstreamPaths) -> Result<()> {
    if get_keys.is_empty() {
        return Err(anyhow!("At least one configuration key is required"));
    }

    let mut config_storage = ConfigStorage::new(&paths.config.config_file)?;
    let config_updater = ConfigUpdater::new(&mut config_storage);

    println!("{}", output::title("Config get"));

    if get_keys.len() > 1 {
        let results = config_updater.get_bulk(&get_keys);

        if results.values.is_empty() {
            println!("{}", output::warning("No values found."));
        } else {
            for (key, value) in results.values {
                output::kv(&key, value);
            }
        }

        for (key, err) in results.failures {
            output::status_line(Status::Fail, key, err);
        }
    } else {
        let value = config_updater.get_key(&get_keys[0])?;
        output::kv(&get_keys[0], value);
    }

    Ok(())
}

pub fn run_list(paths: &UpstreamPaths) -> Result<()> {
    let config_storage = ConfigStorage::new(&paths.config.config_file)?;

    let flattened = config_storage.get_flattened_config();

    if flattened.is_empty() {
        println!("{}", output::warning("No configuration found."));
        return Ok(());
    }

    pager::page_text(Some("Current configuration"), &format_settings(flattened))?;

    Ok(())
}

pub fn run_reset(paths: &UpstreamPaths) -> Result<()> {
    output::confirm_or_cancel("Reset all configuration to defaults?", false)?;
    ConfigStorage::with_defaults(&paths.config.config_file).save_config()?;
    output::println(output::success("Configuration reset to defaults."));

    Ok(())
}

pub fn run_edit(paths: &UpstreamPaths) -> Result<()> {
    let editor = std::env::var("EDITOR")
        .or_else(|_| std::env::var("VISUAL"))
        .unwrap_or_else(|_| {
            if cfg!(target_os = "windows") {
                "notepad".to_string()
            } else {
                "nano".to_string()
            }
        });

    output::println(output::title("Config edit"));
    if !output::is_quiet() {
        output::action_note(format!("Opening with {}", editor));
    }

    let status = std::process::Command::new(&editor)
        .arg(&paths.config.config_file)
        .status()?;

    if status.success() {
        output::println(output::success("Editor closed."));

        // Validate the config can still be loaded
        match ConfigStorage::new(&paths.config.config_file) {
            Ok(_) => output::println(output::success("Configuration is valid.")),
            Err(e) => {
                println!(
                    "{}",
                    output::warning(format!("Configuration may have errors: {}", e))
                );

                output::action_note("Fix manually or run 'upstream config reset'.");
            }
        }
    } else {
        println!("{}", output::warning("Editor exited with error."));
    }

    Ok(())
}

const SECTIONS: &[Section] = &[
    Section {
        name: "Download",
        fields: &[
            Field {
                key: "download.low_threshold_mb",
                label: "low_threshold_mb",
                description: "Size in MiB at which downloads start using the low thread count.",
                input: Input::Integer,
            },
            Field {
                key: "download.high_threshold_mb",
                label: "high_threshold_mb",
                description: "Downloads at or above this size in MiB use the high thread count.",
                input: Input::Integer,
            },
            Field {
                key: "download.low_threads",
                label: "low_threads",
                description: "Parallel download connections between the two size thresholds.",
                input: Input::Integer,
            },
            Field {
                key: "download.high_threads",
                label: "high_threads",
                description: "Parallel download connections at or above the high size threshold.",
                input: Input::Integer,
            },
        ],
    },
    Section {
        name: "Concurrency",
        fields: &[
            Field {
                key: "concurrency.check_concurrency",
                label: "check_concurrency",
                description: "Packages checked for updates at once.",
                input: Input::Integer,
            },
            Field {
                key: "concurrency.install_concurrency",
                label: "install_concurrency",
                description: "Packages installed or upgraded at once.",
                input: Input::Integer,
            },
        ],
    },
    Section {
        name: "Logging",
        fields: &[
            Field {
                key: "logging.enabled",
                label: "enabled",
                description: "Write diagnostic logs to upstream.log.",
                input: Input::Toggle,
            },
            Field {
                key: "logging.level",
                label: "level",
                description: "Minimum severity of messages written to the log.",
                input: Input::Choice(&["error", "warn", "info", "debug", "trace"]),
            },
            Field {
                key: "logging.vacuum",
                label: "vacuum",
                description: "Number of recent log lines kept during cleanup.",
                input: Input::Integer,
            },
            Field {
                key: "logging.max_size_mb",
                label: "max_size_mb",
                description: "Maximum log size in MiB. Use 0 to disable the size limit.",
                input: Input::Integer,
            },
        ],
    },
    Section {
        name: "Integration",
        fields: &[
            Field {
                key: "integration.systemd_units",
                label: "systemd_units",
                description: "Install bundled systemd user units on Linux.",
                input: Input::Toggle,
            },
            Field {
                key: "integration.systemd_daemon_reload",
                label: "systemd_daemon_reload",
                description: "Reload the systemd user manager after unit files change.",
                input: Input::Toggle,
            },
            Field {
                key: "integration.shell_completions",
                label: "shell_completions",
                description: "Install shell completions bundled with packages.",
                input: Input::Toggle,
            },
            Field {
                key: "integration.generate_shell_completions",
                label: "generate_shell_completions",
                description: "Run eligible package executables to generate missing completions.",
                input: Input::Toggle,
            },
        ],
    },
    Section {
        name: "Output",
        fields: &[
            Field {
                key: "output.pager",
                label: "pager",
                description: "Page long output in interactive terminals.",
                input: Input::Toggle,
            },
            Field {
                key: "output.color",
                label: "color",
                description: "Control when Upstream uses color in formatted output.",
                input: Input::Choice(&["auto", "always", "never"]),
            },
        ],
    },
];

const EDITOR: Editor = Editor {
    title: "Configuration",
    review_title: "Review configuration changes",
    empty_review_title: "No configuration changes",
    sections: SECTIONS,
};

impl Draft for ConfigStorage {
    fn values(&self) -> HashMap<String, String> {
        self.get_flattened_config()
    }

    fn stage(&mut self, key: &str, value: &str) -> Result<()> {
        self.stage_value(key, value)
    }

    fn stage_defaults(&mut self) {
        ConfigStorage::stage_defaults(self);
    }
}

pub fn run_tui(paths: &UpstreamPaths) -> Result<()> {
    let path = &paths.config.config_file;
    let original_file = read_config_file(path)?;
    let mut draft = ConfigStorage::new(path)?;
    let defaults = ConfigStorage::with_defaults(path).get_flattened_config();

    if EDITOR.run(&mut draft, &defaults)? {
        let _lock = LockStorage::acquire(paths, "config tui")?;
        ensure!(
            read_config_file(path)? == original_file,
            "Configuration changed while the editor was open. Reopen `upstream config tui` to edit the latest version."
        );

        cancellation::check()?;
        draft.save_config()?;
        output::println(output::success("Configuration saved."));
    }

    Ok(())
}

fn read_config_file(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Failed to read '{}'", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menus_cover_every_config_key_once_with_the_matching_input() {
        let defaults = ConfigStorage::with_defaults(Path::new("unused"));
        let mut keys = defaults.get_flattened_config();
        for field in SECTIONS.iter().flat_map(|section| section.fields) {
            assert!(keys.remove(field.key).is_some(), "{}", field.key);
            let value = defaults.try_get_value::<toml::Value>(field.key).unwrap();
            match (&field.input, value) {
                (Input::Toggle, toml::Value::Boolean(_))
                | (Input::Integer, toml::Value::Integer(_)) => {}
                (Input::Choice(choices), toml::Value::String(value)) => {
                    assert!(choices.contains(&value.as_str()), "{}", field.key);
                }
                _ => panic!("Editor input does not match the type of {}", field.key),
            }
        }

        assert!(
            keys.is_empty(),
            "Settings missing from the editor: {keys:?}"
        );
    }
}
