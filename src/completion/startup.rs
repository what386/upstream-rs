use anyhow::Result;

use crate::{
    models::upstream::Package, storage::database::PackageDatabase,
    utils::static_paths::UpstreamPaths,
};

/// Minimal application state for completion requests.
///
/// Read installed package metadata without initializing application state.
pub struct CompletionStartup {
    database: PackageDatabase,
}

impl CompletionStartup {
    pub fn new() -> Result<Self> {
        let paths = UpstreamPaths::new()?;
        Ok(Self {
            database: PackageDatabase::for_path(&paths.metadata.packages_database_file),
        })
    }

    pub fn from_database(database: PackageDatabase) -> Self {
        Self { database }
    }

    pub(crate) fn installed_packages(&self) -> Result<Vec<Package>> {
        self.database.list_packages_read_only()
    }
}
