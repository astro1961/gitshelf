pub mod asset_ranker;
pub mod aur;
pub mod catalog;
pub mod config;
pub mod db;
mod flatpak;
pub mod forge;
pub mod github;
pub mod gitlab;
pub mod http;
pub mod i18n;
pub mod image_cache;
pub mod installer;
pub mod models;
pub mod platform;
pub mod readme_parser;
pub mod sources;
pub mod theme;
pub mod translate;

// Only transport settings are shared. Credentials belong to individual requests.
pub(crate) fn shared_http() -> anyhow::Result<reqwest::Client> {
    http::api_client()
}

pub mod terminal;
