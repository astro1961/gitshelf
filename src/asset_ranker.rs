use crate::models::{AssetKind, RankedAsset, ReleaseAsset};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinuxDistro {
    Arch,
    Debian,
    Fedora,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemArch {
    X86_64,
    Aarch64,
    X86,
    Arm,
    Unknown,
}

impl SystemArch {
    pub fn from_str_arch(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "x86_64" | "amd64" | "x64" => Self::X86_64,
            "aarch64" | "arm64" => Self::Aarch64,
            "x86" | "i386" | "i586" | "i686" => Self::X86,
            "arm" | "armv7" | "armv7l" | "armhf" => Self::Arm,
            _ => Self::Unknown,
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "ARM64",
            Self::X86 => "x86",
            Self::Arm => "ARM",
            Self::Unknown => "",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchMatch {
    Known(SystemArch),
    Universal,
    Foreign,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostOs {
    Linux(LinuxDistro),
    MacOs,
    Windows,
}

#[derive(Debug, Clone)]
pub struct HostEnv {
    pub os: HostOs,
    pub arch: String, // "x86_64" | "aarch64" | ...
}

impl HostEnv {
    pub fn linux(distro: LinuxDistro, arch: impl Into<String>) -> Self {
        Self {
            os: HostOs::Linux(distro),
            arch: arch.into(),
        }
    }

    pub fn macos(arch: impl Into<String>) -> Self {
        Self {
            os: HostOs::MacOs,
            arch: arch.into(),
        }
    }

    pub fn windows(arch: impl Into<String>) -> Self {
        Self {
            os: HostOs::Windows,
            arch: arch.into(),
        }
    }

    pub fn detect() -> Self {
        let arch = std::env::consts::ARCH.to_string();
        #[cfg(target_os = "macos")]
        {
            Self::macos(arch)
        }
        #[cfg(target_os = "windows")]
        {
            Self::windows(arch)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let distro = std::fs::read_to_string("/etc/os-release")
                .map(|c| Self::parse_os_release(&c))
                .unwrap_or(LinuxDistro::Arch);
            Self::linux(distro, arch)
        }
    }

    pub fn platform_id(&self) -> &'static str {
        match self.os {
            HostOs::Linux(_) => "linux",
            HostOs::MacOs => "macos",
            HostOs::Windows => "windows",
        }
    }

    pub fn os_chip_label(&self) -> &'static str {
        match self.os {
            HostOs::Linux(_) => "LINUX",
            HostOs::MacOs => "MACOS",
            HostOs::Windows => "WINDOWS",
        }
    }

    pub fn is_linux(&self) -> bool {
        matches!(self.os, HostOs::Linux(_))
    }

    pub fn linux_distro(&self) -> Option<&LinuxDistro> {
        match &self.os {
            HostOs::Linux(d) => Some(d),
            _ => None,
        }
    }

    pub fn system_arch(&self) -> SystemArch {
        SystemArch::from_str_arch(&self.arch)
    }

    pub fn parse_os_release(content: &str) -> LinuxDistro {
        let lower = content.to_lowercase();
        if lower.contains("arch")
            || lower.contains("omarchy")
            || lower.contains("manjaro")
            || lower.contains("endeavour")
            || lower.contains("cachyos")
            || lower.contains("garuda")
            || lower.contains("artix")
        {
            LinuxDistro::Arch
        } else if lower.contains("debian")
            || lower.contains("ubuntu")
            || lower.contains("mint")
            || lower.contains("pop")
            || lower.contains("elementary")
        {
            LinuxDistro::Debian
        } else if lower.contains("fedora")
            || lower.contains("rhel")
            || lower.contains("centos")
            || lower.contains("opensuse")
            || lower.contains("suse")
        {
            LinuxDistro::Fedora
        } else {
            LinuxDistro::Other
        }
    }

    pub fn label(&self) -> String {
        let d = match &self.os {
            HostOs::Linux(LinuxDistro::Arch) => "ARCH",
            HostOs::Linux(LinuxDistro::Debian) => "DEBIAN",
            HostOs::Linux(LinuxDistro::Fedora) => "FEDORA",
            HostOs::Linux(LinuxDistro::Other) => "LINUX",
            HostOs::MacOs => "MACOS",
            HostOs::Windows => "WINDOWS",
        };
        let arch = if !self.is_linux() && self.arch.eq_ignore_ascii_case("aarch64") {
            "arm64"
        } else {
            self.arch.as_str()
        };
        format!("{d} · {arch}")
    }
}

/// Backward-compatible Linux-focused helper.
pub fn rank_assets(
    assets: &[ReleaseAsset],
    host: &HostEnv,
    hide_foreign_linux_pkgs: bool,
) -> Vec<RankedAsset> {
    select_release_assets(assets, host, hide_foreign_linux_pkgs, false)
}

/// Detects all distinct operating systems supported across a set of releases
/// (port of Komi-Store's `GithubRelease.platforms()` + `newestReleasePerPlatform`).
/// Orders `host`'s OS first, followed by the remaining platforms.
pub fn detect_supported_platforms_for_host(
    releases: &[crate::models::ReleaseInfo],
    host: &HostEnv,
) -> Vec<String> {
    let mut found: Vec<&'static str> = Vec::new();
    for rel in releases {
        for asset in &rel.assets {
            let lower = asset.name.to_lowercase();
            if is_auxiliary(&lower) {
                continue;
            }
            let os = asset_platform_of(&lower);
            if matches!(os, "linux" | "windows" | "macos" | "android" | "ios")
                && !found.contains(&os)
            {
                found.push(os);
            }
        }
    }
    let host_plat = host.platform_id();
    let mut order = vec![host_plat];
    for os in ["linux", "windows", "macos", "android", "ios"] {
        if os != host_plat {
            order.push(os);
        }
    }
    found.sort_by_key(|os| order.iter().position(|x| x == os).unwrap_or(99));
    found
        .into_iter()
        .map(|os| match os {
            "linux" => "LINUX".into(),
            "windows" => "WINDOWS".into(),
            "macos" => "MACOS".into(),
            "android" => "ANDROID".into(),
            "ios" => "IOS".into(),
            other => other.to_uppercase(),
        })
        .collect()
}

/// Detects all distinct operating systems supported across a set of releases,
/// ordering the current host OS first.
pub fn detect_supported_platforms(releases: &[crate::models::ReleaseInfo]) -> Vec<String> {
    detect_supported_platforms_for_host(releases, &HostEnv::detect())
}

/// Komi-Store–style release asset picker:
/// - `show_all_platforms == false`: ONLY assets for the current system (`host.os` + compatible
///   arch, optionally excluding foreign `.deb`/`.rpm` on Linux when `hide_foreign_linux_pkgs` is true).
/// - `show_all_platforms == true`: ALL non-auxiliary assets across every available platform & arch,
///   ordered with current system first, then remaining platforms.
/// - Sorted deterministically via Komi-Store's 6-level `AssetSelector` comparator.
pub fn select_release_assets(
    assets: &[ReleaseAsset],
    host: &HostEnv,
    hide_foreign_linux_pkgs: bool,
    show_all_platforms: bool,
) -> Vec<RankedAsset> {
    let host_arch = host.system_arch();
    let host_plat = host.platform_id();

    let mut items: Vec<(String, RankedAsset)> = assets
        .iter()
        .filter_map(|a| classify_asset(a, host, host_arch))
        .collect();

    if items.is_empty() {
        return Vec::new();
    }

    if !show_all_platforms {
        // Strictly current system only (current OS + compatible host architecture)
        items.retain(|(os, r)| {
            let os_ok = os == host_plat || os == "any";
            let arch_ok = is_arch_compatible_for_os(&r.asset.name, &host.os, host_arch);
            let kind_ok = !matches!(r.kind, AssetKind::OtherOs | AssetKind::Auxiliary);
            os_ok && arch_ok && kind_ok
        });

        if host.is_linux() && hide_foreign_linux_pkgs {
            let has_non_foreign = items
                .iter()
                .any(|(_, r)| r.kind != AssetKind::ForeignLinuxPkg);
            if has_non_foreign {
                items.retain(|(_, r)| r.kind != AssetKind::ForeignLinuxPkg);
            }
        }
    }

    let plat_key = if show_all_platforms { "all" } else { host_plat };
    let ext_priority = extension_priority_for(plat_key, &host.os);
    let mut os_order = vec![host_plat, "any"];
    for os in ["linux", "windows", "macos", "android", "ios", "bsd"] {
        if os != host_plat {
            os_order.push(os);
        }
    }

    // Komi-Store AssetSelector 6-level comparator
    items.sort_by(|(os_a, a), (os_b, b)| {
        let os_rank_a = os_order
            .iter()
            .position(|x| x == &os_a.as_str())
            .unwrap_or(99);
        let os_rank_b = os_order
            .iter()
            .position(|x| x == &os_b.as_str())
            .unwrap_or(99);
        os_rank_a
            .cmp(&os_rank_b)
            .then_with(|| {
                arch_rank_for_os(&b.asset.name, &host.os, host_arch).cmp(&arch_rank_for_os(
                    &a.asset.name,
                    &host.os,
                    host_arch,
                ))
            })
            .then_with(|| {
                // On Windows ARM64, prefer emulated 64-bit x64 over 32-bit x86.
                let width_rank = |name: &str| match (&host.os, host_arch, match_architecture(name))
                {
                    (
                        HostOs::Windows,
                        SystemArch::Aarch64,
                        ArchMatch::Known(SystemArch::X86_64),
                    ) => 1u8,
                    _ => 0u8,
                };
                width_rank(&b.asset.name).cmp(&width_rank(&a.asset.name))
            })
            .then_with(|| {
                extension_rank_for_asset(b, ext_priority)
                    .cmp(&extension_rank_for_asset(a, ext_priority))
            })
            .then_with(|| flavor_rank(&b.asset.name).cmp(&flavor_rank(&a.asset.name)))
            .then_with(|| {
                device_variant_rank(&b.asset.name).cmp(&device_variant_rank(&a.asset.name))
            })
            .then_with(|| b.asset.size.cmp(&a.asset.size))
            .then_with(|| {
                a.asset
                    .name
                    .to_lowercase()
                    .cmp(&b.asset.name.to_lowercase())
            })
    });

    items.into_iter().map(|(_, r)| r).collect()
}

/// Port of Komi-Store's `AssetArchitectureMatcher.matchArchitecture`.
pub fn match_architecture(asset_name: &str) -> ArchMatch {
    let norm = asset_name.to_lowercase().replace('_', "-");
    if has_any_token(&norm, &["universal", "noarch", "all-arch", "fat"]) {
        ArchMatch::Universal
    } else if has_any_token(&norm, &["x86-64", "amd64", "win64", "x64", "64bit"]) {
        ArchMatch::Known(SystemArch::X86_64)
    } else if has_any_token(
        &norm,
        &[
            "aarch64",
            "arm64",
            "arm64-v8a",
            "armv8a",
            "armv8l",
            "armv8",
            "arm-v8",
            "v8a",
        ],
    ) {
        ArchMatch::Known(SystemArch::Aarch64)
    } else if has_any_token(
        &norm,
        &["i386", "i586", "i686", "ia32", "win32", "x86", "386"],
    ) {
        ArchMatch::Known(SystemArch::X86)
    } else if has_any_token(
        &norm,
        &[
            "armeabi-v7a",
            "armeabi",
            "armv7l",
            "armv7a",
            "armv7",
            "armv6l",
            "armv6",
            "armhf",
            "armel",
            "arm-v7",
            "arm32",
            "v7a",
            "arm",
        ],
    ) {
        ArchMatch::Known(SystemArch::Arm)
    } else if has_any_token(
        &norm,
        &[
            "riscv64",
            "riscv",
            "ppc64le",
            "ppc64",
            "powerpc",
            "ppc",
            "s390x",
            "loong64",
            "loongarch",
            "mips64",
            "mips",
            "sparc64",
            "sparc",
        ],
    ) {
        ArchMatch::Foreign
    } else {
        ArchMatch::Universal
    }
}

pub fn is_arch_compatible(asset_name: &str, host_arch: SystemArch) -> bool {
    match match_architecture(asset_name) {
        ArchMatch::Universal => true,
        ArchMatch::Foreign => false,
        ArchMatch::Known(arch) => match host_arch {
            SystemArch::X86_64 => arch == SystemArch::X86_64 || arch == SystemArch::X86,
            SystemArch::Aarch64 => arch == SystemArch::Aarch64 || arch == SystemArch::Arm,
            SystemArch::X86 => arch == SystemArch::X86,
            SystemArch::Arm => arch == SystemArch::Arm,
            SystemArch::Unknown => true,
        },
    }
}

fn is_arch_compatible_for_os(asset_name: &str, os: &HostOs, host_arch: SystemArch) -> bool {
    match os {
        HostOs::MacOs => match match_architecture(asset_name) {
            ArchMatch::Universal => true,
            ArchMatch::Foreign => false,
            ArchMatch::Known(arch) => match host_arch {
                SystemArch::Aarch64 => arch == SystemArch::Aarch64 || arch == SystemArch::X86_64,
                SystemArch::X86_64 => arch == SystemArch::X86_64,
                SystemArch::X86 => arch == SystemArch::X86,
                SystemArch::Arm => arch == SystemArch::Arm,
                SystemArch::Unknown => true,
            },
        },
        HostOs::Windows => match match_architecture(asset_name) {
            ArchMatch::Universal => true,
            ArchMatch::Foreign => false,
            ArchMatch::Known(arch) => match host_arch {
                SystemArch::Aarch64 => {
                    arch == SystemArch::Aarch64
                        || arch == SystemArch::X86_64
                        || arch == SystemArch::X86
                }
                SystemArch::X86_64 => arch == SystemArch::X86_64 || arch == SystemArch::X86,
                SystemArch::X86 => arch == SystemArch::X86,
                SystemArch::Arm => arch == SystemArch::Arm,
                SystemArch::Unknown => true,
            },
        },
        HostOs::Linux(_) => is_arch_compatible(asset_name, host_arch),
    }
}

fn arch_rank_for_os(asset_name: &str, os: &HostOs, host_arch: SystemArch) -> u8 {
    match match_architecture(asset_name) {
        ArchMatch::Universal => 2,
        ArchMatch::Foreign => 0,
        ArchMatch::Known(arch) => {
            if arch == host_arch {
                3
            } else if is_arch_compatible_for_os(asset_name, os, host_arch) {
                1
            } else {
                0
            }
        }
    }
}

/// Port of Komi-Store's `AssetSelector.flavorRank`:
/// STABLE (3) > PRERELEASE (2) > UNSTABLE (1) > DEBUG (0).
fn flavor_rank(asset_name: &str) -> u8 {
    let norm = asset_name.to_lowercase().replace('_', "-");
    if has_any_token(&norm, &["debug"]) {
        0
    } else if has_any_token(&norm, &["nightly", "canary", "snapshot"]) {
        1
    } else if has_any_token(&norm, &["alpha", "beta", "rc", "preview", "pre"]) {
        2
    } else {
        3
    }
}

/// Port of Komi-Store's `AssetSelector.deviceVariantRank` (for Android APKs).
fn device_variant_rank(asset_name: &str) -> u8 {
    let norm = asset_name.to_lowercase().replace('_', "-");
    if !norm.ends_with(".apk") {
        return 1;
    }
    if has_any_token(&norm, &["mobile"]) {
        2
    } else if has_any_token(&norm, &["leanback"]) {
        0
    } else {
        1
    }
}

pub fn is_windows_installer_exe(lower: &str) -> bool {
    if !lower.ends_with(".exe") {
        return false;
    }
    let norm = lower.replace('_', "-");
    has_any_token(
        &norm,
        &[
            "setup",
            "installer",
            "install",
            "nsis",
            "inno",
            "squirrel",
            "bootstrapper",
            "webinstaller",
            "web-installer",
            "updater",
            "uninstaller",
        ],
    )
}

fn extension_priority_for(platform: &str, host_os: &HostOs) -> &'static [&'static str] {
    match platform {
        "windows" => &[
            ".zip",
            ".exe",
            ".tar.zst",
            ".tar.xz",
            ".txz",
            ".tar.gz",
            ".tgz",
            ".msi",
            ".installer.exe",
            ".msix",
            ".appx",
        ],
        "macos" => &[
            ".dmg",
            ".app.tar.gz",
            ".zip",
            ".tar.gz",
            ".tgz",
            ".tar.xz",
            ".txz",
            ".tar.zst",
            ".pkg",
        ],
        "android" => &[".apk", ".aab"],
        "linux" => {
            let distro = match host_os {
                HostOs::Linux(d) => d,
                _ => &LinuxDistro::Other,
            };
            match distro {
                LinuxDistro::Arch => &[
                    ".appimage",
                    ".pkg.tar.zst",
                    ".pkg.tar.xz",
                    ".tar.zst",
                    ".tar.xz",
                    ".tar.gz",
                    ".tgz",
                    ".flatpak",
                    ".flatpakref",
                    ".zip",
                    ".deb",
                    ".rpm",
                ],
                LinuxDistro::Debian => &[
                    ".appimage",
                    ".deb",
                    ".tar.gz",
                    ".tar.xz",
                    ".flatpak",
                    ".zip",
                    ".rpm",
                    ".pkg.tar.zst",
                ],
                LinuxDistro::Fedora => &[
                    ".appimage",
                    ".rpm",
                    ".tar.gz",
                    ".tar.xz",
                    ".flatpak",
                    ".zip",
                    ".deb",
                    ".pkg.tar.zst",
                ],
                LinuxDistro::Other => &[
                    ".appimage",
                    ".tar.gz",
                    ".tar.xz",
                    ".flatpak",
                    ".zip",
                    ".deb",
                    ".rpm",
                    ".pkg.tar.zst",
                ],
            }
        }
        _ => &[
            ".appimage",
            ".msi",
            ".exe",
            ".dmg",
            ".apk",
            ".pkg.tar.zst",
            ".tar.zst",
            ".tar.xz",
            ".tar.gz",
            ".zip",
            ".deb",
            ".rpm",
            ".pkg",
        ],
    }
}

fn extension_rank_for_asset(ranked: &RankedAsset, priority: &[&str]) -> i32 {
    let lower = ranked.asset.name.to_lowercase();
    if ranked.kind == AssetKind::WinInstaller
        && lower.ends_with(".exe")
        && let Some(idx) = priority.iter().position(|ext| *ext == ".installer.exe")
    {
        return (priority.len() - idx) as i32;
    }
    extension_rank(&ranked.asset.name, priority)
}

fn extension_rank(asset_name: &str, priority: &[&str]) -> i32 {
    let lower = asset_name.to_lowercase();
    match priority.iter().position(|ext| lower.ends_with(ext)) {
        Some(idx) => (priority.len() - idx) as i32,
        None => -1,
    }
}

fn classify_asset(
    asset: &ReleaseAsset,
    host: &HostEnv,
    host_arch: SystemArch,
) -> Option<(String, RankedAsset)> {
    let lower = asset.name.to_lowercase();
    if is_auxiliary(&lower) {
        return None;
    }

    let os = asset_platform_of(&lower);
    let arch_match = match_architecture(&asset.name);
    let arch_label = match arch_match {
        ArchMatch::Known(a) => a.display_label(),
        ArchMatch::Universal => {
            let norm = lower.replace('_', "-");
            if has_any_token(&norm, &["universal", "noarch", "all-arch", "fat"]) {
                "Universal"
            } else {
                ""
            }
        }
        ArchMatch::Foreign => "Other",
    };

    let (kind, fmt_label, native_host_fmt) = match &host.os {
        HostOs::Linux(distro) => {
            if lower.ends_with(".appimage") {
                (AssetKind::AppImage, "AppImage", true)
            } else if lower.ends_with(".pkg.tar.zst") || lower.ends_with(".pkg.tar.xz") {
                let is_arch = *distro == LinuxDistro::Arch;
                (AssetKind::ArchPackage, "Arch pkg", is_arch)
            } else if lower.ends_with(".flatpak") || lower.ends_with(".flatpakref") {
                (AssetKind::Flatpak, "Flatpak", true)
            } else if lower.ends_with(".deb") {
                let native = *distro == LinuxDistro::Debian;
                (
                    if native {
                        AssetKind::DebPackage
                    } else {
                        AssetKind::ForeignLinuxPkg
                    },
                    "DEB",
                    native,
                )
            } else if lower.ends_with(".rpm") {
                let native = *distro == LinuxDistro::Fedora;
                (
                    if native {
                        AssetKind::RpmPackage
                    } else {
                        AssetKind::ForeignLinuxPkg
                    },
                    "RPM",
                    native,
                )
            } else if lower.ends_with(".exe") {
                (AssetKind::OtherOs, "EXE", false)
            } else if lower.ends_with(".msi")
                || lower.ends_with(".msix")
                || lower.ends_with(".appx")
            {
                (AssetKind::OtherOs, "MSI", false)
            } else if lower.ends_with(".dmg") {
                (AssetKind::OtherOs, "DMG", false)
            } else if lower.ends_with(".pkg") {
                (AssetKind::OtherOs, "PKG", false)
            } else if lower.ends_with(".apk") || lower.ends_with(".aab") {
                (AssetKind::OtherOs, "APK", false)
            } else if is_archive(&lower) {
                if is_source_archive(&lower, os, arch_match) {
                    return None;
                }
                let supported_unpack = is_supported_archive(&lower);
                let is_linux = (os == "linux" || os == "any") && supported_unpack;
                (
                    if is_linux {
                        AssetKind::Archive
                    } else {
                        AssetKind::OtherOs
                    },
                    archive_label(&lower),
                    is_linux,
                )
            } else if os == "linux" && is_standalone_binary(&lower) {
                (AssetKind::Binary, "BIN", true)
            } else {
                (AssetKind::OtherOs, "", false)
            }
        }
        HostOs::MacOs => {
            if lower.ends_with(".dmg") {
                (AssetKind::MacDmg, "DMG", true)
            } else if lower.ends_with(".pkg.tar.zst") || lower.ends_with(".pkg.tar.xz") {
                (AssetKind::OtherOs, "Arch pkg", false)
            } else if lower.ends_with(".pkg") {
                (AssetKind::MacPkg, "PKG", true)
            } else if lower.ends_with(".appimage") {
                (AssetKind::OtherOs, "AppImage", false)
            } else if lower.ends_with(".flatpak") || lower.ends_with(".flatpakref") {
                (AssetKind::OtherOs, "Flatpak", false)
            } else if lower.ends_with(".deb") {
                (AssetKind::OtherOs, "DEB", false)
            } else if lower.ends_with(".rpm") {
                (AssetKind::OtherOs, "RPM", false)
            } else if lower.ends_with(".exe") {
                (AssetKind::OtherOs, "EXE", false)
            } else if lower.ends_with(".msi") {
                (AssetKind::OtherOs, "MSI", false)
            } else if lower.ends_with(".msix") || lower.ends_with(".appx") {
                (AssetKind::OtherOs, "MSIX", false)
            } else if lower.ends_with(".apk") || lower.ends_with(".aab") {
                (AssetKind::OtherOs, "APK", false)
            } else if is_archive(&lower) {
                if is_source_archive(&lower, os, arch_match) {
                    return None;
                }
                let supported_unpack = is_supported_archive(&lower);
                let is_mac = (os == "macos" || os == "any") && supported_unpack;
                (
                    if is_mac {
                        AssetKind::Archive
                    } else {
                        AssetKind::OtherOs
                    },
                    archive_label(&lower),
                    is_mac,
                )
            } else if os == "macos" && is_standalone_binary(&lower) {
                (AssetKind::Binary, "BIN", true)
            } else {
                (AssetKind::OtherOs, "", false)
            }
        }
        HostOs::Windows => {
            if lower.ends_with(".msi") {
                (AssetKind::WinInstaller, "MSI", true)
            } else if lower.ends_with(".msix") || lower.ends_with(".appx") {
                (AssetKind::WinInstaller, "MSIX", true)
            } else if lower.ends_with(".exe") {
                if is_windows_installer_exe(&lower) {
                    (AssetKind::WinInstaller, "SETUP", true)
                } else {
                    (AssetKind::Binary, "EXE", true)
                }
            } else if lower.ends_with(".appimage") {
                (AssetKind::OtherOs, "AppImage", false)
            } else if lower.ends_with(".pkg.tar.zst") || lower.ends_with(".pkg.tar.xz") {
                (AssetKind::OtherOs, "Arch pkg", false)
            } else if lower.ends_with(".flatpak") || lower.ends_with(".flatpakref") {
                (AssetKind::OtherOs, "Flatpak", false)
            } else if lower.ends_with(".deb") {
                (AssetKind::OtherOs, "DEB", false)
            } else if lower.ends_with(".rpm") {
                (AssetKind::OtherOs, "RPM", false)
            } else if lower.ends_with(".dmg") {
                (AssetKind::OtherOs, "DMG", false)
            } else if lower.ends_with(".pkg") {
                (AssetKind::OtherOs, "PKG", false)
            } else if lower.ends_with(".apk") || lower.ends_with(".aab") {
                (AssetKind::OtherOs, "APK", false)
            } else if is_archive(&lower) {
                if is_source_archive(&lower, os, arch_match) {
                    return None;
                }
                let supported_unpack = is_supported_archive(&lower);
                let is_win = (os == "windows" || os == "any") && supported_unpack;
                (
                    if is_win {
                        AssetKind::Archive
                    } else {
                        AssetKind::OtherOs
                    },
                    archive_label(&lower),
                    is_win,
                )
            } else {
                (AssetKind::OtherOs, "", false)
            }
        }
    };

    let os_display = match os {
        "linux" => "Linux",
        "windows" => "Windows",
        "macos" => "macOS",
        "android" => "Android",
        "ios" => "iOS",
        "bsd" => "BSD",
        _ => "",
    };

    let mut badge_parts: Vec<&str> = Vec::new();
    match (&host.os, host_arch, arch_match) {
        (HostOs::MacOs, SystemArch::Aarch64, ArchMatch::Known(SystemArch::X86_64)) => {
            badge_parts.push("ROSETTA");
        }
        (
            HostOs::Windows,
            SystemArch::X86_64 | SystemArch::Aarch64,
            ArchMatch::Known(SystemArch::X86),
        )
        | (HostOs::Linux(_), SystemArch::X86_64, ArchMatch::Known(SystemArch::X86))
        | (HostOs::Linux(_), SystemArch::Aarch64, ArchMatch::Known(SystemArch::Arm)) => {
            badge_parts.push("32-BIT");
        }
        _ => {}
    }
    if !os_display.is_empty() {
        badge_parts.push(os_display);
    }
    if !arch_label.is_empty() {
        badge_parts.push(arch_label);
    }
    if !fmt_label.is_empty() {
        badge_parts.push(fmt_label);
    }
    let badge = if badge_parts.is_empty() {
        "FILE".to_string()
    } else {
        badge_parts.join(" · ")
    };

    let arch_rank = arch_rank_for_os(&asset.name, &host.os, host_arch);
    let compatible_host = if matches!(host.os, HostOs::MacOs) {
        (os == "macos" || os == "any") && native_host_fmt && arch_rank >= 1
    } else {
        (os == host.platform_id() || os == "any") && native_host_fmt && arch_rank >= 2
    };

    Some((
        os.to_string(),
        RankedAsset {
            asset: asset.clone(),
            kind,
            score: 0,
            arch_tag: arch_label.to_string(),
            badge,
            recommended: false,
            compatible_host,
        },
    ))
}

/// Port of Komi-Store's `assetPlatformOf` + Alpine `.apk` guard + archive OS tokens.
pub fn asset_platform_of(lower: &str) -> &'static str {
    if lower.ends_with(".apk") {
        let norm = lower.replace('_', "-");
        let is_alpine = has_any_token(
            &norm,
            &[
                "linux",
                "amd64",
                "386",
                "armhf",
                "armel",
                "armv7l",
                "armv6l",
                "arm32",
                "riscv64",
                "riscv",
                "s390x",
                "ppc64le",
                "ppc64",
                "powerpc",
                "mips64",
                "mips",
                "loong64",
                "loongarch",
                "sparc64",
                "sparc",
            ],
        );
        return if is_alpine { "linux" } else { "android" };
    }
    if lower.ends_with(".aab") {
        return "android";
    }
    if lower.ends_with(".ipa") {
        return "ios";
    }
    if lower.ends_with(".pkg.tar.zst")
        || lower.ends_with(".pkg.tar.xz")
        || lower.ends_with(".appimage")
        || lower.ends_with(".flatpak")
        || lower.ends_with(".flatpakref")
        || lower.ends_with(".snap")
        || lower.ends_with(".deb")
        || lower.ends_with(".rpm")
    {
        return "linux";
    }
    // Fluent Reader labels its portable Windows ZIP only as "Unpacked".
    if (lower.starts_with("fluent.reader.unpacked.") && lower.ends_with(".zip"))
        || lower.ends_with(".exe")
        || lower.ends_with(".msi")
        || lower.ends_with(".msix")
        || lower.ends_with(".appx")
        || lower.ends_with(".nupkg")
    {
        return "windows";
    }
    if lower.ends_with(".dmg") || lower.ends_with(".pkg") {
        return "macos";
    }

    let norm = lower.replace('_', "-");
    if has_any_token(
        &norm,
        &["windows", "win64", "win32", "msvc", "mingw", "win"],
    ) {
        "windows"
    } else if has_any_token(&norm, &["darwin", "macos", "apple", "osx", "mac"]) {
        "macos"
    } else if has_any_token(&norm, &["android"]) {
        "android"
    } else if has_any_token(&norm, &["freebsd", "openbsd", "netbsd"]) {
        "bsd"
    } else if has_any_token(&norm, &["linux", "gnu", "musl"]) {
        "linux"
    } else {
        "any"
    }
}

