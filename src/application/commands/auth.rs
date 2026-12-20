use super::format_settings;
use crate::output::Status;
use crate::{
    application::operations::auth_op::AuthUpdater, output, output::pager,
    storage::system::auth::AuthStorage, utils::static_paths::UpstreamPaths,
};
use anyhow::{Result, anyhow};

pub fn run_set(set_keys: Vec<String>, paths: &UpstreamPaths) -> Result<()> {
    if set_keys.is_empty() {
        return Err(anyhow!("At least one auth assignment is required"));
    }

    let mut auth_storage = AuthStorage::new(&paths.metadata.auth_file)?;
    let mut auth_updater = AuthUpdater::new(&mut auth_storage);

    output::println(output::title("Auth set"));

    if set_keys.len() > 1 {
        let results = auth_updater.set_bulk(&set_keys);
        for applied in &results.applied {
            output::status_line(Status::Ok, &applied.key, "updated");
        }

        for (key, err) in &results.failures {
            output::status_line(Status::Fail, key, err);
        }

        if !results.failures.is_empty() {
            return Err(anyhow!(
                "{} auth assignment(s) failed",
                results.failures.len()
            ));
        }
    } else {
        let applied = auth_updater.set_key(&set_keys[0])?;
        output::status_line(Status::Ok, &applied.key, "updated");
    }

    output::println(output::success("Auth saved."));
    Ok(())
}

pub fn run_get(get_keys: Vec<String>, paths: &UpstreamPaths) -> Result<()> {
    if get_keys.is_empty() {
        return Err(anyhow!("At least one auth key is required"));
    }

    let mut auth_storage = AuthStorage::new(&paths.metadata.auth_file)?;
    let auth_updater = AuthUpdater::new(&mut auth_storage);

    println!("{}", output::title("Auth get"));

    if get_keys.len() > 1 {
        let results = auth_updater.get_bulk(&get_keys);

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
        let value = auth_updater.get_key(&get_keys[0])?;
        output::kv(&get_keys[0], value);
    }

    Ok(())
}

pub fn run_list(paths: &UpstreamPaths) -> Result<()> {
    let auth_storage = AuthStorage::new(&paths.metadata.auth_file)?;

    let flattened = auth_storage.get_flattened_auth();

    if flattened.is_empty() {
        println!("{}", output::warning("No auth tokens configured."));
        return Ok(());
    }

    pager::page_text(Some("Current auth"), &format_settings(flattened))?;

    Ok(())
}

pub fn run_reset(paths: &UpstreamPaths) -> Result<()> {
    let mut auth_storage = AuthStorage::new(&paths.metadata.auth_file)?;

    output::confirm_or_cancel("Reset all auth tokens to empty?", false)?;
    auth_storage.reset_to_defaults()?;
    output::println(output::success("Auth reset to defaults."));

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

    output::println(output::title("Auth edit"));
    if !output::is_quiet() {
        output::action_note(format!("Opening with {}", editor));
    }

    let status = std::process::Command::new(&editor)
        .arg(&paths.metadata.auth_file)
        .status()?;

    if status.success() {
        output::println(output::success("Editor closed."));

        match AuthStorage::new(&paths.metadata.auth_file) {
            Ok(_) => output::println(output::success("Auth file is valid.")),
            Err(e) => {
                println!(
                    "{}",
                    output::warning(format!("Auth file may have errors: {}", e))
                );

                output::action_note("Fix manually or run 'upstream auth reset'.");
            }
        }
    } else {
        println!("{}", output::warning("Editor exited with error."));
    }

    Ok(())
}
