use crate::models::{AssetKind, RankedAsset, ReleaseAsset};
use std::fs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinuxDistro {
    Arch,
    Debian,
    Fedora,
    Other,
}

#[derive(Debug, Clone)]
pub struct HostEnv {
    pub distro: LinuxDistro,
    pub arch: String, // "x86_64" | "aarch64" | ...
}

impl HostEnv {
    pub fn detect() -> Self {
        let arch = std::env::consts::ARCH.to_string();
        let distro = fs::read_to_string("/etc/os-release")
            .map(|c| Self::parse_os_release(&c))
            .unwrap_or(LinuxDistro::Arch);
        Self { distro, arch }
    }

    pub fn parse_os_release(content: &str) -> LinuxDistro {
        let lower = content.to_lowercase();
        if lower.contains("arch") || lower.contains("omarchy") || lower.contains("manjaro") || lower.contains("endeavour") {
            LinuxDistro::Arch
        } else if lower.contains("debian") || lower.contains("ubuntu") || lower.contains("mint") || lower.contains("pop") {
            LinuxDistro::Debian
        } else if lower.contains("fedora") || lower.contains("rhel") || lower.contains("opensuse") {
            LinuxDistro::Fedora
        } else {
            LinuxDistro::Other
        }
    }

    pub fn label(&self) -> String {
        let d = match self.distro {
            LinuxDistro::Arch => "ARCH",
            LinuxDistro::Debian => "DEBIAN",
            LinuxDistro::Fedora => "FEDORA",
            LinuxDistro::Other => "LINUX",
        };
        format!("{d} · {}", self.arch)
    }
}

pub fn rank_assets(
    assets: &[ReleaseAsset],
    host: &HostEnv,
    hide_foreign_linux_pkgs: bool,
) -> Vec<RankedAsset> {
    let mut ranked: Vec<RankedAsset> = assets
        .iter()
        .map(|a| score_single_asset(a, host))
        .filter(|r| r.kind != AssetKind::Auxiliary && r.kind != AssetKind::OtherOs)
        .filter(|r| !(hide_foreign_linux_pkgs && r.kind == AssetKind::ForeignLinuxPkg))
        .collect();

    ranked.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.asset.download_count.cmp(&a.asset.download_count))
            .then_with(|| a.asset.name.cmp(&b.asset.name))
    });

    if let Some(first) = ranked.first_mut()
        && first.compatible_linux
        && first.score > 0
    {
        first.recommended = true;
        if first.badge.is_empty() {
            first.badge = "BEST".into();
        }
    }

    ranked
}

fn score_single_asset(asset: &ReleaseAsset, host: &HostEnv) -> RankedAsset {
    let lower = asset.name.to_lowercase();

    // 1. Auxiliary checksums / signatures / metadata
    if is_auxiliary(&lower) {
        return RankedAsset {
            asset: asset.clone(),
            kind: AssetKind::Auxiliary,
            score: -1000,
            arch_tag: String::new(),
            badge: "META".into(),
            recommended: false,
            compatible_linux: false,
        };
    }

    // 2. Clearly non-Linux operating systems
    if is_other_os(&lower) {
        return RankedAsset {
            asset: asset.clone(),
            kind: AssetKind::OtherOs,
            score: -900,
            arch_tag: String::new(),
            badge: "OTHER OS".into(),
            recommended: false,
            compatible_linux: false,
        };
    }

    let (arch_tag, arch_score, arch_ok) = evaluate_arch(&lower, &host.arch);

    // 3. Classify format
    let (kind, mut base_score, mut badge, mut compatible_linux) = if lower.ends_with(".appimage") {
        (AssetKind::AppImage, 100, "APPIMAGE".to_string(), true)
    } else if lower.ends_with(".pkg.tar.zst") || lower.ends_with(".pkg.tar.xz") {
        let is_arch = host.distro == LinuxDistro::Arch;
        (
            AssetKind::ArchPackage,
            if is_arch { 65 } else { -40 },
            "ARCH PKG".to_string(),
            is_arch,
        )
    } else if lower.ends_with(".flatpak") || lower.ends_with(".flatpakref") {
        (AssetKind::Flatpak, 55, "FLATPAK".to_string(), true)
    } else if lower.ends_with(".deb") {
        let native = host.distro == LinuxDistro::Debian;
        (
            if native { AssetKind::Archive } else { AssetKind::ForeignLinuxPkg },
            if native { 90 } else { -60 },
            if native { "DEB".into() } else { "НЕ ДЛЯ ARCH".into() },
            native,
        )
    } else if lower.ends_with(".rpm") {
        let native = host.distro == LinuxDistro::Fedora;
        (
            if native { AssetKind::Archive } else { AssetKind::ForeignLinuxPkg },
            if native { 90 } else { -60 },
            if native { "RPM".into() } else { "НЕ ДЛЯ ARCH".into() },
            native,
        )
    } else if is_archive(&lower) {
        let linux_hint = lower.contains("linux") || lower.contains("gnu") || lower.contains("musl");
        let score = if linux_hint { 88 } else { 62 };
        (AssetKind::Archive, score, archive_label(&lower).into(), true)
    } else if lower.contains("linux") || !lower.contains('.') {
        (AssetKind::Binary, 78, "BINARY".into(), true)
    } else {
        (AssetKind::OtherOs, -500, "FILE".into(), false)
    };

    if lower.contains("gnu") || lower.contains("glibc") {
        base_score += 8;
    } else if lower.contains("musl") {
        base_score += 5;
    }

    if !arch_ok {
        compatible_linux = false;
        badge = format!("WRONG ARCH ({arch_tag})");
    }

    RankedAsset {
        asset: asset.clone(),
        kind,
        score: base_score + arch_score,
        arch_tag,
        badge,
        recommended: false,
        compatible_linux,
    }
}