/// Checks if `token` appears in `norm` bounded by non-alphanumeric chars (matching Komi-Store's `boundary(...)`).
fn has_any_token(norm: &str, tokens: &[&str]) -> bool {
    let bytes = norm.as_bytes();
    for token in tokens {
        let tb = token.as_bytes();
        if tb.is_empty() || tb.len() > bytes.len() {
            continue;
        }
        let mut start = 0;
        while let Some(pos) = norm[start..].find(token) {
            let abs = start + pos;
            let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
            let end = abs + tb.len();
            let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return true;
            }
            start = abs + 1;
        }
    }
    false
}

fn is_standalone_binary(lower: &str) -> bool {
    !lower.contains('.') || lower.ends_with(".bin") || lower.ends_with(".run")
}

/// Rejects source code tarballs/zips (both explicitly marked `-src`/`-source` and
/// generic `<project>-<version>.tar.gz` archives lacking any OS or architecture marker).
fn is_source_archive(lower: &str, os: &str, arch_match: ArchMatch) -> bool {
    let norm = lower.replace('_', "-");
    if has_any_token(&norm, &["src", "source", "sources", "orig"])
        || lower.contains("source-code")
        || lower.contains("source_code")
        || lower.ends_with(".src.tar.gz")
        || lower.ends_with(".src.tar.xz")
        || lower.ends_with(".src.tar.zst")
        || lower.ends_with(".src.zip")
    {
        return true;
    }
    if os == "any" && arch_match == ArchMatch::Universal {
        let explicitly_universal = has_any_token(
            &norm,
            &["universal", "noarch", "all-arch", "fat", "bin", "binary"],
        );
        if !explicitly_universal {
            return true;
        }
    }
    false
}

