use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use rusqlite::{Connection, Transaction, params};

use crate::models::upstream::{Package, PackageExecutable};

pub(super) fn load_executables(conn: &Connection, package: &mut Package) -> Result<()> {
    let mut statement = conn
        .prepare(
            "SELECT path, name, position IS NULL FROM package_executables
             WHERE package_id = ?1 ORDER BY position NULLS LAST, name",
        )
        .with_context(|| format!("Failed to prepare executable query for '{}'", package.id))?;

    let rows = statement
        .query_map([&package.id], |row| {
            let executable = PackageExecutable {
                path: PathBuf::from(row.get::<_, String>(0)?),
                name: row.get(1)?,
            };

            Ok((executable, row.get::<_, bool>(2)?))
        })
        .with_context(|| format!("Failed to load executables for '{}'", package.id))?;

    let mut executables = Vec::new();
    let mut legacy_order = false;
    for row in rows {
        let (executable, is_legacy) = row.context("Failed to decode executable alias")?;
        executables.push(executable);
        legacy_order |= is_legacy;
    }

    package.executables = executables;
    package.executable_order_is_legacy = legacy_order;
    Ok(())
}

pub(super) fn load_executables_for_packages(
    conn: &Connection,
    packages: &mut [Package],
) -> Result<()> {
    for package in packages {
        load_executables(conn, package)?;
    }

    Ok(())
}

pub(super) fn replace_executables(tx: &Transaction<'_>, package: &Package) -> Result<()> {
    tx.execute(
        "DELETE FROM package_executables WHERE package_id = ?1",
        [&package.id],
    )
    .with_context(|| format!("Failed to clear executable aliases for '{}'", package.id))?;

    for (position, executable) in package.executables.iter().enumerate() {
        let path = executable.path.to_str().ok_or_else(|| {
            anyhow!(
                "Executable path '{}' is not valid UTF-8",
                executable.path.display()
            )
        })?;

        let position = (!package.executable_order_is_legacy).then_some(i64::try_from(position)?);
        tx.execute(
            "INSERT INTO package_executables (package_id, path, name, position)
             VALUES (?1, ?2, ?3, ?4)",
            params![package.id, path, executable.name, position],
        )
        .with_context(|| {
            format!(
                "Failed to store executable alias '{}' for package '{}'",
                executable.name, package.id
            )
        })?;
    }

    Ok(())
}
