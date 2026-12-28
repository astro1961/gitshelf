pub mod linux;
pub mod macos;
pub mod windows;

use crate::asset_ranker::SystemArch;
use anyhow::{Result, anyhow};
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

pub const WINDOWS_SHIM_MARKER: &str = ":: gitshelf-shim";

const MH_MAGIC_64: u32 = 0xFEED_FACF;
const MH_CIGAM_64: u32 = 0xCFFA_EDFE;
const FAT_MAGIC: u32 = 0xCAFE_BABE;
const FAT_CIGAM: u32 = 0xBEBA_FECA;
const FAT_MAGIC_64: u32 = 0xCAFE_BABF;
const FAT_CIGAM_64: u32 = 0xBFBA_FECA;
const CPU_TYPE_X86_64: u32 = 0x0100_0007;
const CPU_TYPE_ARM64: u32 = 0x0100_000C;
const MH_EXECUTE: u32 = 2;

const IMAGE_FILE_EXECUTABLE_IMAGE: u16 = 0x0002;
const IMAGE_FILE_DLL: u16 = 0x2000;
const PE_MACHINE_X86_64: u16 = 0x8664;
const PE_MACHINE_X86: u16 = 0x014C;
const PE_MACHINE_ARM64: u16 = 0xAA64;
const PE32_MAGIC: u16 = 0x010B;
const PE32_PLUS_MAGIC: u16 = 0x020B;
const PE_COFF_HEADER_LEN: usize = 20;
const PE_SIGNATURE_LEN: usize = 4;
const PE_MIN_OPT_LEN: usize = 70;
const PE_HEADERS_MIN_LEN: usize = PE_SIGNATURE_LEN + PE_COFF_HEADER_LEN + PE_MIN_OPT_LEN;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeSubsystem {
    Gui,
    Console,
    Other,
}

fn pe_machine_compatible(machine: u16, host_arch: SystemArch) -> bool {
    match host_arch {
        SystemArch::X86_64 => matches!(machine, PE_MACHINE_X86_64 | PE_MACHINE_X86),
        SystemArch::X86 => machine == PE_MACHINE_X86,
        SystemArch::Aarch64 => {
            matches!(
                machine,
                PE_MACHINE_ARM64 | PE_MACHINE_X86_64 | PE_MACHINE_X86
            )
        }
        SystemArch::Unknown => {
            matches!(
                machine,
                PE_MACHINE_ARM64 | PE_MACHINE_X86_64 | PE_MACHINE_X86
            )
        }
        SystemArch::Arm => false,
    }
}

fn parse_pe_headers(header: &[u8], host_arch: SystemArch) -> Option<PeSubsystem> {
    if header.len() < PE_HEADERS_MIN_LEN || &header[0..4] != b"PE\0\0" {
        return None;
    }
    let coff = &header[4..24];
    let machine = u16::from_le_bytes([coff[0], coff[1]]);
    let opt_size = u16::from_le_bytes([coff[16], coff[17]]) as usize;
    let chars = u16::from_le_bytes([coff[18], coff[19]]);

    if (chars & IMAGE_FILE_EXECUTABLE_IMAGE) == 0 || (chars & IMAGE_FILE_DLL) != 0 {
        return None;
    }
    if !pe_machine_compatible(machine, host_arch) {
        return None;
    }
    if opt_size < PE_MIN_OPT_LEN {
        return None;
    }
    let opt = &header[24..];
    let opt_magic = u16::from_le_bytes([opt[0], opt[1]]);
    if !matches!(opt_magic, PE32_MAGIC | PE32_PLUS_MAGIC) {
        return None;
    }
    let subsystem = u16::from_le_bytes([opt[68], opt[69]]);
    Some(match subsystem {
        2 => PeSubsystem::Gui,
        3 => PeSubsystem::Console,
        _ => PeSubsystem::Other,
    })
}

