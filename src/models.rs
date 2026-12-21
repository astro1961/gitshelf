use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSummary {
    pub owner: String,
    pub repo: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub platforms: Vec<String>,
    pub stars: u64,
    pub forks: u64,
    pub open_issues: u64,
    pub downloads: u64,
    pub latest_version: String,
    pub best_format: String,
    pub license: String,
    pub pushed_at: String,
    pub default_branch: String,
    #[serde(default)]
    pub is_new: bool,
    #[serde(default)]
    pub avatar_url: String,
}

impl AppSummary {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    pub fn initials(&self) -> String {
        let mut chars = self.name.chars().filter(|c| c.is_alphanumeric());
        let first = chars.next().unwrap_or('A');
        let second = chars.next().unwrap_or('P');
        format!("{}{}", first.to_uppercase(), second.to_uppercase())
    }

    pub fn effective_avatar_url(&self) -> String {
        if !self.avatar_url.is_empty() {
            if self.avatar_url.contains("avatars.githubusercontent.com")
                && !self.avatar_url.contains("s=")
                && !self.avatar_url.contains("size=")
            {
                let sep = if self.avatar_url.contains('?') { '&' } else { '?' };
                return format!("{}{}s=96", self.avatar_url, sep);
            }
            return self.avatar_url.clone();
        }
        if !self.owner.contains('/') && !matches!(self.owner.as_str(), crate::sources::FLATHUB | crate::aur::AUR) && !self.owner.is_empty() && self.owner != "local" {
            return format!("https://github.com/{}.png?size=96", self.owner);
        }
        String::new()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub id: u64,
    pub name: String,
    pub size: u64,
    pub download_count: u64,
    pub browser_download_url: String,
    pub content_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub id: u64,
    pub tag_name: String,
    pub name: String,
    pub body: String,
    pub prerelease: bool,
    pub draft: bool,
    pub published_at: String,
    pub html_url: String,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssetKind {
    AppImage,
    Archive,
    Binary,
    ArchPackage,
    DebPackage,
    RpmPackage,
    Flatpak,
    ForeignLinuxPkg,
    OtherOs,
    Auxiliary,
}

impl AssetKind {
    pub fn label(&self) -> &'static str {
        match self {
            AssetKind::AppImage => "AppImage",
            AssetKind::Archive => "Архив",
            AssetKind::Binary => "Бинарник",
            AssetKind::ArchPackage => "Arch pkg",
            AssetKind::DebPackage => "DEB pkg",
            AssetKind::RpmPackage => "RPM pkg",
            AssetKind::Flatpak => "Flatpak",
            AssetKind::ForeignLinuxPkg => "Другой дистр.",
            AssetKind::OtherOs => "Другая ОС",
            AssetKind::Auxiliary => "Служебный",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankedAsset {
    pub asset: ReleaseAsset,
    pub kind: AssetKind,
    pub score: i32,
    pub arch_tag: String,
    pub badge: String,
    pub recommended: bool,
    pub compatible_linux: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledApp {
    pub full_name: String,
    pub name: String,
    pub version: String,
    pub asset_id: u64,
    pub asset_name: String,
    pub install_kind: String,
    pub exec_path: String,
    pub desktop_path: String,
    pub files: Vec<String>,
    pub installed_at: String,
    #[serde(default)]
    pub latest_available: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub avatar_url: String,
}

impl InstalledApp {
    pub fn has_update(&self) -> bool {
        !self.latest_available.is_empty() && self.latest_available != self.version
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenshotItem {
    pub alt: String,
    pub light_url: String,
    pub dark_url: String,
}

impl ScreenshotItem {
    pub fn url_for_mode(&self, is_light: bool) -> &str {
        if is_light {
            if !self.light_url.is_empty() {
                &self.light_url
            } else {
                &self.dark_url
            }
        } else if !self.dark_url.is_empty() {
            &self.dark_url
        } else {
            &self.light_url
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReadmeBlockKind {
    Heading,
    Paragraph,
    CodeBlock,
    Callout,
    Blockquote,
    ListItem,
    TableRow,
    Details,
    Image,
    BadgeStrip,
    HorizontalRule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadmeBlock {
    pub kind: ReadmeBlockKind,
    pub level: i32,          // Heading level (1..6), list indent, or 1 for table header row
    pub text: String,        // Primary text (or summary for Details, or pipe-separated cells for TableRow)
    pub secondary: String,   // Language for CodeBlock, callout type (NOTE/TIP/WARNING), body for Details, alt for Image
    pub url: String,         // Image URL or link
    pub dark_url: String,    // Dark-mode variant URL when present
    pub checked: i32,        // -1 none, 0 unchecked, 1 checked (GFM tasklists)
    pub translatable: bool,  // False for CodeBlock / BadgeStrip / Hr / Image
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstallGuide {
    pub blocks: Vec<ReadmeBlock>,
    pub quick_command: String,
    pub git_clone_cmd: String,
}

impl InstallGuide {
    pub fn primary_command(&self) -> &str {
        if !self.quick_command.is_empty() {
            &self.quick_command
        } else {
            &self.git_clone_cmd
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReadmeDocument {
    pub screenshots: Vec<ScreenshotItem>,
    pub badges: Vec<String>,
    pub overview_blocks: Vec<ReadmeBlock>,
    pub full_blocks: Vec<ReadmeBlock>,
    #[serde(default)]
    pub install_guide: InstallGuide,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthProfile {
    pub authenticated: bool,
    pub login: String,
    pub name: String,
    pub avatar_url: String,
    pub rate_remaining: u32,
    pub rate_limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceFlowStart {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

pub fn format_compact_count(n: u64) -> String {
    if n >= 1_000_000 {
        let v = (n as f64) / 1_000_000.0;
        if v >= 10.0 {
            format!("{:.0}M", v)
        } else {
            format!("{:.1}M", v)
        }
    } else if n >= 1_000 {
        let v = (n as f64) / 1_000.0;
        if v >= 10.0 {
            format!("{:.0}k", v)
        } else {
            format!("{:.1}k", v)
        }
    } else {
        n.to_string()
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_relative_date(iso: &str) -> String {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso) {
        let now = chrono::Utc::now();
        let diff = now.signed_duration_since(dt.with_timezone(&chrono::Utc));
        let days = diff.num_days();
        if days <= 0 {
            let hours = diff.num_hours().max(1);
            format!("{hours} ч назад")
        } else if days < 30 {
            format!("{days} дн. назад")
        } else if days < 365 {
            format!("{} мес. назад", days / 30)
        } else {
            format!("{} г. назад", days / 365)
        }
    } else {
        iso.chars().take(10).collect()
    }
}