fn is_auxiliary(lower: &str) -> bool {
    let bad_suffixes = [
        ".sha256",
        ".sha512",
        ".sha1",
        ".md5",
        ".sig",
        ".asc",
        ".gpg",
        ".zsync",
        ".blockmap",
        ".sbom",
        ".spdx",
        ".json",
        ".txt",
        ".yml",
        ".yaml",
        ".pem",
        ".minisig",
        ".pub",
    ];
    bad_suffixes.iter().any(|s| lower.ends_with(s))
        || lower.contains("checksums")
        || lower.contains("sha256sums")
        || lower.contains("source code")
}

fn is_other_os(lower: &str) -> bool {
    let other_exts = [
        ".exe", ".msi", ".msix", ".dmg", ".pkg", ".apk", ".aab", ".ipa", ".nupkg", ".appx",
    ];
    // Be careful: `.pkg.tar.zst` is an Arch package, NOT macOS `.pkg`
    if lower.ends_with(".pkg.tar.zst") || lower.ends_with(".pkg.tar.xz") {
        return false;
    }
    if other_exts.iter().any(|e| lower.ends_with(e)) {
        return true;
    }
    let other_tokens = [
        "windows", "win32", "win64", "msvc", "mingw", "darwin", "macos", "apple", "osx",
        "android", "freebsd", "openbsd", "netbsd", "solaris", "illumos",
    ];
    if other_tokens.iter().any(|t| lower.contains(t)) && !lower.contains("linux") {
        return true;
    }
    false
}

fn is_archive(lower: &str) -> bool {
    lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".tar.xz")
        || lower.ends_with(".txz")
        || lower.ends_with(".tar.zst")
        || lower.ends_with(".tar.bz2")
        || lower.ends_with(".zip")
}

fn archive_label(lower: &str) -> &'static str {
    if lower.ends_with(".tar.zst") {
        "TAR.ZST"
    } else if lower.ends_with(".tar.xz") || lower.ends_with(".txz") {
        "TAR.XZ"
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        "TAR.GZ"
    } else if lower.ends_with(".zip") {
        "ZIP"
    } else {
        "ARCHIVE"
    }
}