pub fn inspect_pe_bytes(bytes: &[u8], host_arch: SystemArch) -> Option<PeSubsystem> {
    if bytes.len() < 64 || &bytes[0..2] != b"MZ" {
        return None;
    }
    let pe_off = u32::from_le_bytes(bytes[60..64].try_into().ok()?) as usize;
    let pe_end = pe_off.checked_add(PE_HEADERS_MIN_LEN)?;
    if pe_end > bytes.len() {
        return None;
    }
    parse_pe_headers(&bytes[pe_off..], host_arch)
}

pub fn inspect_pe_executable(path: &Path, host_arch: SystemArch) -> Option<PeSubsystem> {
    let mut file = File::open(path).ok()?;
    let mut dos = [0u8; 64];
    file.read_exact(&mut dos).ok()?;
    if &dos[0..2] != b"MZ" {
        return None;
    }
    let pe_off = u32::from_le_bytes(dos[60..64].try_into().ok()?) as u64;
    file.seek(SeekFrom::Start(pe_off)).ok()?;
    let mut headers = [0u8; PE_HEADERS_MIN_LEN];
    file.read_exact(&mut headers).ok()?;
    parse_pe_headers(&headers, host_arch)
}

fn macho_cpu_compatible(cputype: u32, host_arch: SystemArch) -> bool {
    match host_arch {
        // Apple Silicon runs x86_64 slices via Rosetta 2.
        SystemArch::Aarch64 => matches!(cputype, CPU_TYPE_ARM64 | CPU_TYPE_X86_64),
        SystemArch::X86_64 => cputype == CPU_TYPE_X86_64,
        SystemArch::Unknown => matches!(cputype, CPU_TYPE_ARM64 | CPU_TYPE_X86_64),
        SystemArch::X86 | SystemArch::Arm => false,
    }
}

