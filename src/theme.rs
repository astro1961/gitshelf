use notify::RecommendedWatcher;
#[cfg(any(target_os = "linux", test))]
use notify::{Event, EventKind};
#[cfg(target_os = "linux")]
use notify::{RecursiveMode, Watcher};
use std::collections::HashMap;
use std::fs;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub fn parse_hex(s: &str) -> Option<Self> {
        let hex = s.trim().trim_start_matches('#');
        if hex.len() != 6 {
            return None;
        }
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(Self { r, g, b })
    }

    pub fn luminance(&self) -> f32 {
        0.2126 * (self.r as f32 / 255.0)
            + 0.7152 * (self.g as f32 / 255.0)
            + 0.0722 * (self.b as f32 / 255.0)
    }

    pub fn to_slint_color(&self) -> slint::Color {
        slint::Color::from_rgb_u8(self.r, self.g, self.b)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmarchyTheme {
    pub name: String,
    pub is_light: bool,
    pub background: Rgb,
    pub dark_background: Rgb,
    pub darker_background: Rgb,
    pub lighter_background: Rgb,
    pub selection: Rgb,
    pub muted: Rgb,
    pub foreground: Rgb,
    pub dark_foreground: Rgb,
    pub bright_foreground: Rgb,
    pub accent: Rgb,
    pub accent_foreground: Rgb,
    pub green: Rgb,
    pub yellow: Rgb,
    pub cyan: Rgb,
    pub magenta: Rgb,
    pub red: Rgb,
}

impl Default for OmarchyTheme {
    fn default() -> Self {
        // Catppuccin Mocha / Omarchy default fallback
        Self {
            name: "OMARCHY-MOCHA".into(),
            is_light: false,
            background: Rgb::new(0x1e, 0x1e, 0x2e),
            dark_background: Rgb::new(0x17, 0x17, 0x23),
            darker_background: Rgb::new(0x0f, 0x0f, 0x17),
            lighter_background: Rgb::new(0x35, 0x35, 0x43),
            selection: Rgb::new(0x35, 0x35, 0x43),
            muted: Rgb::new(0x45, 0x47, 0x5a),
            foreground: Rgb::new(0xcd, 0xd6, 0xf4),
            dark_foreground: Rgb::new(0x9a, 0xa1, 0xb7),
            bright_foreground: Rgb::new(0xda, 0xe0, 0xf7),
            accent: Rgb::new(0x89, 0xb4, 0xfa),
            accent_foreground: Rgb::new(0x1e, 0x1e, 0x2e),
            green: Rgb::new(0xa6, 0xe3, 0xa1),
            yellow: Rgb::new(0xf9, 0xe2, 0xaf),
            cyan: Rgb::new(0x94, 0xe2, 0xd5),
            magenta: Rgb::new(0xcb, 0xa6, 0xf7),
            red: Rgb::new(0xf3, 0x8b, 0xa8),
        }
    }
}

impl OmarchyTheme {
    pub fn colors_toml_path() -> PathBuf {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".local/state/omarchy/current/theme/colors.toml")
    }

    pub fn load_live() -> Self {
        let path = Self::colors_toml_path();
        let theme_name = path
            .parent()
            .and_then(|p| fs::read_link(p).ok())
            .and_then(|target| {
                target
                    .file_name()
                    .map(|n| n.to_string_lossy().to_uppercase())
            })
            .unwrap_or_else(|| "OMARCHY".to_string());

        match fs::read_to_string(&path) {
            Ok(content) => Self::parse_colors_toml(&content, &theme_name),
            Err(_) => Self::default(),
        }
    }

    /// Parses Omarchy `colors.toml` supporting quoted, bare, and comment-trailing values.
    pub fn parse_colors_toml(content: &str, name: &str) -> Self {
        let mut map: HashMap<String, String> = HashMap::new();
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim().to_lowercase();
                let mut val = v.trim();
                // Strip trailing comment while preserving `#RRGGBB` inside quotes or at start
                if val.starts_with('"') {
                    if let Some(end) = val[1..].find('"') {
                        val = &val[1..1 + end];
                    }
                } else if val.starts_with('\'') {
                    if let Some(end) = val[1..].find('\'') {
                        val = &val[1..1 + end];
                    }
                } else if let Some(space_comment) = val.find(" #") {
                    val = val[..space_comment].trim();
                }
                map.insert(key, val.trim().to_string());
            }
        }

        let mut theme = Self::default();
        if !name.is_empty() {
            theme.name = name.to_uppercase();
        }

        let get_rgb = |keys: &[&str]| -> Option<Rgb> {
            for k in keys {
                if let Some(v) = map.get(*k)
                    && let Some(rgb) = Rgb::parse_hex(v)
                {
                    return Some(rgb);
                }
            }
            None
        };

        if let Some(c) = get_rgb(&["background"]) {
            theme.background = c;
        }
        if let Some(c) = get_rgb(&["foreground"]) {
            theme.foreground = c;
        }
        if let Some(c) = get_rgb(&["accent", "blue"]) {
            theme.accent = c;
        }

        theme.is_light = map
            .get("mode")
            .map(|m| m.eq_ignore_ascii_case("light"))
            .unwrap_or_else(|| theme.background.luminance() > 0.5);

        theme.dark_background = get_rgb(&["dark_background"])
            .unwrap_or_else(|| shift_rgb(theme.background, if theme.is_light { -10 } else { -8 }));
        theme.darker_background = get_rgb(&["darker_background"])
            .unwrap_or_else(|| shift_rgb(theme.background, if theme.is_light { -20 } else { -16 }));
        theme.lighter_background = get_rgb(&["lighter_background", "selection"])
            .unwrap_or_else(|| shift_rgb(theme.background, if theme.is_light { -16 } else { 20 }));
        theme.selection = get_rgb(&["selection"]).unwrap_or(theme.lighter_background);
        theme.muted = get_rgb(&["muted", "color8"])
            .unwrap_or_else(|| shift_rgb(theme.background, if theme.is_light { -50 } else { 42 }));
        theme.dark_foreground = get_rgb(&["dark_foreground"])
            .unwrap_or_else(|| shift_rgb(theme.foreground, if theme.is_light { 35 } else { -45 }));
        theme.bright_foreground =
            get_rgb(&["bright_foreground", "light_foreground"]).unwrap_or(theme.foreground);

        theme.green = get_rgb(&["green", "color2"]).unwrap_or(theme.green);
        theme.yellow = get_rgb(&["yellow", "color3"]).unwrap_or(theme.yellow);
        theme.cyan = get_rgb(&["cyan", "color6"]).unwrap_or(theme.cyan);
        theme.magenta = get_rgb(&["magenta", "color5"]).unwrap_or(theme.magenta);
        theme.red = get_rgb(&["red", "color1"]).unwrap_or(theme.red);

        // Ensure readable label on accent regardless of light/dark accent
        theme.accent_foreground = if theme.accent.luminance() > 0.45 {
            Rgb::new(0x11, 0x11, 0x1b)
        } else {
            Rgb::new(0xf5, 0xf7, 0xff)
        };

        theme
    }
}

