use anyhow::Result;
use jiff::civil::Date;

use crate::{
    application::{
        commands::{build, install, search},
        context::CommandContext,
    },
    models::{
        common::enums::{Channel, Filetype, Provider, TrustMode},
        provider::{RepositorySearchFilters, RepositorySearchResult},
        upstream::{InstallType, config::AppConfig},
    },
    output,
    utils::static_paths::UpstreamPaths,
};

#[allow(clippy::too_many_arguments)]
pub async fn run(
    query_words: Vec<String>,
    provider: Option<Provider>,
    base_url: Option<String>,
    limit: u32,
    language: Option<String>,
    topic: Option<String>,
    min_stars: Option<u64>,
    max_stars: Option<u64>,
    pushed_after: Option<Date>,
    include_forks: bool,
    include_archived: bool,
    kind: Option<Filetype>,
    channel: Channel,
    tag_pattern: Option<String>,
    match_pattern: Option<String>,
    exclude_pattern: Option<String>,
    desktop: Option<bool>,
    trust_mode: Option<TrustMode>,
    dry_run: bool,
    paths: &UpstreamPaths,
    app_config: &AppConfig,
) -> Result<()> {
    let query = query_words.join(" ").trim().to_string();
    if query.is_empty() {
        println!("{}", output::warning("Search query cannot be empty."));
        return Ok(());
    }

    let provider = provider.unwrap_or(Provider::Github);
    let context = CommandContext::new(paths, app_config)?;
    let install_type = context
        .provider_manager
        .install_type_override(&provider, base_url.as_deref())?
        .unwrap_or(InstallType::Release);

    if install_type == InstallType::Build
        && (kind.is_some()
            || match_pattern.is_some()
            || exclude_pattern.is_some()
            || trust_mode.is_some())
    {
        anyhow::bail!(
            "--kind, --match, --exclude, and --trust apply only to release-asset installs"
        );
    }

    let search = search::search_repositories(
        query,
        provider,
        base_url,
        limit,
        RepositorySearchFilters::new(
            language,
            topic,
            min_stars,
            max_stars,
            pushed_after,
            include_forks,
            include_archived,
        ),
        &context.provider_manager,
    )
    .await?;

    if search.results.is_empty() {
        println!("{}", output::warning("No repositories found."));
        return Ok(());
    }

    let choices = SearchChoiceTable::from_results(&search.results, &search.provider);
    let mut prompt = format!("Find: '{}' via {}", search.query, search.provider);
    if install_type == InstallType::Build {
        prompt.push_str(" (build from source)");
    }

    let Some(selected) = output::select_from_table(prompt, &choices.headers, &choices.rows)? else {
        println!("{}", output::warning("Cancelled"));
        return Ok(());
    };

    let result = &search.results[selected];
    println!(
        "{}",
        output::title(format!("Selected {}", result.repo_slug))
    );

    if install_type == InstallType::Build {
        return build::run(
            result.repo_slug.clone(),
            None,
            None,
            None,
            Some(search.provider),
            search.base_url,
            channel,
            desktop,
            None,
            dry_run,
            paths,
            app_config,
        )
        .await;
    }

    install::run(
        result.repo_slug.clone(),
        kind.unwrap_or(Filetype::Auto),
        None,
        None,
        tag_pattern,
        Some(search.provider),
        search.base_url,
        channel,
        match_pattern,
        exclude_pattern,
        desktop,
        trust_mode.unwrap_or(TrustMode::BestEffort),
        dry_run,
        paths,
        app_config,
    )
    .await
}

struct SearchChoiceTable {
    headers: Vec<String>,
    rows: Vec<String>,
}

impl SearchChoiceTable {
    fn from_results(results: &[RepositorySearchResult], provider: &Provider) -> Self {
        let width = (console::Term::stdout().size().1 as usize).saturating_sub(2);
        let table = search::table_for_results(results, provider, width);
        Self {
            headers: vec![
                format!("  {}", table.header),
                format!("  {}", table.divider),
            ],
            rows: table.rows,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SearchChoiceTable;
    use crate::models::provider::{RepositorySearchResult, SearchMetadataValue};
    use jiff::Timestamp;

    fn result(repo_slug: &str, display_name: &str) -> RepositorySearchResult {
        RepositorySearchResult {
            repo_slug: repo_slug.to_string(),
            display_name: display_name.to_string(),
            description: "fast search".to_string(),
            metadata: vec![
                ("stars".into(), SearchMetadataValue::Integer(51_000)),
                ("lang".into(), SearchMetadataValue::Text("Rust".into())),
            ],
            updated_at: "2026-06-13T00:00:00Z".parse::<Timestamp>().unwrap(),
        }
    }

    #[test]
    fn appimagehub_choices_show_names_and_stable_ids() {
        let mut entry = result("2259793", "Krita");
        entry.metadata.clear();
        let table = SearchChoiceTable::from_results(
            &[entry],
            &crate::models::common::enums::Provider::AppImageHub,
        );

        assert!(table.headers[0].contains("Name / ID"));
        assert!(!table.headers[0].contains("Stars"));
        assert!(!table.headers[0].contains("Lang"));
        assert!(table.rows[0].contains("Krita (2259793)"));
        assert!(!table.rows[0].contains("51k"));
    }

    #[test]
    fn search_choice_table_contains_aligned_install_relevant_fields() {
        let table = SearchChoiceTable::from_results(
            &[result("BurntSushi/ripgrep", "ripgrep")],
            &crate::models::common::enums::Provider::Github,
        );

        let choice = &table.rows[0];

        assert!(table.headers[0].contains("Slug"));
        assert!(table.headers[0].contains("Stars"));
        assert!(table.headers[0].contains("Updated"));
        assert!(table.headers[1].trim().chars().all(|ch| ch == '-'));
        assert!(choice.contains("BurntSushi/ripgrep"));
        assert!(choice.contains("51k"));
        assert!(choice.contains("Rust"));
        assert!(choice.contains("fast search"));
    }
}
