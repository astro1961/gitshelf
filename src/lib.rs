pub mod asset_ranker;
pub mod aur;
pub mod catalog;
pub mod config;
pub mod db;
mod flatpak;
pub mod forge;
pub mod gitlab;
pub mod github;
pub mod image_cache;
pub mod installer;
pub mod models;
pub mod readme_parser;
pub mod sources;
pub mod theme;
pub mod translate;

// Only transport settings are shared. Credentials belong to individual requests.
fn shared_http() -> anyhow::Result<reqwest::Client> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()?;
    Ok(CLIENT.get_or_init(|| client).clone())
}

mod terminal;
