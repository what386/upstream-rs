use anyhow::{Result, anyhow};

use crate::{
    application::operations::hooks_op::{check, cleanup, initialize},
    output,
    utils::static_paths::UpstreamPaths,
};

pub fn run_hooks_init(paths: &UpstreamPaths) -> Result<()> {
    initialize(paths)?;
    println!(
        "{}",
        output::success("Hooks complete: shell integration initialized.")
    );

    Ok(())
}

pub fn run_hooks_check(paths: &UpstreamPaths) -> Result<()> {
    let report = check(paths)?;
    println!("{}", output::title("Hooks check"));
    for line in &report.messages {
        println!("  {line}");
    }

    if report.ok {
        println!("{}", output::success("Hooks check passed."));
        return Ok(());
    }

    Err(anyhow!("Hook check failed"))
}

pub fn run_hooks_clean(paths: &UpstreamPaths) -> Result<()> {
    cleanup(paths)?;
    println!(
        "{}",
        output::success("Hooks complete: shell integration removed.")
    );

    Ok(())
}
