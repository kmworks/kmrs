//! Application state.

use crate::auth::SessionStore;
use crate::config::ServerConfig;
use crate::settings::SettingsProvider;
use kmrs_core::tsid::TsidFactory;
use kmrs_db::pool::Database;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ServerConfig>,
    pub db: Database,
    /// Dedicated connection pools over the same `database.sqlite` file, used only
    /// by background task execution so it never contends with API connections.
    pub task_db: Database,
    pub tasks_db: Database,
    /// kmrs-private state (`kmrs.sqlite`): per-book series metadata contributions,
    /// komf integration, thumbnail storage migration state, reading events,
    /// smart lists; never touches the main database.
    pub kmrs_db: Database,
    pub sessions: SessionStore,
    pub settings: Arc<SettingsProvider>,
    pub tsid: Arc<TsidFactory>,
    pub events: crate::events::EventBus,
    pub task_emitter: Arc<crate::TaskEmitter>,
    pub search_index: Arc<kmrs_search::SearchIndex>,
    pub tracker: Arc<crate::tracker::TrackerServices>,
    pub kepub: Arc<crate::kepub::KepubConverter>,
    pub kobo_proxy: Arc<crate::kobo_proxy::KoboProxy>,
    /// Broadcasts shutdown: the tray's quit action and desktop updates request it, and it is
    /// set once shutdown starts for any reason so open SSE streams can end
    /// (graceful shutdown waits for them)
    pub shutdown_tx: tokio::sync::watch::Sender<bool>,
    pub api_key_activity_throttle: Arc<crate::auth::ApiKeyActivityThrottle>,
    pub user_auth: Arc<crate::auth::UserAuthentication>,
    pub latest_update: crate::update_check::LatestUpdate,
}

#[cfg(any(test, feature = "test-support"))]
pub fn commit_counter(db: &Database) -> Arc<std::sync::atomic::AtomicUsize> {
    let commits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = commits.clone();
    db.rw().unwrap().commit_hook(Some(move || {
        observed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        false
    }));
    commits
}

/// A throwaway tantivy index for tests (one fresh directory per call).
#[cfg(any(test, feature = "test-support"))]
pub fn test_search_index() -> Arc<kmrs_search::SearchIndex> {
    Arc::new(
        kmrs_search::SearchIndex::open(&tempfile::tempdir().unwrap().keep())
            .expect("test search index"),
    )
}

/// Without a subscriber the refresh degradation warnings never reach nextest's
/// failure output, leaving flaky failures undiagnosable.
#[cfg(any(test, feature = "test-support"))]
pub fn init_test_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_test_writer()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .try_init();
}

/// An in-memory `kmrs.sqlite` with the kmrs migrations applied, for tests.
#[cfg(any(test, feature = "test-support"))]
pub fn test_kmrs_db() -> Database {
    let kmrs_db = Database::open_in_memory(false).unwrap();
    kmrs_db::Migrator::new(
        &kmrs_db::kmrs_migrations(),
        kmrs_db::Placeholders::default(),
    )
    .migrate(&kmrs_db.rw().unwrap())
    .unwrap();
    kmrs_db
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_app_state(
    config: ServerConfig,
    db: Database,
    tasks_db: Database,
    kmrs_db: Database,
) -> (AppState, tokio::sync::watch::Receiver<bool>) {
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let sessions = SessionStore::new(config.session_timeout);
    let state = AppState {
        config: Arc::new(config.clone()),
        db: db.clone(),
        // In-memory task pools share the main database so background writes are visible to assertions.
        task_db: db.clone(),
        tasks_db: tasks_db.clone(),
        kmrs_db: kmrs_db.clone(),
        sessions: sessions.clone(),
        user_auth: Arc::new(crate::auth::UserAuthentication::new(db.clone(), sessions)),
        settings: Arc::new(SettingsProvider::load(db.clone())),
        tsid: Arc::new(TsidFactory::new_random_node()),
        events: crate::events::event_bus(),
        task_emitter: Arc::new(crate::TaskEmitter::new(
            db,
            tasks_db,
            Arc::new(tokio::sync::Notify::new()),
        )),
        search_index: test_search_index(),
        tracker: Arc::new(crate::tracker::TrackerServices::empty(kmrs_db.clone())),
        kepub: crate::kepub::KepubConverter::new(tempfile::tempdir().unwrap().keep()),
        kobo_proxy: crate::kobo_proxy::KoboProxy::new(),
        shutdown_tx,
        api_key_activity_throttle: Arc::new(crate::auth::ApiKeyActivityThrottle::new()),
        latest_update: Default::default(),
    };
    (state, shutdown_rx)
}

/// Re-points a test state at a fresh temp config dir with the given thumbnail storage.
#[cfg(any(test, feature = "test-support"))]
pub fn test_state_with_thumbnail_storage(
    state: AppState,
    storage: crate::config::ThumbnailStorage,
) -> AppState {
    let config_dir = tempfile::tempdir().unwrap().keep();
    let config = Arc::new(crate::config::ServerConfig {
        config_dir,
        thumbnail_storage: storage,
        ..(*state.config).clone()
    });
    AppState { config, ..state }
}

/// A test state with `[libraries] allow-file-deletion = false`.
#[cfg(any(test, feature = "test-support"))]
pub fn test_state_without_file_deletion(state: AppState) -> AppState {
    let config = Arc::new(crate::config::ServerConfig {
        allow_file_deletion: false,
        ..(*state.config).clone()
    });
    AppState { config, ..state }
}

impl AppState {
    /// A clone of the state whose `db` points at the dedicated task pools.
    /// Background task execution (scan / analyze / hash / convert / maintenance)
    /// runs against this context, so its reads and writes never share pool slots
    /// with HTTP/API requests. The task emitter is re-pointed at the task pools
    /// as well — its follow-up candidate queries (e.g. `analyze_unknown_and_outdated_books`,
    /// `hash_books_without_hash`) are the heaviest scan-time reads. The task queue
    /// (`tasks_db`), event bus and settings are shared unchanged.
    pub fn task_context(&self) -> Self {
        Self {
            db: self.task_db.clone(),
            task_emitter: Arc::new(self.task_emitter.with_db(self.task_db.clone())),
            ..self.clone()
        }
    }
}