fn shift_rgb(c: Rgb, delta: i16) -> Rgb {
    Rgb {
        r: (c.r as i16 + delta).clamp(0, 255) as u8,
        g: (c.g as i16 + delta).clamp(0, 255) as u8,
        b: (c.b as i16 + delta).clamp(0, 255) as u8,
    }
}

#[cfg(any(target_os = "linux", test))]
fn is_relevant_theme_event(ev: &Event) -> bool {
    // CRITICAL: Ignore Access events (Open/Close/Read) — otherwise calling `load_live()`
    // inside the watched directory triggers another inotify Access event in an infinite loop!
    let is_mutation = matches!(
        ev.kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
    );
    if !is_mutation {
        return false;
    }
    if ev.paths.is_empty() {
        return true;
    }
    ev.paths.iter().any(|p| {
        let s = p.to_string_lossy();
        s.ends_with("colors.toml")
            || s.ends_with("/theme")
            || s.contains("/theme/")
            || s.ends_with("/current")
    })
}

/// Watches the nearest existing ancestor of Omarchy's theme directory so theme switches
/// (including symlink replacements) update the live UI immediately without self-triggering.
pub fn spawn_theme_watcher<F>(on_change: F) -> Option<RecommendedWatcher>
where
    F: Fn(OmarchyTheme) + Send + 'static,
{
    #[cfg(not(target_os = "linux"))]
    {
        let _ = on_change;
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        let target = OmarchyTheme::colors_toml_path();
        let watch_dir = nearest_existing_dir(&target)?;
        let last_theme = Mutex::new(OmarchyTheme::load_live());

        let mut watcher = notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
            let Ok(ev) = res else {
                return;
            };
            if !is_relevant_theme_event(&ev) {
                return;
            }
            let fresh = OmarchyTheme::load_live();
            let changed = {
                let mut guard = last_theme.lock().unwrap();
                if *guard != fresh {
                    *guard = fresh.clone();
                    true
                } else {
                    false
                }
            };
            if changed {
                on_change(fresh);
            }
        })
        .ok()?;

        watcher.watch(&watch_dir, RecursiveMode::Recursive).ok()?;
        Some(watcher)
    }
}