fn is_single_macho64_compatible(bytes: &[u8], host_arch: SystemArch) -> bool {
    if bytes.len() < 16 {
        return false;
    }
    let magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let read_u32 = match magic {
        MH_MAGIC_64 => u32::from_le_bytes,
        MH_CIGAM_64 => u32::from_be_bytes,
        _ => return false,
    };
    let cputype = read_u32([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let filetype = read_u32([bytes[12], bytes[13], bytes[14], bytes[15]]);
    filetype == MH_EXECUTE && macho_cpu_compatible(cputype, host_arch)
}

struct FatSlice {
    cputype: u32,
    offset: u64,
    size: u64,
}

fn parse_fat_macho_slices(bytes: &[u8]) -> Option<(usize, Vec<FatSlice>)> {
    if bytes.len() < 8 {
        return None;
    }
    let fat_magic = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let (is_64, big_endian) = match fat_magic {
        FAT_MAGIC => (false, true),
        FAT_CIGAM => (false, false),
        FAT_MAGIC_64 => (true, true),
        FAT_CIGAM_64 => (true, false),
        _ => return None,
    };
    let read_u32 = |b: [u8; 4]| {
        if big_endian {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        }
    };
    let read_u64 = |b: [u8; 8]| {
        if big_endian {
            u64::from_be_bytes(b)
        } else {
            u64::from_le_bytes(b)
        }
    };
    let nfat_arch = read_u32([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    // Cap at 32 slices (also guards against Java .class files sharing 0xCAFEBABE).
    if nfat_arch == 0 || nfat_arch > 32 {
        return None;
    }
    let entry_size = if is_64 { 32 } else { 20 };
    let header_end = 8usize.checked_add(nfat_arch * entry_size)?;
    if bytes.len() < header_end {
        return None;
    }
    let mut slices = Vec::with_capacity(nfat_arch);
    for i in 0..nfat_arch {
        let base = 8 + i * entry_size;
        let entry = &bytes[base..base + entry_size];
        let cputype = read_u32([entry[0], entry[1], entry[2], entry[3]]);
        let (offset, size) = if is_64 {
            (
                read_u64(entry[8..16].try_into().unwrap()),
                read_u64(entry[16..24].try_into().unwrap()),
            )
        } else {
            (
                u64::from(read_u32([entry[8], entry[9], entry[10], entry[11]])),
                u64::from(read_u32([entry[12], entry[13], entry[14], entry[15]])),
            )
        };
        slices.push(FatSlice {
            cputype,
            offset,
            size,
        });
    }
    Some((header_end, slices))
}

pub fn is_macho_bytes_compatible(bytes: &[u8], host_arch: SystemArch) -> bool {
    if bytes.len() >= 16 && is_single_macho64_compatible(bytes, host_arch) {
        return true;
    }
    let Some((header_end, slices)) = parse_fat_macho_slices(bytes) else {
        return false;
    };
    for slice in slices {
        if !macho_cpu_compatible(slice.cputype, host_arch) {
            continue;
        }
        if slice.offset < header_end as u64 || slice.size < 16 {
            continue;
        }
        let Some(end_u64) = slice.offset.checked_add(16) else {
            continue;
        };
        if let (Ok(off), Ok(end)) = (usize::try_from(slice.offset), usize::try_from(end_u64))
            && end <= bytes.len()
        {
            if is_single_macho64_compatible(&bytes[off..], host_arch) {
                return true;
            }
            continue;
        }
        // Header-only buffer: slice offset is valid and beyond the inspected prefix.
        return true;
    }
    false
}

pub fn is_macho_executable(path: &Path, host_arch: SystemArch) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let file_len = file.metadata().ok().map_or(0, |m| m.len());
    let mut buf = Vec::with_capacity(4096);
    if file.by_ref().take(4096).read_to_end(&mut buf).is_err() {
        return false;
    }
    if buf.len() >= 16 && is_single_macho64_compatible(&buf, host_arch) {
        return true;
    }
    let Some((header_end, slices)) = parse_fat_macho_slices(&buf) else {
        return false;
    };
    for slice in slices {
        if !macho_cpu_compatible(slice.cputype, host_arch) {
            continue;
        }
        if slice.offset < header_end as u64 || slice.size < 16 {
            continue;
        }
        if slice
            .offset
            .checked_add(slice.size)
            .is_none_or(|end| end > file_len)
        {
            continue;
        }
        if file.seek(SeekFrom::Start(slice.offset)).is_err() {
            continue;
        }
        let mut slice_hdr = [0u8; 16];
        if file.read_exact(&mut slice_hdr).is_ok()
            && is_single_macho64_compatible(&slice_hdr, host_arch)
        {
            return true;
        }
    }
    false
}

pub fn is_windows_helper_binary(path: &Path) -> bool {
    // Normalize backslashes so Windows paths classify identically on Unix hosts.
    let lower_path = path.to_string_lossy().replace('\\', "/").to_lowercase();
    if lower_path.contains("/helpers/") {
        return true;
    }
    let name = lower_path.rsplit('/').next().unwrap_or(&lower_path);
    if name.starts_with("vc_redist") && name.ends_with(".exe") {
        return true;
    }
    if let Some(rest) = name
        .strip_prefix("unins")
        .and_then(|s| s.strip_suffix(".exe"))
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    matches!(
        name,
        "uninstall.exe"
            | "crashpad_handler.exe"
            | "chrome_crashpad_handler.exe"
            | "elevation_service.exe"
            | "notification_helper.exe"
            | "update.exe"
            | "squirrel.exe"
    )
}

pub fn is_macos_helper_binary(path: &Path) -> bool {
    let lower_path = path.to_string_lossy().replace('\\', "/").to_lowercase();
    if lower_path.contains("/helpers/")
        || lower_path.contains("/xpcservices/")
        || lower_path.contains("/crashpad/")
        || lower_path.contains("/frameworks/")
        || lower_path.contains("/plugins/")
        || lower_path.contains(".helper.app/")
    {
        return true;
    }
    let name = lower_path.rsplit('/').next().unwrap_or(&lower_path);
    matches!(
        name,
        "crashpad_handler"
            | "chrome_crashpad_handler"
            | "squirrel"
            | "shipit"
            | "autoupdate"
            | "relaunch"
    )
}

pub fn format_windows_cmd_shim(exec_path: &Path) -> String {
    let escaped = exec_path
        .to_string_lossy()
        .replace('"', "")
        .replace('%', "%%");
    format!("@echo off\r\n{WINDOWS_SHIM_MARKER}\r\n\"{escaped}\" %*\r\n")
}

pub fn is_gitshelf_cmd_shim(content: &str) -> bool {
    content
        .lines()
        .take(3)
        .any(|line| line.trim() == WINDOWS_SHIM_MARKER)
}

/// Validates that a relative symlink stays lexically contained within `dest_dir`.
///
/// Rejects empty targets, absolute/prefixed paths, empty resolved paths, and any `..` segment
/// that would escape above the root of `dest_dir`.
pub fn validate_contained_symlink(dest_dir: &Path, link_rel: &Path, target: &Path) -> Result<()> {
    if target.as_os_str().is_empty() {
        return Err(anyhow!(
            "Обнаружен небезопасный пустой симлинк в архиве: {}",
            link_rel.display()
        ));
    }
    let mut stack: Vec<OsString> = Vec::new();
    for comp in link_rel.parent().unwrap_or(Path::new("")).components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => stack.push(seg.to_os_string()),
            Component::ParentDir => {
                if stack.pop().is_none() {
                    return Err(anyhow!(
                        "Обнаружен небезопасный путь симлинка в архиве (Zip-Slip): {}",
                        link_rel.display()
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(anyhow!(
                    "Обнаружен абсолютный путь симлинка в архиве (Zip-Slip): {}",
                    link_rel.display()
                ));
            }
        }
    }
    for comp in target.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => stack.push(seg.to_os_string()),
            Component::ParentDir => {
                if stack.pop().is_none() {
                    return Err(anyhow!(
                        "Обнаружен небезопасный симлинк в архиве (Zip-Slip): {} -> {}",
                        link_rel.display(),
                        target.display()
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(anyhow!(
                    "Обнаружен абсолютный симлинк в архиве (Zip-Slip): {} -> {}",
                    link_rel.display(),
                    target.display()
                ));
            }
        }
    }
    if stack.is_empty() {
        return Err(anyhow!(
            "Обнаружен небезопасный симлинк в архиве (Zip-Slip): {} -> {}",
            link_rel.display(),
            target.display()
        ));
    }
    let resolved: PathBuf = stack.into_iter().collect();
    if !dest_dir.join(&resolved).starts_with(dest_dir) {
        return Err(anyhow!(
            "Обнаружен небезопасный симлинк в архиве (Zip-Slip): {} -> {}",
            link_rel.display(),
            target.display()
        ));
    }
    Ok(())
}

pub fn parse_macos_apple_languages(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let trimmed = line
            .trim()
            .trim_start_matches('(')
            .trim_end_matches([',', ')'])
            .trim()
            .trim_matches('"');
        if !trimmed.is_empty()
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Some(trimmed.to_string());
        }
    }
    None
}

pub fn ui_fonts() -> (&'static str, &'static str) {
    #[cfg(target_os = "macos")]
    {
        ("Helvetica Neue", "Menlo")
    }
    #[cfg(target_os = "windows")]
    {
        ("Segoe UI", "Consolas")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        ("Adwaita Sans", "JetBrainsMono Nerd Font")
    }
}

pub fn validate_external_url(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.to_string())
}

pub fn open_external_url(url: &str) {
    let Some(safe_url) = validate_external_url(url) else {
        return;
    };
    #[cfg(target_os = "macos")]
    {
        macos::open_external_url(&safe_url);
    }
    #[cfg(target_os = "windows")]
    {
        windows::open_external_url(&safe_url);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        linux::open_external_url(&safe_url);
    }
}

pub fn reveal_in_file_manager(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        macos::reveal_in_file_manager(path);
    }
    #[cfg(target_os = "windows")]
    {
        windows::reveal_in_file_manager(path);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        linux::reveal_in_file_manager(path);
    }
}

pub fn copy_to_clipboard(text: &str) {
    #[cfg(target_os = "macos")]
    {
        macos::copy_to_clipboard(text);
    }
    #[cfg(target_os = "windows")]
    {
        windows::copy_to_clipboard(text);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        linux::copy_to_clipboard(text);
    }
}

pub fn read_from_clipboard() -> String {
    #[cfg(target_os = "macos")]
    {
        macos::read_from_clipboard()
    }
    #[cfg(target_os = "windows")]
    {
        windows::read_from_clipboard()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        linux::read_from_clipboard()
    }
}

pub fn detect_os_locale() -> Option<String> {
    static CACHED: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| {
            #[cfg(target_os = "macos")]
            {
                macos::detect_os_locale()
            }
            #[cfg(target_os = "windows")]
            {
                windows::detect_os_locale()
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                linux::detect_os_locale()
            }
        })
        .clone()
}