fn is_supported_archive(lower: &str) -> bool {
    lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".tar.xz")
        || lower.ends_with(".txz")
        || lower.ends_with(".tar.zst")
        || lower.ends_with(".zip")
}

fn is_auxiliary(lower: &str) -> bool {
    let bad_suffixes = [
        ".sha256",
        ".sha512",
        ".sha1",
        ".md5",
        ".b2",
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
        ".delta",
        ".mar",
        ".pdb",
        ".dwp",
        ".debug",
        ".torrent",
    ];
    bad_suffixes.iter().any(|s| lower.ends_with(s))
        || lower.contains("checksums")
        || lower.contains("sha256sums")
        || lower.contains("source code")
}

fn is_archive(lower: &str) -> bool {
    lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".tar.xz")
        || lower.ends_with(".txz")
        || lower.ends_with(".tar.zst")
        || lower.ends_with(".tar.bz2")
        || lower.ends_with(".zip")
        || lower.ends_with(".7z")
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
    } else if lower.ends_with(".7z") {
        "7Z"
    } else {
        "ARCHIVE"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(id: u64, name: &str, size: u64) -> ReleaseAsset {
        ReleaseAsset {
            id,
            name: name.into(),
            size,
            download_count: 1000,
            browser_download_url: format!("https://example.com/{name}"),
            content_type: "application/octet-stream".into(),
            digest: None,
        }
    }

    #[test]
    fn fluent_reader_windows_bundle_is_hidden_on_linux() {
        let host = HostEnv::linux(LinuxDistro::Arch, "x86_64");
        let zip = mk(1, "Fluent.Reader.Unpacked.1.3.2.x64.zip", 157000000);
        assert!(select_release_assets(&[zip], &host, true, false).is_empty());
    }

    #[test]
    fn komi_default_shows_only_current_system_and_toggle_shows_all_platforms() {
        let host = HostEnv::linux(LinuxDistro::Arch, "x86_64");
        let assets = vec![
            mk(1, "KeePassXC-2.8.0-1-x86_64.AppImage", 50_000_000),
            mk(2, "KeePassXC-2.8.0-Win64-Portable.zip", 35_000_000),
            mk(3, "KeePassXC-2.8.0-Win64.msi", 38_000_000),
            mk(4, "KeePassXC-2.8.0-arm64.dmg", 40_000_000),
            mk(5, "KeePassXC-2.8.0-Win64.msi.sha256", 128),
        ];

        // Default: ONLY current Linux x86_64 installable asset
        let current = select_release_assets(&assets, &host, true, false);
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].asset.name, "KeePassXC-2.8.0-1-x86_64.AppImage");
        assert!(current[0].compatible_host);

        // Toggle "All platforms": Linux first, then Windows (.msi before .zip), then macOS
        let all = select_release_assets(&assets, &host, true, true);
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].asset.name, "KeePassXC-2.8.0-1-x86_64.AppImage");
        assert_eq!(all[1].asset.name, "KeePassXC-2.8.0-Win64.msi");
        assert_eq!(all[2].asset.name, "KeePassXC-2.8.0-Win64-Portable.zip");
        assert_eq!(all[3].asset.name, "KeePassXC-2.8.0-arm64.dmg");

        // Header platform detection
        let rel = crate::models::ReleaseInfo {
            id: 1,
            tag_name: "2.8.0".into(),
            name: "2.8.0".into(),
            body: String::new(),
            prerelease: false,
            draft: false,
            published_at: String::new(),
            html_url: String::new(),
            assets,
        };
        assert_eq!(
            detect_supported_platforms_for_host(&[rel], &host),
            vec!["LINUX", "WINDOWS", "MACOS"]
        );
    }

    #[test]
    fn komi_linux_hides_arm64_by_default_and_shows_on_all_platforms_toggle() {
        let host = HostEnv::linux(LinuxDistro::Arch, "x86_64");
        let assets = vec![
            mk(1, "bowel-0.5.5-linux-amd64.tar.gz", 41_000_000),
            mk(2, "bowel-0.5.5-linux-arm64.tar.gz", 39_000_000),
            mk(3, "bowel-0.5.5-windows-amd64.zip", 42_000_000),
            mk(4, "bowel-0.5.4-to-0.5.5-linux-amd64.delta", 1_400_000),
        ];

        // Default Linux x86_64 view: only compatible x86_64 Linux file (no ARM64 clutter, no .delta)
        let linux_only = select_release_assets(&assets, &host, true, false);
        assert_eq!(linux_only.len(), 1);
        assert_eq!(linux_only[0].asset.name, "bowel-0.5.5-linux-amd64.tar.gz");
        assert!(linux_only[0].compatible_host);

        // With show_all_platforms = true: all 3 real assets shown with clean OS/Arch badges
        let all = select_release_assets(&assets, &host, true, true);
        assert_eq!(all.len(), 3);
        assert!(!all.iter().any(|r| r.badge.contains("WRONG ARCH")));
    }

    #[test]
    fn komi_selector_prefers_stable_over_debug_and_alpine_apk_is_linux() {
        let host = HostEnv::linux(LinuxDistro::Arch, "x86_64");
        let assets = vec![
            mk(1, "app-debug-x86_64.AppImage", 60_000_000),
            mk(2, "app-1.0.0-x86_64.AppImage", 50_000_000),
        ];
        let picked = select_release_assets(&assets, &host, true, false);
        assert_eq!(picked[0].asset.name, "app-1.0.0-x86_64.AppImage");

        assert_eq!(asset_platform_of("myapp-android-arm64.apk"), "android");
        assert_eq!(asset_platform_of("myapp-linux-amd64.apk"), "linux");
    }

    #[test]
    fn rejects_source_archives_unsupported_archives_and_classifies_deb_rpm_properly() {
        let arch_host = HostEnv::linux(LinuxDistro::Arch, "x86_64");
        let assets = vec![
            mk(1, "cooltool-1.2.3.tar.gz", 2_000_000),
            mk(2, "cooltool-1.2.3-src.tar.xz", 1_800_000),
            mk(3, "cooltool-source.zip", 2_100_000),
            mk(4, "cooltool-linux-x86_64.tar.bz2", 5_000_000),
            mk(5, "cooltool-linux-x86_64.7z", 5_000_000),
        ];
        // None of these should be offered for direct Linux install
        let linux = select_release_assets(&assets, &arch_host, true, false);
        assert!(linux.is_empty(), "expected empty, got: {:?}", linux);

        // On Debian/Fedora, .deb and .rpm map to DebPackage/RpmPackage (never Archive)
        let deb_host = HostEnv::linux(LinuxDistro::Debian, "x86_64");
        let deb = select_release_assets(
            &[mk(6, "app_1.0_amd64.deb", 9_000_000)],
            &deb_host,
            true,
            false,
        );
        assert_eq!(deb.len(), 1);
        assert_eq!(deb[0].kind, AssetKind::DebPackage);
        assert!(deb[0].compatible_host);

        let fed_host = HostEnv::linux(LinuxDistro::Fedora, "x86_64");
        let rpm = select_release_assets(
            &[mk(7, "app-1.0.x86_64.rpm", 9_000_000)],
            &fed_host,
            true,
            false,
        );
        assert_eq!(rpm.len(), 1);
        assert_eq!(rpm[0].kind, AssetKind::RpmPackage);
        assert!(rpm[0].compatible_host);
    }

    #[test]
    fn arch_pkg_is_not_mistaken_for_macos_pkg() {
        let host = HostEnv::linux(LinuxDistro::Arch, "x86_64");
        let assets = vec![
            mk(1, "myapp-1.0.0-1-x86_64.pkg.tar.zst", 10_000_000),
            mk(2, "myapp-1.0.0-macos.pkg", 12_000_000),
        ];
        let linux = select_release_assets(&assets, &host, true, false);
        assert_eq!(linux.len(), 1);
        assert_eq!(linux[0].kind, AssetKind::ArchPackage);
        assert!(linux[0].compatible_host);
    }

    #[test]
    fn legacy_width_badge() {
        for (arch, legacy) in [("x86_64", "i686"), ("aarch64", "armv7")] {
            let host = HostEnv::linux(LinuxDistro::Arch, arch);
            for suffix in [legacy, arch] {
                let file = mk(1, &format!("tool-linux-{suffix}.AppImage"), 10000000);
                let ranked = select_release_assets(&[file], &host, false, false);
                assert_eq!(ranked[0].badge.contains("32-BIT"), suffix == legacy);
            }
        }
    }

    #[test]
    fn prefers_native_64bit_archive_over_32bit_appimage_and_marks_32bit_download_only() {
        for (arch, legacy) in [("x86_64", "i686"), ("aarch64", "armv7")] {
            let host = HostEnv::linux(LinuxDistro::Arch, arch);
            let legacy_appimage = mk(1, &format!("demo-linux-{legacy}.AppImage"), 10_000_000);
            let native_tar = mk(2, &format!("demo-linux-{arch}.tar.gz"), 8_000_000);
            let ranked = select_release_assets(&[legacy_appimage, native_tar], &host, false, false);
            assert_eq!(ranked.len(), 2);
            assert!(ranked[0].asset.name.contains(arch));
            assert!(ranked[0].compatible_host);
            assert!(ranked[1].asset.name.contains(legacy));
            assert!(!ranked[1].compatible_host);
        }
    }

    #[test]
    fn macos_arm64_prefers_native_dmg_over_pkg_universal_and_rosetta() {
        let host = HostEnv::macos("aarch64");
        let assets = vec![
            mk(1, "app-macos-x86_64.dmg", 40_000_000),
            mk(2, "app-macos-universal.dmg", 55_000_000),
            mk(3, "app-macos-arm64.dmg", 38_000_000),
            mk(4, "app-macos-arm64.pkg", 39_000_000),
            mk(5, "app-linux-x86_64.AppImage", 50_000_000),
        ];

        let ranked = select_release_assets(&assets, &host, true, false);
        assert_eq!(ranked.len(), 4);
        assert_eq!(ranked[0].asset.name, "app-macos-arm64.dmg");
        assert_eq!(ranked[0].kind, AssetKind::MacDmg);
        assert!(ranked[0].compatible_host);

        assert_eq!(ranked[1].asset.name, "app-macos-arm64.pkg");
        assert_eq!(ranked[1].kind, AssetKind::MacPkg);
        assert!(ranked[1].compatible_host);

        assert_eq!(ranked[2].asset.name, "app-macos-universal.dmg");
        assert_eq!(ranked[2].kind, AssetKind::MacDmg);
        assert!(ranked[2].compatible_host);

        assert_eq!(ranked[3].asset.name, "app-macos-x86_64.dmg");
        assert_eq!(ranked[3].kind, AssetKind::MacDmg);
        assert!(ranked[3].badge.contains("ROSETTA"));
        assert!(ranked[3].compatible_host);

        let univ_assets = vec![
            mk(10, "app-universal.pkg", 20_000_000),
            mk(11, "app-universal.dmg", 20_000_000),
        ];
        let univ_ranked = select_release_assets(&univ_assets, &host, true, false);
        assert_eq!(univ_ranked.len(), 2);
        assert_eq!(univ_ranked[0].asset.name, "app-universal.dmg");
        assert_eq!(univ_ranked[1].asset.name, "app-universal.pkg");
    }

    #[test]
    fn windows_x64_prefers_portable_zip_and_exe_over_setup_exe_and_msi() {
        let host = HostEnv::windows("x86_64");
        let assets = vec![
            mk(1, "tool-win-x64.zip", 15_000_000),
            mk(2, "tool-win-x64.exe", 12_000_000),
            mk(3, "tool-win-x64-setup.exe", 18_000_000),
            mk(4, "tool-win-x64.msi", 20_000_000),
            mk(5, "tool-linux-x86_64.tar.gz", 10_000_000),
        ];

        let ranked = select_release_assets(&assets, &host, true, false);
        assert_eq!(ranked.len(), 4);
        assert_eq!(ranked[0].asset.name, "tool-win-x64.zip");
        assert_eq!(ranked[0].kind, AssetKind::Archive);
        assert!(ranked[0].compatible_host);

        assert_eq!(ranked[1].asset.name, "tool-win-x64.exe");
        assert_eq!(ranked[1].kind, AssetKind::Binary);
        assert!(ranked[1].compatible_host);

        assert_eq!(ranked[2].asset.name, "tool-win-x64.msi");
        assert_eq!(ranked[2].kind, AssetKind::WinInstaller);
        assert!(ranked[2].compatible_host);

        assert_eq!(ranked[3].asset.name, "tool-win-x64-setup.exe");
        assert_eq!(ranked[3].kind, AssetKind::WinInstaller);
        assert!(ranked[3].compatible_host);
    }

    #[test]
    fn windows_x64_marks_32bit_as_32bit_and_download_only() {
        let host = HostEnv::windows("x86_64");
        let assets = vec![
            mk(1, "tool-win-x86.zip", 12_000_000),
            mk(2, "tool-win-x64.zip", 14_000_000),
        ];

        let ranked = select_release_assets(&assets, &host, true, false);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].asset.name, "tool-win-x64.zip");
        assert!(ranked[0].compatible_host);
        assert!(!ranked[0].badge.contains("32-BIT"));

        assert_eq!(ranked[1].asset.name, "tool-win-x86.zip");
        assert!(ranked[1].badge.contains("32-BIT"));
        assert!(!ranked[1].compatible_host);
    }

    #[test]
    fn detect_supported_platforms_for_host_orders_current_os_first() {
        let rel = crate::models::ReleaseInfo {
            id: 1,
            tag_name: "1.0.0".into(),
            name: "1.0.0".into(),
            body: String::new(),
            prerelease: false,
            draft: false,
            published_at: String::new(),
            html_url: String::new(),
            assets: vec![
                mk(1, "app-linux-x86_64.AppImage", 50_000_000),
                mk(2, "app-windows-x64.zip", 45_000_000),
                mk(3, "app-macos-arm64.dmg", 48_000_000),
            ],
        };

        assert_eq!(
            detect_supported_platforms_for_host(
                std::slice::from_ref(&rel),
                &HostEnv::macos("aarch64")
            ),
            vec!["MACOS", "LINUX", "WINDOWS"]
        );
        assert_eq!(
            detect_supported_platforms_for_host(
                std::slice::from_ref(&rel),
                &HostEnv::windows("x86_64")
            ),
            vec!["WINDOWS", "LINUX", "MACOS"]
        );
        assert_eq!(
            detect_supported_platforms_for_host(
                &[rel],
                &HostEnv::linux(LinuxDistro::Arch, "x86_64")
            ),
            vec!["LINUX", "WINDOWS", "MACOS"]
        );
    }

    #[test]
    fn windows_installer_exe_classifier() {
        assert!(is_windows_installer_exe("app-1.0-setup.exe"));
        assert!(is_windows_installer_exe("app-installer-x64.exe"));
        assert!(is_windows_installer_exe("app-nsis-x64.exe"));
        assert!(!is_windows_installer_exe(
            "rg-14.1.0-x86_64-pc-windows-msvc.exe"
        ));
        assert!(!is_windows_installer_exe("fd.exe"));
    }

    #[test]
    fn windows_x64_all_platforms_ranks_setup_exe_with_exe_priority() {
        let host = HostEnv::windows("x86_64");
        let assets = vec![
            mk(1, "tool-win-x64.zip", 15_000_000),
            mk(2, "tool-win-x64-setup.exe", 18_000_000),
            mk(3, "tool-linux-x86_64.deb", 16_000_000),
            mk(4, "tool-linux-x86_64.rpm", 16_000_000),
            mk(5, "tool-macos-x86_64.pkg", 16_000_000),
        ];

        let ranked = select_release_assets(&assets, &host, true, true);
        let names: Vec<&str> = ranked.iter().map(|r| r.asset.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "tool-win-x64-setup.exe",
                "tool-win-x64.zip",
                "tool-linux-x86_64.deb",
                "tool-linux-x86_64.rpm",
                "tool-macos-x86_64.pkg",
            ]
        );
        assert_eq!(ranked[0].kind, AssetKind::WinInstaller);
    }

    #[test]
    fn windows_arm64_emulates_x64_and_x86_and_rejects_linux_armv7() {
        let host = HostEnv::windows("aarch64");
        let assets = vec![
            mk(1, "tool-win-x86.zip", 30_000_000),
            mk(2, "tool-win-x64.zip", 12_000_000),
            mk(3, "tool-win-arm64.zip", 10_000_000),
            mk(4, "tool-win-armv7.zip", 10_000_000),
        ];

        let ranked = select_release_assets(&assets, &host, true, false);
        assert_eq!(ranked.len(), 3);

        assert_eq!(ranked[0].asset.name, "tool-win-arm64.zip");
        assert!(ranked[0].compatible_host);
        assert!(!ranked[0].badge.contains("32-BIT"));

        assert_eq!(ranked[1].asset.name, "tool-win-x64.zip");
        assert!(!ranked[1].compatible_host);
        assert!(!ranked[1].badge.contains("32-BIT"));

        assert_eq!(ranked[2].asset.name, "tool-win-x86.zip");
        assert!(!ranked[2].compatible_host);
        assert!(ranked[2].badge.contains("32-BIT"));
    }

    #[test]
    fn host_env_label_and_macos_extension_priority_match_spec() {
        assert_eq!(HostEnv::macos("aarch64").label(), "MACOS · arm64");
        assert_eq!(HostEnv::windows("aarch64").label(), "WINDOWS · arm64");
        assert_eq!(
            HostEnv::linux(LinuxDistro::Arch, "aarch64").label(),
            "ARCH · aarch64"
        );

        let host = HostEnv::macos("aarch64");
        let assets = vec![
            mk(1, "app-macos-arm64.pkg", 20_000_000),
            mk(2, "app-macos-arm64.tar.gz", 20_000_000),
            mk(3, "app-macos-arm64.zip", 20_000_000),
            mk(4, "app-macos-arm64.app.tar.gz", 20_000_000),
            mk(5, "app-macos-arm64.dmg", 20_000_000),
        ];
        let ranked = select_release_assets(&assets, &host, true, false);
        let names: Vec<&str> = ranked.iter().map(|r| r.asset.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "app-macos-arm64.dmg",
                "app-macos-arm64.app.tar.gz",
                "app-macos-arm64.zip",
                "app-macos-arm64.tar.gz",
                "app-macos-arm64.pkg",
            ]
        );
    }
}
