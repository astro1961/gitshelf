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
                let sep = if self.avatar_url.contains('?') {
                    '&'
                } else {
                    '?'
                };
                return format!("{}{}s=96", self.avatar_url, sep);
            }
            return self.avatar_url.clone();
        }
        if !self.owner.contains('/')
            && !matches!(
                self.owner.as_str(),
                crate::sources::FLATHUB | crate::aur::AUR
            )
            && !self.owner.is_empty()
            && self.owner != "local"
        {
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
    /// Optional digest from the forge API (e.g. `"sha256:<64-hex>"`).
    #[serde(default)]
    pub digest: Option<String>,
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
    MacDmg,
    MacPkg,
    WinInstaller,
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
            AssetKind::MacDmg => "DMG",
            AssetKind::MacPkg => "PKG",
            AssetKind::WinInstaller => "Установщик",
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
    pub compatible_host: bool,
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
        is_newer_version(&self.version, &self.latest_available)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PreId {
    Num(u64),
    Text(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (PreId::Num(a), PreId::Num(b)) => a.cmp(b),
            (PreId::Num(_), PreId::Text(_)) => Ordering::Less,
            (PreId::Text(_), PreId::Num(_)) => Ordering::Greater,
            (PreId::Text(a), PreId::Text(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

struct ParsedVersion {
    nums: Vec<u64>,
    pre: Option<Vec<PreId>>,
}

fn normalize_version_str(raw: &str) -> &str {
    let trimmed = raw.trim();
    let without_build = trimmed.split('+').next().unwrap_or(trimmed).trim();
    let stripped = without_build
        .strip_prefix('v')
        .or_else(|| without_build.strip_prefix('V'))
        .unwrap_or(without_build);
    if stripped.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        stripped
    } else {
        without_build
    }
}

fn parse_version(raw: &str) -> Option<ParsedVersion> {
    let norm = normalize_version_str(raw);
    if norm.is_empty() {
        return None;
    }
    let (core, pre_raw) = match norm.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p)),
        _ => (norm, None),
    };
    let mut nums = Vec::new();
    for part in core.split('.') {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        nums.push(part.parse::<u64>().ok()?);
    }
    if nums.is_empty() {
        return None;
    }
    let pre = pre_raw.map(|p| {
        p.split('.')
            .map(|id| {
                if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
                    id.parse::<u64>()
                        .map(PreId::Num)
                        .unwrap_or_else(|_| PreId::Text(id.to_ascii_lowercase()))
                } else {
                    PreId::Text(id.to_ascii_lowercase())
                }
            })
            .collect()
    });
    Some(ParsedVersion { nums, pre })
}

fn cmp_parsed_versions(a: &ParsedVersion, b: &ParsedVersion) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let max_len = a.nums.len().max(b.nums.len());
    for i in 0..max_len {
        let av = a.nums.get(i).copied().unwrap_or(0);
        let bv = b.nums.get(i).copied().unwrap_or(0);
        match av.cmp(&bv) {
            Ordering::Equal => continue,
            ord => return ord,
        }
    }
    match (&a.pre, &b.pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(ap), Some(bp)) => ap.cmp(bp),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionRelation {
    Newer,
    Same,
    Older,
    Different,
}

/// Compares `candidate` against `installed`.
/// Returns `Different` for non-comparable tags (e.g. `release-2.0` vs `release-1.0`)
/// so incomparable tags are never falsely treated as upgrades.
pub fn compare_versions(installed: &str, candidate: &str) -> VersionRelation {
    let inst = normalize_version_str(installed);
    let cand = normalize_version_str(candidate);
    if cand.is_empty() {
        return if inst.is_empty() {
            VersionRelation::Same
        } else {
            VersionRelation::Different
        };
    }
    if inst.eq_ignore_ascii_case(cand) {
        return VersionRelation::Same;
    }
    if inst.is_empty() {
        return VersionRelation::Newer;
    }
    match (parse_version(inst), parse_version(cand)) {
        (Some(a), Some(b)) => match cmp_parsed_versions(&b, &a) {
            std::cmp::Ordering::Greater => VersionRelation::Newer,
            std::cmp::Ordering::Equal => VersionRelation::Same,
            std::cmp::Ordering::Less => VersionRelation::Older,
        },
        _ => VersionRelation::Different,
    }
}

/// Returns `true` when `candidate` represents a newer release than `installed`.
/// Handles SemVer / CalVer numeric tags, optional `v` prefix, and prerelease precedence
/// so downgrades (e.g. `v2.0.0-rc.1` -> `v1.9.0`) and incomparable tags are never flagged as updates.
pub fn is_newer_version(installed: &str, candidate: &str) -> bool {
    compare_versions(installed, candidate) == VersionRelation::Newer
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
    pub level: i32,   // Heading level (1..6), list indent, or 1 for table header row
    pub text: String, // Primary text (or summary for Details, or pipe-separated cells for TableRow)
    pub secondary: String, // Language for CodeBlock, callout type (NOTE/TIP/WARNING), body for Details, alt for Image
    pub url: String,       // Image URL or link
    pub dark_url: String,  // Dark-mode variant URL when present
    pub checked: i32,      // -1 none, 0 unchecked, 1 checked (GFM tasklists)
    pub translatable: bool, // False for CodeBlock / BadgeStrip / Hr / Image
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

#[cfg(test)]
mod tests {
    use super::{VersionRelation, compare_versions, is_newer_version};

    #[test]
    fn version_comparison_handles_semver_prerelease_prefix_and_calver() {
        // Basic upgrades
        assert!(is_newer_version("v1.0.0", "v1.1.0"));
        assert!(is_newer_version("v1.9.0", "v1.10.0"));
        assert!(is_newer_version("v2.0.0-rc.1", "v2.0.0-rc.2"));
        assert!(is_newer_version("v2.0.0-rc.1", "v2.0.0"));
        assert!(is_newer_version("2026.11.01", "2026.12.01"));

        // Must NOT flag equal versions (ignoring `v` prefix / build metadata) or downgrades
        assert!(!is_newer_version("1.9.0", "v1.9.0"));
        assert!(!is_newer_version("v1.9.0", "1.9.0+build.1"));
        assert!(!is_newer_version("v2.0.0-rc.1", "v1.9.0"));
        assert!(!is_newer_version("v2.0.0", "v2.0.0-rc.1"));
        assert!(!is_newer_version("v2.0.0", "v1.9.9"));
        assert!(!is_newer_version("v1.2.0", "v1.2"));
        assert!(!is_newer_version("v1.0.0", ""));
        assert!(!is_newer_version("release-2.0", "release-1.0"));
        assert_eq!(
            compare_versions("release-2.0", "release-1.0"),
            VersionRelation::Different
        );
        assert_eq!(compare_versions("v1.0.0", "v0.9.0"), VersionRelation::Older);
    }
}