#[cfg(target_os = "linux")]
fn nearest_existing_dir(path: &Path) -> Option<PathBuf> {
    let mut cur = path.parent();
    while let Some(p) = cur {
        if p.exists() && p.is_dir() {
            return Some(p.to_path_buf());
        }
        cur = p.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_omarchy_v4_colors_toml() {
        let sample = r##"
# Generated by Aether for Omarchy v4.
mode = "dark"
accent = "#89b4fa"
background = "#1e1e2e" # base
foreground = '#cdd6f4'
green = #a6e3a1
"##;
        let t = OmarchyTheme::parse_colors_toml(sample, "catppuccin-mocha");
        assert!(!t.is_light);
        assert_eq!(t.name, "CATPPUCCIN-MOCHA");
        assert_eq!(t.accent, Rgb::new(0x89, 0xb4, 0xfa));
        assert_eq!(t.background, Rgb::new(0x1e, 0x1e, 0x2e));
        assert_eq!(t.foreground, Rgb::new(0xcd, 0xd6, 0xf4));
        assert_eq!(t.green, Rgb::new(0xa6, 0xe3, 0xa1));
        assert_eq!(t.accent_foreground, Rgb::new(0x11, 0x11, 0x1b));
    }

    #[test]
    fn parses_light_theme_with_contrast_accent_fg() {
        let sample = r##"
mode = "light"
background = "#eff1f5"
foreground = "#4c4f69"
accent = "#1e66f5"
"##;
        let t = OmarchyTheme::parse_colors_toml(sample, "catppuccin-latte");
        assert!(t.is_light);
        assert_eq!(t.accent_foreground, Rgb::new(0xf5, 0xf7, 0xff));
    }

    #[test]
    fn theme_watcher_ignores_read_access_and_unrelated_paths() {
        use notify::event::{AccessKind, AccessMode, ModifyKind};
        let access_ev = Event {
            kind: EventKind::Access(AccessKind::Close(AccessMode::Read)),
            paths: vec![PathBuf::from(
                "/home/u/.local/state/omarchy/current/theme/colors.toml",
            )],
            attrs: Default::default(),
        };
        assert!(!is_relevant_theme_event(&access_ev));

        let unrelated_ev = Event {
            kind: EventKind::Modify(ModifyKind::Any),
            paths: vec![PathBuf::from("/home/u/.local/state/omarchy/other.log")],
            attrs: Default::default(),
        };
        assert!(!is_relevant_theme_event(&unrelated_ev));

        let real_ev = Event {
            kind: EventKind::Modify(ModifyKind::Any),
            paths: vec![PathBuf::from(
                "/home/u/.local/state/omarchy/current/theme/colors.toml",
            )],
            attrs: Default::default(),
        };
        assert!(is_relevant_theme_event(&real_ev));
    }
}
