use crate::MainWindow;
use crate::app::icons::IconLoader;
use crate::app::state::{
    AppState, apply_catalog_snapshot_ui, refresh_catalog_badges_from_state, snapshot_catalog_ui,
};
use crate::app::{ToastLevel, ToastManager};
use gitshelf::db::StoreDb;
use gitshelf::github::GitHubClient;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

pub fn format_now_hhmm() -> String {
    chrono::Local::now().format("%H:%M").to_string()
}

pub async fn run_news_refresh(
    gh: &GitHubClient,
    db: &StoreDb,
    state: &Arc<Mutex<AppState>>,
    icons: &IconLoader,
    rt: &Arc<Runtime>,
    weak: &slint::Weak<MainWindow>,
) {
    if let Err(err) = gh.refresh_news().await {
        tracing::warn!("Не удалось проверить новинки: {err}");
        return;
    }
    let db_c = db.clone();
    let state_c = state.clone();
    let icons_c = icons.clone();
    let rt_c = rt.clone();
    let weak_c = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(w) = weak_c.upgrade() else { return };
        let viewing = w.get_active_nav() == "new";
        let mut s = state_c.lock().unwrap();
        let before = s.feed.remote_apps.len();
        if let Err(err) = s.sync_news(&db_c, viewing) {
            tracing::warn!("Не удалось прочитать новинки: {err}");
            return;
        }
        let count = s.unread_new;
        let snapshot = (viewing && s.feed.remote_apps.len() != before)
            .then(|| snapshot_catalog_ui(&s, Some(&icons_c)));
        drop(s);
        if let Some(snapshot) = snapshot {
            apply_catalog_snapshot_ui(&w, snapshot, Some((&icons_c, &rt_c)));
        } else {
            w.set_new_count(count);
        }
        w.set_last_sync_text(format!("Обновлено в {}", format_now_hhmm()).into());
    });
}

#[allow(clippy::too_many_arguments)]
pub async fn run_updates_check(
    gh: &GitHubClient,
    db: &StoreDb,
    state: &Arc<Mutex<AppState>>,
    icons: &IconLoader,
    rt: &Arc<Runtime>,
    toast: &ToastManager,
    weak: &slint::Weak<MainWindow>,
    manual: bool,
) {
    let cfg = state.lock().unwrap().config.clone();
    let res = gh.check_updates_for_installed_with_config(&cfg).await;
    if let Ok(list) = db.list_installed_async().await {
        let mut st = state.lock().unwrap();
        st.installed_map = list
            .into_iter()
            .map(|a| (a.full_name.to_lowercase(), a))
            .collect();
    }
    let st_ref = state.clone();
    let ic_ref = icons.clone();
    let rt_ref = rt.clone();
    let toast_ref = toast.clone();
    let w = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(win) = w.upgrade() {
            win.set_status_text("READY".into());
            win.set_last_sync_text(format!("Проверено в {}", format_now_hhmm()).into());
            refresh_catalog_badges_from_state(&win, &st_ref, &ic_ref, &rt_ref);
            match res {
                Ok(summary) if summary.updates > 0 => {
                    if summary.failed > 0 {
                        toast_ref.show(
                            &win,
                            format!(
                                "Доступно обновлений: {} (ошибок проверки: {})",
                                summary.updates, summary.failed
                            ),
                            ToastLevel::Warn,
                        );
                    } else {
                        toast_ref.show(
                            &win,
                            format!("Доступно обновлений: {}", summary.updates),
                            ToastLevel::Info,
                        );
                    }
                }
                Ok(summary) if summary.failed > 0 && summary.checked == 0 => {
                    if manual {
                        toast_ref.show(
                            &win,
                            format!(
                                "Не удалось проверить обновления (ошибок: {})",
                                summary.failed
                            ),
                            ToastLevel::Error,
                        );
                    } else {
                        tracing::warn!(
                            "Фоновая проверка обновлений завершилась ошибками: {}",
                            summary.failed
                        );
                    }
                }
                Ok(summary) if summary.failed > 0 => {
                    if manual {
                        toast_ref.show(
                            &win,
                            format!(
                                "Обновлений нет среди {} проверенных (ошибок: {})",
                                summary.checked, summary.failed
                            ),
                            ToastLevel::Warn,
                        );
                    } else {
                        tracing::warn!(
                            "Часть проверок обновлений не удалась: {} из {}",
                            summary.failed,
                            summary.checked + summary.failed
                        );
                    }
                }
                Ok(_) if manual => {
                    toast_ref.show(
                        &win,
                        "Все установленные приложения актуальны",
                        ToastLevel::Success,
                    );
                }
                Ok(_) => {}
                Err(e) if manual => {
                    toast_ref.show(&win, format!("Ошибка проверки: {e}"), ToastLevel::Error);
                }
                Err(e) => {
                    tracing::warn!("Фоновая проверка обновлений не удалась: {e}");
                }
            }
        }
    });
}

/// Spawns periodic background synchronization for installed app updates and news.
/// Intervals are read dynamically from `AppState.config.sync` so Settings changes apply live.
#[allow(clippy::too_many_arguments)]
pub fn spawn_background_sync(
    gh: GitHubClient,
    db: StoreDb,
    state: Arc<Mutex<AppState>>,
    icons: IconLoader,
    rt: Arc<Runtime>,
    toast: ToastManager,
    weak: slint::Weak<MainWindow>,
) {
    let rt_loop = rt.clone();
    rt.spawn(async move {
        // Delay initial background sync slightly so first paint & user browsing stay snappy
        tokio::time::sleep(Duration::from_secs(4)).await;
        let (startup_upd_mins, startup_news_mins) = {
            let s = state.lock().unwrap();
            (
                s.config.sync.updates_interval_mins,
                s.config.sync.news_interval_mins,
            )
        };
        tokio::join!(
            async {
                if startup_news_mins > 0 {
                    run_news_refresh(&gh, &db, &state, &icons, &rt_loop, &weak).await;
                }
            },
            async {
                if startup_upd_mins > 0 {
                    run_updates_check(&gh, &db, &state, &icons, &rt_loop, &toast, &weak, false)
                        .await;
                }
            }
        );

        let mut last_updates = Instant::now();
        let mut last_news = Instant::now();
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            ticker.tick().await;
            let (upd_mins, news_mins) = {
                let s = state.lock().unwrap();
                (
                    s.config.sync.updates_interval_mins,
                    s.config.sync.news_interval_mins,
                )
            };

            if upd_mins > 0 && last_updates.elapsed() >= Duration::from_secs(u64::from(upd_mins) * 60) {
                last_updates = Instant::now();
                run_updates_check(&gh, &db, &state, &icons, &rt_loop, &toast, &weak, false).await;
            }
            if news_mins > 0 && last_news.elapsed() >= Duration::from_secs(u64::from(news_mins) * 60) {
                last_news = Instant::now();
                run_news_refresh(&gh, &db, &state, &icons, &rt_loop, &weak).await;
            }
        }
    });
}
