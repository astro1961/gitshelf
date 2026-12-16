use anyhow::{Context, Result, ensure};
use std::{path::Path, process::Command, sync::OnceLock};

// Use the distribution's libflatpak bindings without requiring Flatpak at link time.
const INSPECT: &str = r#"
import sys, gi
gi.require_version('Flatpak', '1.0')
from gi.repository import Flatpak, Gio
if len(sys.argv) > 1:
    bundle = Flatpak.BundleRef.new(Gio.File.new_for_path(sys.argv[1]))
    print(bundle.format_ref())
"#;

pub fn bundles_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        Command::new("flatpak")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
            && Command::new("python3")
                .args(["-I", "-c", INSPECT])
                .output()
                .is_ok_and(|o| o.status.success())
    })
}

pub fn bundle_ref(path: &Path) -> Result<String> {
    let output = Command::new("python3")
        .args(["-I", "-c", INSPECT])
        .arg(path)
        .output()
        .context("Не удалось запустить проверку Flatpak")?;
    ensure!(
        output.status.success(),
        "Не удалось прочитать метаданные Flatpak"
    );
    let reference = String::from_utf8(output.stdout)?.trim().to_owned();
    validate(&reference)?;
    Ok(reference)
}

fn validate(reference: &str) -> Result<()> {
    let parts: Vec<_> = reference.split('/').collect();
    ensure!(
        parts.len() == 4
            && parts[0] == "app"
            && parts[1..].iter().all(|s| !s.is_empty()
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))),
        "Ожидался Flatpak-пакет приложения"
    );
    Ok(())
}

#[test]
fn only_application_refs() {
    assert!(validate("app/org.test.App/x86_64/stable").is_ok());
    assert!(validate("runtime/org.test.App/x86_64/stable").is_err());
    assert!(validate("app/org.test.App//stable").is_err());
}