fn evaluate_arch(lower: &str, host_arch: &str) -> (String, i32, bool) {
    let is_x86_64 = lower.contains("x86_64")
        || lower.contains("amd64")
        || lower.contains("x64")
        || lower.contains("64bit");
    let is_arm64 = lower.contains("aarch64") || lower.contains("arm64");
    let is_arm32 = lower.contains("armv7") || lower.contains("armhf") || lower.contains("armv6");
    let is_x86_32 = lower.contains("i386") || lower.contains("i686") || lower.contains("386");
    let is_other_arch = lower.contains("riscv")
        || lower.contains("ppc64")
        || lower.contains("s390x")
        || lower.contains("loongarch")
        || lower.contains("mips");

    let detected = if is_x86_64 {
        "x86_64"
    } else if is_arm64 {
        "aarch64"
    } else if is_arm32 {
        "armv7"
    } else if is_x86_32 {
        "i686"
    } else if is_other_arch {
        "other"
    } else {
        "any"
    };

    if detected == "any" {
        return (host_arch.to_string(), 10, true);
    }

    let matches = (host_arch == "x86_64" && detected == "x86_64")
        || (host_arch == "aarch64" && detected == "aarch64");
    if matches {
        (detected.to_string(), 50, true)
    } else {
        (detected.to_string(), -220, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(id: u64, name: &str) -> ReleaseAsset {
        ReleaseAsset {
            id,
            name: name.into(),
            size: 5_000_000,
            download_count: 1000,
            browser_download_url: format!("https://example.com/{name}"),
            content_type: "application/octet-stream".into(),
        }
    }

    #[test]
    fn arch_prefers_tar_and_appimage_over_deb() {
        let host = HostEnv {
            distro: LinuxDistro::Arch,
            arch: "x86_64".into(),
        };
        let assets = vec![
            mk(1, "rtk_1.3.0-1_amd64.deb"),
            mk(2, "rtk-x86_64-unknown-linux-gnu.tar.gz"),
            mk(3, "rtk-x86_64-unknown-linux-gnu.tar.gz.sha256"),
            mk(4, "rtk-aarch64-unknown-linux-gnu.tar.gz"),
            mk(5, "rtk-x86_64-apple-darwin.tar.gz"),
            mk(6, "rtk-x86_64-pc-windows-msvc.zip"),
        ];

        // With hide_foreign_linux_pkgs = false, .deb is included at the bottom with warning badge
        let ranked = rank_assets(&assets, &host, false);
        assert_eq!(ranked[0].asset.name, "rtk-x86_64-unknown-linux-gnu.tar.gz");
        assert!(ranked[0].recommended);
        assert!(ranked[0].compatible_linux);
        // .sha256, darwin, windows filtered out
        assert!(!ranked.iter().any(|r| r.asset.name.contains("sha256")));
        assert!(!ranked.iter().any(|r| r.asset.name.contains("darwin")));
        assert!(!ranked.iter().any(|r| r.asset.name.contains("windows")));
        // .deb is demoted and labeled
        let deb = ranked.iter().find(|r| r.asset.name.ends_with(".deb")).unwrap();
        assert_eq!(deb.kind, AssetKind::ForeignLinuxPkg);
        assert!(!deb.recommended);

        // With hide_foreign_linux_pkgs = true, .deb is hidden
        let filtered = rank_assets(&assets, &host, true);
        assert!(!filtered.iter().any(|r| r.asset.name.ends_with(".deb")));
    }

    #[test]
    fn appimage_beats_tar_for_gui_apps_on_arch() {
        let host = HostEnv {
            distro: LinuxDistro::Arch,
            arch: "x86_64".into(),
        };
        let assets = vec![
            mk(1, "LocalSend-1.17.0-linux-x86-64.deb"),
            mk(2, "LocalSend-1.17.0-linux-x86-64.AppImage"),
            mk(3, "LocalSend-1.17.0-linux-x86-64.tar.gz"),
        ];
        let ranked = rank_assets(&assets, &host, true);
        assert_eq!(ranked[0].asset.name, "LocalSend-1.17.0-linux-x86-64.AppImage");
        assert_eq!(ranked[0].kind, AssetKind::AppImage);
        assert!(ranked[0].recommended);
    }

    #[test]
    fn arch_pkg_is_not_mistaken_for_macos_pkg() {
        let host = HostEnv {
            distro: LinuxDistro::Arch,
            arch: "x86_64".into(),
        };
        let assets = vec![
            mk(1, "myapp-1.0.0-1-x86_64.pkg.tar.zst"),
            mk(2, "myapp-1.0.0-macos.pkg"),
        ];
        let ranked = rank_assets(&assets, &host, true);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].kind, AssetKind::ArchPackage);
    }
}
