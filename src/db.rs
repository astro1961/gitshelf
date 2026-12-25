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
        let mut conn = Connection::open(path)
            .with_context(|| format!("failed opening sqlite db at {}", path.display()))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA busy_timeout = 5000;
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
                full_name TEXT PRIMARY KEY COLLATE NOCASE,
                name TEXT NOT NULL,
                version TEXT NOT NULL,
                asset_id INTEGER NOT NULL,
                asset_name TEXT NOT NULL,
                install_kind TEXT NOT NULL,
                exec_path TEXT NOT NULL,
                desktop_path TEXT NOT NULL,
                files_json TEXT NOT NULL,
                installed_at TEXT NOT NULL,
                latest_available TEXT NOT NULL DEFAULT '',
                description TEXT NOT NULL DEFAULT '',
                avatar_url TEXT NOT NULL DEFAULT ''
            );
            ",
        )?;

        // Idempotent migration for existing databases created before metadata columns existed
        for (col, def) in [
            ("description", "TEXT NOT NULL DEFAULT ''"),
            ("avatar_url", "TEXT NOT NULL DEFAULT ''"),
        ] {
            let exists: bool = {
                let mut stmt = conn.prepare("PRAGMA table_info(installed_apps)")?;
                let names: Vec<String> = stmt
                    .query_map([], |r| r.get::<_, String>(1))?
                    .filter_map(Result::ok)
                    .collect();
                names.iter().any(|n| n == col)
            };
            if !exists {
                conn.execute(
                    &format!("ALTER TABLE installed_apps ADD COLUMN {col} {def}"),
                    [],
                )?;
            }
        }

        // Idempotent migration: upgrade legacy case-sensitive `installed_apps` PK to `COLLATE NOCASE`
        // while deduplicating any case-colliding entries (keeping the newest `installed_at`).
        let table_sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'installed_apps'",
                [],
                |r| r.get(0),
            )
            .unwrap_or_default();
        if !table_sql.to_ascii_uppercase().contains("COLLATE NOCASE") {
            let tx = conn.transaction()?;
            tx.execute_batch(
                "
                CREATE TABLE installed_apps_nocase (
                    full_name TEXT PRIMARY KEY COLLATE NOCASE,
                    name TEXT NOT NULL,
                    version TEXT NOT NULL,
                    asset_id INTEGER NOT NULL,
                    asset_name TEXT NOT NULL,
                    install_kind TEXT NOT NULL,
                    exec_path TEXT NOT NULL,
                    desktop_path TEXT NOT NULL,
                    files_json TEXT NOT NULL,
                    installed_at TEXT NOT NULL,
                    latest_available TEXT NOT NULL DEFAULT '',
                    description TEXT NOT NULL DEFAULT '',
                    avatar_url TEXT NOT NULL DEFAULT ''
                );
                INSERT OR IGNORE INTO installed_apps_nocase (
                    full_name, name, version, asset_id, asset_name, install_kind,
                    exec_path, desktop_path, files_json, installed_at,
                    latest_available, description, avatar_url
                )
                SELECT
                    full_name, name, version, asset_id, asset_name, install_kind,
                    exec_path, desktop_path, files_json, installed_at,
                    latest_available, description, avatar_url
                FROM installed_apps
                ORDER BY installed_at DESC, rowid DESC;
                DROP TABLE installed_apps;
                ALTER TABLE installed_apps_nocase RENAME TO installed_apps;
                ",
            )?;
            tx.commit()?;
        }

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

    pub fn get_releases_cache(
        &self,
        full_name: &str,
    ) -> Result<Option<CachedEntry<Vec<ReleaseInfo>>>> {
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

    pub fn get_readme_cache(
        &self,
        full_name: &str,
    ) -> Result<Option<CachedEntry<(String, String)>>> {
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
            "SELECT full_name, name, version, asset_id, asset_name, install_kind, exec_path, desktop_path, files_json, installed_at, latest_available, description, avatar_url
             FROM installed_apps ORDER BY name COLLATE NOCASE ASC",
        )?;
        let rows = stmt.query_map([], Self::map_installed_row)?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    fn map_installed_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<InstalledApp> {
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
            description: r.get(11)?,
            avatar_url: r.get(12)?,
        })
    }

    pub fn get_installed(&self, full_name: &str) -> Result<Option<InstalledApp>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT full_name, name, version, asset_id, asset_name, install_kind, exec_path, desktop_path, files_json, installed_at, latest_available, description, avatar_url
             FROM installed_apps WHERE full_name = ?1 COLLATE NOCASE LIMIT 1",
            params![full_name],
            Self::map_installed_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn upsert_installed(&self, app: &InstalledApp) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let files_json = serde_json::to_string(&app.files)?;
        conn.execute(
            "INSERT INTO installed_apps (full_name, name, version, asset_id, asset_name, install_kind, exec_path, desktop_path, files_json, installed_at, latest_available, description, avatar_url)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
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
                latest_available=excluded.latest_available,
                description=CASE WHEN excluded.description != '' THEN excluded.description ELSE installed_apps.description END,
                avatar_url=CASE WHEN excluded.avatar_url != '' THEN excluded.avatar_url ELSE installed_apps.avatar_url END",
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
                app.description,
                app.avatar_url,
            ],
        )?;
        Ok(())
    }

    pub fn set_latest_available(&self, full_name: &str, latest_tag: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE installed_apps SET latest_available = ?2 WHERE full_name = ?1 COLLATE NOCASE",
            params![full_name, latest_tag],
        )?;
        Ok(())
    }

    pub fn remove_installed(&self, full_name: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM installed_apps WHERE full_name = ?1 COLLATE NOCASE",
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
            // Static seed catalog establishes an initial seen baseline without
            // creating fake unread notifications on first launch.
            NewsBatch::Seed | NewsBatch::ViewedPage => false,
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
                let payload = (notify && app.is_new)
                    .then(|| serde_json::to_string(app))
                    .transpose()?;
                insert.execute(params![app.full_name(), payload])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn unread_news(&self, mark_read: bool) -> Result<Vec<AppSummary>> {
        let mut last_err = None;
        for attempt in 0..3 {
            let res: Result<Vec<AppSummary>> = (|| {
                let mut conn = self.conn.lock().unwrap();
                let tx = if mark_read {
                    // Use IMMEDIATE so SQLite honors busy_timeout instead of failing
                    // immediately with SQLITE_BUSY when upgrading a read lock to a write lock.
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?
                } else {
                    conn.transaction()?
                };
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
                    tx.execute(
                        "UPDATE new_apps SET unread_json = NULL WHERE unread_json IS NOT NULL",
                        [],
                    )?;
                }
                tx.commit()?;
                Ok(apps)
            })();
            match res {
                Ok(apps) => return Ok(apps),
                Err(err)
                    if attempt < 2
                        && err
                            .downcast_ref::<rusqlite::Error>()
                            .and_then(|e| e.sqlite_error_code())
                            .is_some_and(|c| {
                                matches!(
                                    c,
                                    rusqlite::ErrorCode::DatabaseBusy
                                        | rusqlite::ErrorCode::DatabaseLocked
                                )
                            }) =>
                {
                    last_err = Some(err);
                    std::thread::sleep(std::time::Duration::from_millis(40 * (attempt + 1)));
                }
                Err(err) => return Err(err),
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("database is busy")))
    }

    pub fn mark_news_read(&self, full_name: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "UPDATE new_apps SET unread_json = NULL WHERE lower(full_name) = lower(?1) AND unread_json IS NOT NULL",
            params![full_name],
        )?;
        Ok(changed > 0)
    }

    pub fn prune_expired_caches(
        &self,
        search_max_age_secs: i64,
        detail_max_age_secs: i64,
        translation_max_age_secs: i64,
    ) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let now = chrono::Utc::now().timestamp();
        let search_cutoff = now.saturating_sub(search_max_age_secs);
        let detail_cutoff = now.saturating_sub(detail_max_age_secs);
        let tr_cutoff = now.saturating_sub(translation_max_age_secs);
        let mut removed = 0usize;
        // Preserve persistent rate-limit pause keys (`*:retry:*`)
        removed += conn.execute(
            "DELETE FROM search_cache WHERE updated_at < ?1 AND cache_key NOT LIKE '%:retry:%'",
            params![search_cutoff],
        )?;
        removed += conn.execute(
            "DELETE FROM repo_cache WHERE updated_at < ?1",
            params![detail_cutoff],
        )?;
        removed += conn.execute(
            "DELETE FROM releases_cache WHERE updated_at < ?1",
            params![detail_cutoff],
        )?;
        removed += conn.execute(
            "DELETE FROM readme_cache WHERE updated_at < ?1",
            params![detail_cutoff],
        )?;
        removed += conn.execute(
            "DELETE FROM translation_cache WHERE created_at < ?1",
            params![tr_cutoff],
        )?;
        Ok(removed)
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

    // Async non-blocking wrappers offloading SQLite I/O from Tokio worker threads
    pub async fn get_repo_cache_async(
        &self,
        full_name: String,
    ) -> Result<Option<CachedEntry<AppSummary>>> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.get_repo_cache(&full_name))
            .await
            .context("db task join failed")?
    }

    pub async fn put_repo_cache_async(&self, app: AppSummary, etag: Option<String>) -> Result<()> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.put_repo_cache(&app, etag.as_deref()))
            .await
            .context("db task join failed")?
    }

    pub async fn get_releases_cache_async(
        &self,
        full_name: String,
    ) -> Result<Option<CachedEntry<Vec<ReleaseInfo>>>> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.get_releases_cache(&full_name))
            .await
            .context("db task join failed")?
    }

    pub async fn put_releases_cache_async(
        &self,
        full_name: String,
        releases: Vec<ReleaseInfo>,
        etag: Option<String>,
    ) -> Result<()> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || {
            db.put_releases_cache(&full_name, &releases, etag.as_deref())
        })
        .await
        .context("db task join failed")?
    }

    pub async fn get_readme_cache_async(
        &self,
        full_name: String,
    ) -> Result<Option<CachedEntry<(String, String)>>> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.get_readme_cache(&full_name))
            .await
            .context("db task join failed")?
    }

    pub async fn put_readme_cache_async(
        &self,
        full_name: String,
        raw_md: String,
        default_branch: String,
        etag: Option<String>,
    ) -> Result<()> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || {
            db.put_readme_cache(&full_name, &raw_md, &default_branch, etag.as_deref())
        })
        .await
        .context("db task join failed")?
    }

    pub async fn get_search_cache_async(
        &self,
        cache_key: String,
        max_age_secs: i64,
    ) -> Result<Option<String>> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.get_search_cache(&cache_key, max_age_secs))
            .await
            .context("db task join failed")?
    }

    pub async fn put_search_cache_async(&self, cache_key: String, json: String) -> Result<()> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.put_search_cache(&cache_key, &json))
            .await
            .context("db task join failed")?
    }

    pub async fn get_translation_cache_async(
        &self,
        cache_key: String,
    ) -> Result<Option<Vec<String>>> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.get_translation_cache(&cache_key))
            .await
            .context("db task join failed")?
    }

    pub async fn put_translation_cache_async(
        &self,
        cache_key: String,
        provider: String,
        target_lang: String,
        translated: Vec<String>,
    ) -> Result<()> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || {
            db.put_translation_cache(&cache_key, &provider, &target_lang, &translated)
        })
        .await
        .context("db task join failed")?
    }

    pub async fn list_installed_async(&self) -> Result<Vec<InstalledApp>> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.list_installed())
            .await
            .context("db task join failed")?
    }

    pub async fn set_latest_available_async(
        &self,
        full_name: String,
        latest_tag: String,
    ) -> Result<()> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.set_latest_available(&full_name, &latest_tag))
            .await
            .context("db task join failed")?
    }

    pub async fn record_news_async(&self, apps: Vec<AppSummary>, batch: NewsBatch) -> Result<()> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.record_news(&apps, batch))
            .await
            .context("db task join failed")?
    }

    pub async fn unread_news_async(&self, mark_read: bool) -> Result<Vec<AppSummary>> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.unread_news(mark_read))
            .await
            .context("db task join failed")?
    }

    pub async fn mark_news_read_async(&self, full_name: String) -> Result<bool> {
        let db = self.clone();
        tokio::task::spawn_blocking(move || db.mark_news_read(&full_name))
            .await
            .context("db task join failed")?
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
            description: "Token saver".into(),
            avatar_url: "https://example.com/rtk.png".into(),
        };
        db.upsert_installed(&app).unwrap();
        let got = db.get_installed("RTK-AI/RTK").unwrap().unwrap();
        assert_eq!(got.version, "v1.3.0");
        assert_eq!(got.description, "Token saver");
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

        // TTL pruning keeps retry pause keys and removes expired entries
        db.put_search_cache("forge:retry:codeberg", "9999999999")
            .unwrap();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "UPDATE search_cache SET updated_at = updated_at - 100000",
                [],
            )
            .unwrap();
        }
        let pruned = db.prune_expired_caches(3600, 3600, 3600).unwrap();
        assert_eq!(pruned, 1);
        assert!(
            db.get_search_cache("search:test:1", i64::MAX)
                .unwrap()
                .is_none()
        );
        assert!(
            db.get_search_cache("forge:retry:codeberg", i64::MAX)
                .unwrap()
                .is_some()
        );

        db.clear_caches().unwrap();
        assert!(db.get_translation_cache("k1").unwrap().is_none());
        assert!(db.get_search_cache("search:test:1", 60).unwrap().is_none());
        // Installed apps must survive cache clear
        assert!(db.get_installed("rtk-ai/rtk").unwrap().is_some());
    }

    #[test]
    fn installed_apps_is_case_insensitive_and_migrates_legacy_duplicates() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("legacy.db");

        // Create a legacy case-sensitive table with conflicting Org/App and org/app rows
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE installed_apps (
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
                INSERT INTO installed_apps VALUES (
                    'Org/App', 'App', 'v1.0.0', 1, 'a', 'Binary', '/tmp/a1', '', '[]',
                    '2026-01-01T00:00:00Z', 'v1.0.0'
                );
                INSERT INTO installed_apps VALUES (
                    'org/app', 'App', 'v2.0.0', 2, 'a2', 'Binary', '/tmp/a2', '', '[]',
                    '2026-06-01T00:00:00Z', 'v2.0.0'
                );
                ",
            )
            .unwrap();
        }

        let db = StoreDb::open(&db_path).unwrap();
        let all = db.list_installed().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].version, "v2.0.0");

        // Case-mismatched upsert updates existing row instead of duplicating
        let mut updated = all[0].clone();
        updated.full_name = "ORG/APP".into();
        updated.version = "v2.1.0".into();
        db.upsert_installed(&updated).unwrap();
        assert_eq!(db.list_installed().unwrap().len(), 1);
        assert_eq!(
            db.get_installed("org/app").unwrap().unwrap().version,
            "v2.1.0"
        );

        // Case-mismatched set_latest_available and remove_installed work cleanly
        db.set_latest_available("Org/App", "v3.0.0").unwrap();
        assert_eq!(
            db.get_installed("org/app")
                .unwrap()
                .unwrap()
                .latest_available,
            "v3.0.0"
        );
        db.remove_installed("Org/App").unwrap();
        assert!(db.list_installed().unwrap().is_empty());
    }
}
