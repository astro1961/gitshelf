use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslateProviderKind {
    DeepL,
    Google,
    LibreTranslate,
    OpenAi,
    Yandex,
    Microsoft,
    Disabled,
}

impl TranslateProviderKind {
    pub fn as_id(&self) -> &'static str {
        match self {
            Self::DeepL => "deepl",
            Self::Google => "google",
            Self::LibreTranslate => "libretranslate",
            Self::OpenAi => "openai",
            Self::Yandex => "yandex",
            Self::Microsoft => "microsoft",
            Self::Disabled => "disabled",
        }
    }

    pub fn from_id(id: &str) -> Self {
        match id.trim().to_lowercase().as_str() {
            "deepl" => Self::DeepL,
            "google" => Self::Google,
            "libretranslate" | "libre" => Self::LibreTranslate,
            "openai" | "llm" => Self::OpenAi,
            "yandex" => Self::Yandex,
            "microsoft" | "azure" => Self::Microsoft,
            _ => Self::Disabled,
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::DeepL => "DEEPL",
            Self::Google => "GOOGLE",
            Self::LibreTranslate => "LIBRE",
            Self::OpenAi => "LLM",
            Self::Yandex => "YANDEX",
            Self::Microsoft => "MS",
            Self::Disabled => "OFF",
        }
    }

    pub fn default_endpoint(&self) -> &'static str {
        match self {
            Self::DeepL => "https://api-free.deepl.com/v2/translate",
            Self::Google => "https://translate.googleapis.com/translate_a/single",
            Self::LibreTranslate => "https://libretranslate.com/translate",
            Self::OpenAi => "https://api.openai.com/v1/chat/completions",
            Self::Yandex => "https://translate.api.cloud.yandex.net/translate/v2/translate",
            Self::Microsoft => {
                "https://api.cognitive.microsofttranslator.com/translate?api-version=3.0"
            }
            Self::Disabled => "",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranslationConfig {
    pub provider: TranslateProviderKind,
    pub target_lang: String,
    pub api_key: String,
    pub endpoint: String,
    pub model: String,
    pub folder_id: String, // Yandex folder_id or Azure region
    pub auto_translate: bool,
    pub protect_code_blocks: bool,
}

impl Default for TranslationConfig {
    fn default() -> Self {
        Self {
            provider: TranslateProviderKind::Google,
            target_lang: crate::i18n::Lang::detect_system()
                .translation_target_code()
                .into(),
            api_key: String::new(),
            endpoint: TranslateProviderKind::Google.default_endpoint().into(),
            model: "gpt-4o-mini".into(),
            folder_id: String::new(),
            auto_translate: false,
            protect_code_blocks: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallConfig {
    pub create_desktop_entry: bool,
    pub symlink_cli_binaries: bool,
    pub hide_foreign_linux_pkgs: bool,
}

impl Default for InstallConfig {
    fn default() -> Self {
        Self {
            create_desktop_entry: true,
            symlink_cli_binaries: true,
            hide_foreign_linux_pkgs: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiConfig {
    pub view_mode: String, // "grid" | "list"
    pub sidebar_collapsed: bool,
    #[serde(default = "default_touchpad_speed")]
    pub touchpad_speed: i32,
    #[serde(default = "default_language")]
    pub language: String, // "auto" | "en" | "ru" | "ua" | "zh"
}

fn default_language() -> String {
    "auto".into()
}

fn default_touchpad_speed() -> i32 {
    if fs::read_to_string("/proc/bus/input/devices")
        .is_ok_and(|s| s.lines().any(|line| line == r#"N: Name="bcm5974""#))
    {
        160
    } else {
        100
    }
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            view_mode: "grid".into(),
            sidebar_collapsed: false,
            touchpad_speed: default_touchpad_speed(),
            language: default_language(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncConfig {
    #[serde(default = "default_updates_interval_mins")]
    pub updates_interval_mins: u32,
    #[serde(default = "default_news_interval_mins")]
    pub news_interval_mins: u32,
}

fn default_updates_interval_mins() -> u32 {
    30
}

fn default_news_interval_mins() -> u32 {
    60
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            updates_interval_mins: default_updates_interval_mins(),
            news_interval_mins: default_news_interval_mins(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub forge_host: String,
    #[serde(default)]
    pub gitlab_host: String,
    #[serde(default)]
    pub forge_tokens: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub gitlab_tokens: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub github_token: String,
    #[serde(default)]
    pub github_client_id: String,
    #[serde(default)]
    pub sync: SyncConfig,
    #[serde(default)]
    pub translation: TranslationConfig,
    #[serde(default)]
    pub install: InstallConfig,
    #[serde(default)]
    pub ui: UiConfig,
    /// Non-serialized marker set when an existing `config.toml` failed to parse on load.
    /// Prevents background/UI autosaves from overwriting the broken config with defaults.
    #[serde(skip)]
    pub load_error: Option<String>,
}

impl AppConfig {
    pub fn default_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("gitshelf")
            .join("config.toml")
    }

    pub fn load() -> Self {
        Self::load_lossy_from(&Self::default_path())
    }

    pub fn load_lossy_from(path: &Path) -> Self {
        match Self::load_from(path) {
            Ok(cfg) => cfg,
            Err(err) => {
                tracing::error!(
                    "Failed loading config at {} (autosave disabled to preserve file): {err:#}",
                    path.display()
                );
                Self {
                    load_error: Some(err.to_string()),
                    ..Self::default()
                }
            }
        }
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed reading config at {}", path.display()))?;
        let cfg: AppConfig = toml::from_str(&raw)
            .with_context(|| format!("failed parsing config at {}", path.display()))?;
        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::default_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(ref err) = self.load_error
            && path.exists()
        {
            return Err(anyhow!(
                "Refusing to overwrite corrupted config at {} ({err}). Fix or remove it manually first.",
                path.display()
            ));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let content = toml::to_string_pretty(self)?;
        static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config.toml");
        let tmp = path.with_file_name(format!(".{file_name}.{pid}.{seq}.tmp"));
        let write_res: Result<()> = (|| {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(content.as_bytes())?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        if let Err(err) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }

    pub fn effective_lang(&self) -> crate::i18n::Lang {
        crate::i18n::LangPref::parse(&self.ui.language).resolve()
    }

    pub fn effective_github_token(&self) -> Option<String> {
        if !self.github_token.trim().is_empty() {
            return Some(self.github_token.trim().to_string());
        }
        if let Ok(env_tok) = std::env::var("GITHUB_TOKEN") {
            let trimmed = env_tok.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        None
    }

    pub fn effective_gitlab_host(&self) -> String {
        let h = self.gitlab_host.trim();
        if h.is_empty() {
            "gitlab.com".to_string()
        } else {
            h.to_string()
        }
    }

    pub fn effective_gitlab_token(&self, host: &str) -> Option<String> {
        if let Some(tok) = self.gitlab_tokens.get(host) {
            let trimmed = tok.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        if host == self.effective_gitlab_host()
            && let Ok(env_tok) = std::env::var("GITLAB_TOKEN")
        {
            let trimmed = env_tok.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        None
    }

    pub fn effective_forge_host(&self) -> String {
        let h = self.forge_host.trim();
        if h.is_empty() {
            "codeberg.org".to_string()
        } else {
            h.to_string()
        }
    }

    pub fn effective_forge_token(&self, host: &str) -> Option<String> {
        if let Some(tok) = self.forge_tokens.get(host) {
            let trimmed = tok.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        if host == self.effective_forge_host() {
            for var in ["FORGE_TOKEN", "CODEBERG_TOKEN"] {
                if let Ok(env_tok) = std::env::var(var) {
                    let trimmed = env_tok.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed.to_string());
                    }
                }
            }
        }
        None
    }

    pub fn effective_client_id(&self) -> Option<String> {
        if !self.github_client_id.trim().is_empty() {
            return Some(self.github_client_id.trim().to_string());
        }
        if let Ok(env_id) = std::env::var("GITSHELF_GITHUB_CLIENT_ID") {
            let trimmed = env_id.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_ui_settings_keep_layout_and_save_the_chosen_scroll_speed() {
        let mut cfg: AppConfig =
            toml::from_str("[ui]\nview_mode = 'list'\nsidebar_collapsed = true\n").unwrap();
        assert!(cfg.ui.sidebar_collapsed);
        assert_eq!(cfg.ui.view_mode, "list");
        assert_eq!(cfg.ui.touchpad_speed, default_touchpad_speed());
        cfg.ui.touchpad_speed = 120;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        cfg.save_to(&path).unwrap();
        assert_eq!(AppConfig::load_from(&path).unwrap().ui.touchpad_speed, 120);
    }

    #[test]
    fn migrates_legacy_config_and_persists_multi_service_tokens_and_sync() {
        let mut cfg: AppConfig = toml::from_str("github_token = 'ghp_old'\n").unwrap();
        assert_eq!(cfg.sync.updates_interval_mins, 30);
        assert_eq!(cfg.sync.news_interval_mins, 60);
        assert_eq!(cfg.effective_gitlab_host(), "gitlab.com");
        assert_eq!(cfg.effective_forge_host(), "codeberg.org");

        cfg.gitlab_host = "git.company.io".into();
        cfg.gitlab_tokens
            .insert("git.company.io".into(), "glpat-123".into());
        cfg.forge_tokens
            .insert("codeberg.org".into(), "cb-456".into());
        cfg.sync.updates_interval_mins = 15;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        cfg.save_to(&path).unwrap();
        let loaded = AppConfig::load_from(&path).unwrap();
        assert_eq!(
            loaded.effective_gitlab_token("git.company.io").as_deref(),
            Some("glpat-123")
        );
        assert_eq!(
            loaded.effective_forge_token("codeberg.org").as_deref(),
            Some("cb-456")
        );
        assert_eq!(loaded.sync.updates_interval_mins, 15);
    }

    #[test]
    fn corrupted_config_is_not_overwritten_by_autosave() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let broken = "github_token = \"ghp_keep_me\"\n[broken_table\n";
        fs::write(&path, broken).unwrap();

        let mut cfg = AppConfig::load_lossy_from(&path);
        assert!(cfg.load_error.is_some());
        cfg.ui.sidebar_collapsed = true;
        assert!(cfg.save_to(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);
    }

    #[test]
    fn save_to_uses_0600_mode_and_leaves_no_temp_files() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let cfg = AppConfig {
            github_token: "ghp_secret".into(),
            ..AppConfig::default()
        };
        cfg.save_to(&path).unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let entries: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1);
    }
}
