use crate::models::{AppSummary, InstalledApp, ReleaseInfo};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub enum NewsBatch {
    Seed,
    Refresh,
    ViewedPage,
}

#[derive(Clone)]
pub struct StoreDb {
    path: PathBuf,
    conn: Arc<Mutex<Connection>>,
}

#[derive(Debug, Clone)]
pub struct CachedEntry<T> {
    pub value: T,
    pub etag: Option<String>,
    pub updated_at: i64,
}

impl StoreDb {
    pub fn default_path() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("gitshelf")
            .join("gitshelf.db")
    }

    pub fn open_default() -> Result<Self> {
        Self::open(&Self::default_path())
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed opening sqlite db at {}", path.display()))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA temp_store = MEMORY;
            PRAGMA cache_size = -16000;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS new_apps (
                full_name TEXT PRIMARY KEY COLLATE NOCASE,
                unread_json TEXT
            );

            CREATE TABLE IF NOT EXISTS repo_cache (
                full_name TEXT PRIMARY KEY,
                json TEXT NOT NULL,
                etag TEXT,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS releases_cache (
                full_name TEXT PRIMARY KEY,
                json TEXT NOT NULL,
                etag TEXT,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS readme_cache (
                full_name TEXT PRIMARY KEY,
                raw_md TEXT NOT NULL,
                default_branch TEXT NOT NULL,
                etag TEXT,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS translation_cache (
                cache_key TEXT PRIMARY KEY,
                provider TEXT NOT NULL,
                target_lang TEXT NOT NULL,
                translated_json TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS search_cache (
                cache_key TEXT PRIMARY KEY,
                json TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS installed_apps (
                full_name TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                version TEXT NOT NULL,
                asset_id INTEGER NOT NULL,
                asset_name TEXT NOT NULL,
                install_kind TEXT NOT NULL,
                exec_path TEXT NOT NULL,
                desktop_path TEXT NOT NULL,
                files_json TEXT NOT NULL,
                installed_at TEXT NOT NULL,
                latest_available TEXT NOT NULL DEFAULT ''
            );
            ",
        )?;

        Ok(Self {
            path: path.to_path_buf(),
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn get_repo_cache(&self, full_name: &str) -> Result<Option<CachedEntry<AppSummary>>> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(String, Option<String>, i64)> = conn
            .query_row(
                "SELECT json, etag, updated_at FROM repo_cache WHERE full_name = ?1",
                params![full_name],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        match row {
            Some((json, etag, updated_at)) => {
                let value: AppSummary = serde_json::from_str(&json)?;
                Ok(Some(CachedEntry {
                    value,
                    etag,
                    updated_at,
                }))
            }
            None => Ok(None),
        }
    }

    pub fn put_repo_cache(&self, app: &AppSummary, etag: Option<&str>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let json = serde_json::to_string(app)?;
        let now = chrono::Utc::now().timestamp();
        conn.execute(
            "INSERT INTO repo_cache (full_name, json, etag, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(full_name) DO UPDATE SET json=excluded.json, etag=excluded.etag, updated_at=excluded.updated_at",
            params![app.full_name(), json, etag, now],
        )?;
        Ok(())
    }

    pub fn get_releases_cache(&self, full_name: &str) -> Result<Option<CachedEntry<Vec<ReleaseInfo>>>> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(String, Option<String>, i64)> = conn
            .query_row(
                "SELECT json, etag, updated_at FROM releases_cache WHERE full_name = ?1",
                params![full_name],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        match row {
            Some((json, etag, updated_at)) => {
                let value: Vec<ReleaseInfo> = serde_json::from_str(&json)?;
                Ok(Some(CachedEntry {
                    value,
                    etag,
                    updated_at,
                }))
            }
            None => Ok(None),
        }
    }

    pub fn put_releases_cache(
        &self,
        full_name: &str,
        releases: &[ReleaseInfo],
        etag: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let json = serde_json::to_string(releases)?;
        let now = chrono::Utc::now().timestamp();
        conn.execute(
            "INSERT INTO releases_cache (full_name, json, etag, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(full_name) DO UPDATE SET json=excluded.json, etag=excluded.etag, updated_at=excluded.updated_at",
            params![full_name, json, etag, now],
        )?;
        Ok(())
    }

    pub fn get_readme_cache(&self, full_name: &str) -> Result<Option<CachedEntry<(String, String)>>> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(String, String, Option<String>, i64)> = conn
            .query_row(
                "SELECT raw_md, default_branch, etag, updated_at FROM readme_cache WHERE full_name = ?1",
                params![full_name],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        Ok(row.map(|(raw_md, branch, etag, updated_at)| CachedEntry {
            value: (raw_md, branch),
            etag,
            updated_at,
        }))
    }

    pub fn put_readme_cache(
        &self,
        full_name: &str,
        raw_md: &str,
        default_branch: &str,
        etag: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let now = chrono::Utc::now().timestamp();
        conn.execute(
            "INSERT INTO readme_cache (full_name, raw_md, default_branch, etag, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(full_name) DO UPDATE SET raw_md=excluded.raw_md, default_branch=excluded.default_branch, etag=excluded.etag, updated_at=excluded.updated_at",
            params![full_name, raw_md, default_branch, etag, now],
        )?;
        Ok(())
    }

    pub fn get_translation_cache(&self, cache_key: &str) -> Result<Option<Vec<String>>> {
        let conn = self.conn.lock().unwrap();
        let row: Option<String> = conn
            .query_row(
                "SELECT translated_json FROM translation_cache WHERE cache_key = ?1",
                params![cache_key],
                |r| r.get(0),
            )
            .optional()?;
        match row {
            Some(json) => Ok(Some(serde_json::from_str(&json)?)),
            None => Ok(None),
        }
    }

    pub fn put_translation_cache(
        &self,
        cache_key: &str,
        provider: &str,
        target_lang: &str,
        translated: &[String],
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let json = serde_json::to_string(translated)?;
        let now = chrono::Utc::now().timestamp();
        conn.execute(
            "INSERT INTO translation_cache (cache_key, provider, target_lang, translated_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(cache_key) DO UPDATE SET translated_json=excluded.translated_json, created_at=excluded.created_at",
            params![cache_key, provider, target_lang, json, now],
        )?;
        Ok(())
    }

    pub fn get_search_cache(&self, cache_key: &str, max_age_secs: i64) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(String, i64)> = conn
            .query_row(
                "SELECT json, updated_at FROM search_cache WHERE cache_key = ?1",
                params![cache_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let now = chrono::Utc::now().timestamp();
        Ok(row.and_then(|(json, updated_at)| {
            if now.saturating_sub(updated_at) <= max_age_secs {
                Some(json)
            } else {
                None
            }
        }))
    }

    pub fn put_search_cache(&self, cache_key: &str, json: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let now = chrono::Utc::now().timestamp();
        conn.execute(
            "INSERT INTO search_cache (cache_key, json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(cache_key) DO UPDATE SET json=excluded.json, updated_at=excluded.updated_at",
            params![cache_key, json, now],
        )?;
        Ok(())
    }

    pub fn list_installed(&self) -> Result<Vec<InstalledApp>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT full_name, name, version, asset_id, asset_name, install_kind, exec_path, desktop_path, files_json, installed_at, latest_available
             FROM installed_apps ORDER BY name COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let files_json: String = r.get(8)?;
            let files: Vec<String> = serde_json::from_str(&files_json).unwrap_or_default();
            Ok(InstalledApp {
                full_name: r.get(0)?,
                name: r.get(1)?,
                version: r.get(2)?,
                asset_id: r.get::<_, i64>(3)? as u64,
                asset_name: r.get(4)?,
                install_kind: r.get(5)?,
                exec_path: r.get(6)?,
                desktop_path: r.get(7)?,
                files,
                installed_at: r.get(9)?,
                latest_available: r.get(10)?,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    pub fn get_installed(&self, full_name: &str) -> Result<Option<InstalledApp>> {
        let all = self.list_installed()?;
        Ok(all
            .into_iter()
            .find(|a| a.full_name.eq_ignore_ascii_case(full_name)))
    }

    pub fn upsert_installed(&self, app: &InstalledApp) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let files_json = serde_json::to_string(&app.files)?;
        conn.execute(
            "INSERT INTO installed_apps (full_name, name, version, asset_id, asset_name, install_kind, exec_path, desktop_path, files_json, installed_at, latest_available)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(full_name) DO UPDATE SET
                name=excluded.name,
                version=excluded.version,
                asset_id=excluded.asset_id,
                asset_name=excluded.asset_name,
                install_kind=excluded.install_kind,
                exec_path=excluded.exec_path,
                desktop_path=excluded.desktop_path,
                files_json=excluded.files_json,
                installed_at=excluded.installed_at,
                latest_available=excluded.latest_available",
            params![
                app.full_name,
                app.name,
                app.version,
                app.asset_id as i64,
                app.asset_name,
                app.install_kind,
                app.exec_path,
                app.desktop_path,
                files_json,
                app.installed_at,
                app.latest_available,
            ],
        )?;
        Ok(())
    }

    pub fn set_latest_available(&self, full_name: &str, latest_tag: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE installed_apps SET latest_available = ?2 WHERE full_name = ?1",
            params![full_name, latest_tag],
        )?;
        Ok(())
    }

    pub fn remove_installed(&self, full_name: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM installed_apps WHERE full_name = ?1",
            params![full_name],
        )?;
        Ok(())
    }

    /// Keep the identity after reading, so a later push cannot notify twice.
    /// Only unread rows need a payload for opening the list while offline.
    pub fn record_news(&self, apps: &[AppSummary], batch: NewsBatch) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let notify = match batch {
            NewsBatch::Seed => true,
            NewsBatch::ViewedPage => false,
            NewsBatch::Refresh => {
                // The empty key cannot be a repository. The first successful
                // request establishes a baseline even if it returned no apps.
                tx.execute("INSERT OR IGNORE INTO new_apps VALUES ('', NULL)", [])? == 0
            }
        };
        {
            let mut insert = tx.prepare(
                "INSERT OR IGNORE INTO new_apps (full_name, unread_json) VALUES (?1, ?2)",
            )?;
            for app in apps {
                let payload = (notify && app.is_new).then(|| serde_json::to_string(app)).transpose()?;
                insert.execute(params![app.full_name(), payload])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn unread_news(&self, mark_read: bool) -> Result<Vec<AppSummary>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut apps = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT unread_json FROM new_apps WHERE unread_json IS NOT NULL ORDER BY rowid DESC",
            )?;
            for json in stmt.query_map([], |r| r.get::<_, String>(0))? {
                apps.push(serde_json::from_str(&json?)?);
            }
        }
        if mark_read && !apps.is_empty() {
            tx.execute("UPDATE new_apps SET unread_json = NULL WHERE unread_json IS NOT NULL", [])?;
        }
        tx.commit()?;
        Ok(apps)
    }

    pub fn clear_caches(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            "DELETE FROM repo_cache; DELETE FROM releases_cache; DELETE FROM readme_cache; DELETE FROM translation_cache; DELETE FROM search_cache; VACUUM;",
        )?;
        Ok(())
    }

    pub fn cache_size_bytes(&self) -> u64 {
        fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn installed_and_translation_cache_roundtrip() {
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("test.db")).unwrap();

        let app = InstalledApp {
            full_name: "rtk-ai/rtk".into(),
            name: "rtk".into(),
            version: "v1.3.0".into(),
            asset_id: 42,
            asset_name: "rtk-linux.tar.gz".into(),
            install_kind: "archive".into(),
            exec_path: "/tmp/rtk".into(),
            desktop_path: String::new(),
            files: vec!["/tmp/rtk".into()],
            installed_at: "2026-12-12T00:00:00Z".into(),
            latest_available: "v1.4.0".into(),
        };
        db.upsert_installed(&app).unwrap();
        let got = db.get_installed("rtk-ai/rtk").unwrap().unwrap();
        assert_eq!(got.version, "v1.3.0");
        assert!(got.has_update());

        db.put_translation_cache("k1", "deepl", "ru", &["Привет".into()])
            .unwrap();
        assert_eq!(
            db.get_translation_cache("k1").unwrap(),
            Some(vec!["Привет".to_string()])
        );

        db.put_search_cache("search:test:1", "{\"items\":[]}")
            .unwrap();
        assert_eq!(
            db.get_search_cache("search:test:1", 60).unwrap(),
            Some("{\"items\":[]}".to_string())
        );

        db.clear_caches().unwrap();
        assert!(db.get_translation_cache("k1").unwrap().is_none());
        assert!(db.get_search_cache("search:test:1", 60).unwrap().is_none());
        // Installed apps must survive cache clear
        assert!(db.get_installed("rtk-ai/rtk").unwrap().is_some());
    }
}