pub fn set_owner_only_mode(opts: &mut std::fs::OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    #[cfg(not(unix))]
    {
        let _ = opts;
    }
}

pub fn set_executable_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

pub fn create_symlink_file(target: &Path, link: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "symlinks unsupported on this platform",
        ))
    }
}

pub fn sanitize_single_line_paste(raw: &str) -> String {
    raw.trim_matches(|c| matches!(c, '\r' | '\n'))
        .replace(['\r', '\n'], "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn make_macho64_le(cputype: u32, filetype: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0xFEED_FACFu32.to_le_bytes()); // MH_MAGIC_64
        buf.extend_from_slice(&cputype.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // cpusubtype
        buf.extend_from_slice(&filetype.to_le_bytes());
        buf.extend_from_slice(&[0u8; 16]); // ncmds..reserved
        buf
    }

    fn make_fat_macho(cputypes: &[u32]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0xCAFE_BABEu32.to_be_bytes()); // FAT_MAGIC
        buf.extend_from_slice(&(cputypes.len() as u32).to_be_bytes());
        for cpu in cputypes {
            buf.extend_from_slice(&cpu.to_be_bytes());
            buf.extend_from_slice(&0u32.to_be_bytes()); // cpusubtype
            buf.extend_from_slice(&0x1000u32.to_be_bytes()); // offset (outside small test slice)
            buf.extend_from_slice(&0x100u32.to_be_bytes()); // size
            buf.extend_from_slice(&0u32.to_be_bytes()); // align
        }
        buf
    }

    fn make_pe(machine: u16, characteristics: u16, opt_magic: u16, subsystem: u16) -> Vec<u8> {
        let pe_off: usize = 0x80;
        let opt_size: usize = 0x70;
        let mut buf = vec![0u8; pe_off + 24 + opt_size];
        buf[0..2].copy_from_slice(b"MZ");
        buf[60..64].copy_from_slice(&(pe_off as u32).to_le_bytes());
        buf[pe_off..pe_off + 4].copy_from_slice(b"PE\0\0");
        let coff = pe_off + 4;
        buf[coff..coff + 2].copy_from_slice(&machine.to_le_bytes());
        buf[coff + 16..coff + 18].copy_from_slice(&(opt_size as u16).to_le_bytes());
        buf[coff + 18..coff + 20].copy_from_slice(&characteristics.to_le_bytes());
        let opt = pe_off + 24;
        buf[opt..opt + 2].copy_from_slice(&opt_magic.to_le_bytes());
        buf[opt + 68..opt + 70].copy_from_slice(&subsystem.to_le_bytes());
        buf
    }

    #[test]
    fn macho_accepts_compatible_executables_and_rejects_dylib_or_invalid() {
        let arm64_exec = make_macho64_le(0x0100_000C, 2);
        let x64_exec = make_macho64_le(0x0100_0007, 2);
        let dylib = make_macho64_le(0x0100_000C, 6);
        let universal = make_fat_macho(&[0x0100_000C, 0x0100_0007]);

        assert!(is_macho_bytes_compatible(&arm64_exec, SystemArch::Aarch64));
        assert!(!is_macho_bytes_compatible(&arm64_exec, SystemArch::X86_64));
        assert!(is_macho_bytes_compatible(&x64_exec, SystemArch::X86_64));
        assert!(is_macho_bytes_compatible(&x64_exec, SystemArch::Aarch64)); // Rosetta 2
        assert!(is_macho_bytes_compatible(&universal, SystemArch::Aarch64));
        assert!(is_macho_bytes_compatible(&universal, SystemArch::X86_64));
        assert!(!is_macho_bytes_compatible(&dylib, SystemArch::Aarch64));
        assert!(!is_macho_bytes_compatible(
            b"not-macho",
            SystemArch::Aarch64
        ));
        assert!(!is_macho_bytes_compatible(
            &arm64_exec[..8],
            SystemArch::Aarch64
        ));
    }

    #[test]
    fn macho_fat_rejects_incompatible_slice_and_validates_in_bounds_slice() {
        let arm64_only_fat = make_fat_macho(&[0x0100_000C]);
        assert!(is_macho_bytes_compatible(
            &arm64_only_fat,
            SystemArch::Aarch64
        ));
        assert!(!is_macho_bytes_compatible(
            &arm64_only_fat,
            SystemArch::X86_64
        ));

        // Embedded dylib slice at offset 28 must be rejected.
        let mut buf = Vec::new();
        buf.extend_from_slice(&0xCAFE_BABEu32.to_be_bytes());
        buf.extend_from_slice(&1u32.to_be_bytes());
        buf.extend_from_slice(&0x0100_000Cu32.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&28u32.to_be_bytes());
        buf.extend_from_slice(&32u32.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&make_macho64_le(0x0100_000C, 6));
        assert!(!is_macho_bytes_compatible(&buf, SystemArch::Aarch64));
    }

    #[test]
    fn pe_inspects_subsystem_and_rejects_dll_wrong_arch_and_corrupt() {
        let gui_x64 = make_pe(0x8664, 0x0002, 0x020B, 2);
        let console_x64 = make_pe(0x8664, 0x0002, 0x020B, 3);
        let console_x86 = make_pe(0x014C, 0x0002, 0x010B, 3);
        let dll_x64 = make_pe(0x8664, 0x0002 | 0x2000, 0x020B, 2);
        let arm64_gui = make_pe(0xAA64, 0x0002, 0x020B, 2);
        let other_sub = make_pe(0x8664, 0x0002, 0x020B, 1);

        assert_eq!(
            inspect_pe_bytes(&gui_x64, SystemArch::X86_64),
            Some(PeSubsystem::Gui)
        );
        assert_eq!(
            inspect_pe_bytes(&console_x64, SystemArch::X86_64),
            Some(PeSubsystem::Console)
        );
        assert_eq!(
            inspect_pe_bytes(&console_x86, SystemArch::X86_64),
            Some(PeSubsystem::Console)
        );
        assert_eq!(inspect_pe_bytes(&dll_x64, SystemArch::X86_64), None);
        assert_eq!(inspect_pe_bytes(&arm64_gui, SystemArch::X86_64), None);
        assert_eq!(
            inspect_pe_bytes(&other_sub, SystemArch::X86_64),
            Some(PeSubsystem::Other)
        );
        assert_eq!(inspect_pe_bytes(b"ELF", SystemArch::X86_64), None);

        let mut bad_lfanew = make_pe(0x8664, 0x0002, 0x020B, 2);
        bad_lfanew[60..64].copy_from_slice(&0xFFFF_0000u32.to_le_bytes());
        assert_eq!(inspect_pe_bytes(&bad_lfanew, SystemArch::X86_64), None);
    }

    #[test]
    fn windows_cmd_shim_format_and_ownership_marker() {
        let shim = format_windows_cmd_shim(Path::new(
            r"C:\Users\me\AppData\Local\gitshelf\apps\ripgrep\rg.exe",
        ));
        assert!(shim.starts_with("@echo off\r\n:: gitshelf-shim\r\n"));
        assert!(
            shim.contains("\"C:\\Users\\me\\AppData\\Local\\gitshelf\\apps\\ripgrep\\rg.exe\" %*")
        );
        assert!(is_gitshelf_cmd_shim(&shim));
        assert!(!is_gitshelf_cmd_shim(
            "@echo off\r\nrem foreign tool\r\nfoo.exe %*\r\n"
        ));

        let with_percent = format_windows_cmd_shim(Path::new(r"C:\Users\me%20you\%TEMP%\app.exe"));
        assert!(with_percent.contains(r#""C:\Users\me%%20you\%%TEMP%%\app.exe" %*"#));
    }

    #[test]
    fn helper_binary_filters_recognize_known_helpers() {
        assert!(is_windows_helper_binary(Path::new(r"C:\app\unins000.exe")));
        assert!(is_windows_helper_binary(Path::new(
            r"C:\app\crashpad_handler.exe"
        )));
        assert!(is_windows_helper_binary(Path::new(
            r"C:\app\vc_redist.x64.exe"
        )));
        assert!(!is_windows_helper_binary(Path::new(r"C:\app\ripgrep.exe")));

        assert!(is_macos_helper_binary(Path::new(
            "Foo.app/Contents/Helpers/Helper"
        )));
        assert!(is_macos_helper_binary(Path::new(
            "Foo.app/Contents/MacOS/crashpad_handler"
        )));
        assert!(!is_macos_helper_binary(Path::new(
            "Foo.app/Contents/MacOS/Foo"
        )));
    }

    #[test]
    fn validate_contained_symlink_allows_framework_link_and_blocks_escapes() {
        let dest = Path::new("/tmp/gitshelf-stage");
        let link = Path::new("Contents/Frameworks/Foo.framework/Versions/Current");

        assert!(validate_contained_symlink(dest, link, Path::new("A")).is_ok());
        assert!(
            validate_contained_symlink(dest, Path::new("bin/tool"), Path::new("../lib/tool"))
                .is_ok()
        );
        assert!(validate_contained_symlink(dest, link, Path::new("/etc/passwd")).is_err());
        assert!(
            validate_contained_symlink(dest, link, Path::new("../../../../../etc/passwd")).is_err()
        );
        assert!(
            validate_contained_symlink(dest, Path::new("bin/tool"), Path::new("../../etc/passwd"))
                .is_err()
        );
        assert!(validate_contained_symlink(dest, link, Path::new("")).is_err());
    }

    #[test]
    fn macho_fat_rejects_overlapping_or_tiny_slices_and_verifies_on_disk() {
        // Overlapping offset (< header_end = 28) must be rejected.
        let mut overlapping = Vec::new();
        overlapping.extend_from_slice(&0xCAFE_BABEu32.to_be_bytes());
        overlapping.extend_from_slice(&1u32.to_be_bytes());
        overlapping.extend_from_slice(&0x0100_000Cu32.to_be_bytes());
        overlapping.extend_from_slice(&0u32.to_be_bytes());
        overlapping.extend_from_slice(&16u32.to_be_bytes());
        overlapping.extend_from_slice(&0x100u32.to_be_bytes());
        overlapping.extend_from_slice(&0u32.to_be_bytes());
        assert!(!is_macho_bytes_compatible(
            &overlapping,
            SystemArch::Aarch64
        ));

        // Tiny slice (< 16 bytes) must be rejected.
        let mut tiny = Vec::new();
        tiny.extend_from_slice(&0xCAFE_BABEu32.to_be_bytes());
        tiny.extend_from_slice(&1u32.to_be_bytes());
        tiny.extend_from_slice(&0x0100_000Cu32.to_be_bytes());
        tiny.extend_from_slice(&0u32.to_be_bytes());
        tiny.extend_from_slice(&0x4000u32.to_be_bytes());
        tiny.extend_from_slice(&8u32.to_be_bytes());
        tiny.extend_from_slice(&0u32.to_be_bytes());
        assert!(!is_macho_bytes_compatible(&tiny, SystemArch::Aarch64));

        // Real 16 KiB-aligned Universal Fat files on disk.
        let dir = tempfile::tempdir().unwrap();
        let write_fat_file = |name: &str, filetype: u32| -> PathBuf {
            let mut file_buf = vec![0u8; 0x4000];
            let mut hdr = Vec::new();
            hdr.extend_from_slice(&0xCAFE_BABEu32.to_be_bytes());
            hdr.extend_from_slice(&1u32.to_be_bytes());
            hdr.extend_from_slice(&0x0100_000Cu32.to_be_bytes());
            hdr.extend_from_slice(&0u32.to_be_bytes());
            hdr.extend_from_slice(&0x4000u32.to_be_bytes());
            hdr.extend_from_slice(&32u32.to_be_bytes());
            hdr.extend_from_slice(&14u32.to_be_bytes());
            file_buf[..hdr.len()].copy_from_slice(&hdr);
            file_buf.extend_from_slice(&make_macho64_le(0x0100_000C, filetype));
            let path = dir.path().join(name);
            std::fs::write(&path, file_buf).unwrap();
            path
        };

        let fat_exec = write_fat_file("universal-exec", 2);
        let fat_dylib = write_fat_file("universal-dylib", 6);
        assert!(is_macho_executable(&fat_exec, SystemArch::Aarch64));
        assert!(!is_macho_executable(&fat_exec, SystemArch::X86_64));
        assert!(!is_macho_executable(&fat_dylib, SystemArch::Aarch64));

        // Truncated Fat file whose slice offset points past EOF must be rejected.
        let truncated_path = dir.path().join("truncated-fat");
        std::fs::write(&truncated_path, make_fat_macho(&[0x0100_000C])).unwrap();
        assert!(!is_macho_executable(&truncated_path, SystemArch::Aarch64));
    }

    #[test]
    fn validates_external_url_scheme_strictly() {
        assert_eq!(
            validate_external_url("https://github.com/astro1961/gitshelf").as_deref(),
            Some("https://github.com/astro1961/gitshelf")
        );
        assert_eq!(
            validate_external_url("http://example.com/path").as_deref(),
            Some("http://example.com/path")
        );
        assert_eq!(validate_external_url("file:///etc/passwd"), None);
        assert_eq!(validate_external_url("javascript:alert(1)"), None);
        assert_eq!(validate_external_url("smb://evil.example/share"), None);
        assert_eq!(validate_external_url("not a url"), None);
    }

    #[test]
    fn parses_macos_apple_languages_plist_output() {
        let raw = "(\n    \"ru-RU\",\n    \"en-US\"\n)\n";
        assert_eq!(parse_macos_apple_languages(raw).as_deref(), Some("ru-RU"));
        assert_eq!(parse_macos_apple_languages("(\n)\n"), None);
        assert_eq!(parse_macos_apple_languages(""), None);
    }

    #[test]
    fn sanitizes_single_line_paste_newlines() {
        assert_eq!(sanitize_single_line_paste("glpat-abc123\n"), "glpat-abc123");
        assert_eq!(
            sanitize_single_line_paste("\r\ntoken-part1\ntoken-part2\r\n"),
            "token-part1token-part2"
        );
    }
}
