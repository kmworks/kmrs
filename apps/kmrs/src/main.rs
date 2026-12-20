// windows subsystem in release: no console window is ever created and the server
// surfaces through the tray icon (src/tray.rs); debug builds keep the console so
// `cargo run` retains log output
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod desktop;
#[cfg(target_os = "windows")]
mod tray;
#[cfg(target_os = "macos")]
#[path = "tray_macos.rs"]
mod tray;

use anyhow::Context;
use clap::Parser;
use kmrs_api::{build_router, webhook};
use kmrs_db::pool::Database;
use kmrs_db::Migrator;
use kmrs_service::state::AppState;
use kmrs_service::{auth, config, events, logging, search_index, settings, thumbnails};
use std::sync::Arc;

/// C libraries allocate through glibc malloc only in builds without the profiling
/// feature (profiling overrides the allocator process-wide). glibc's per-thread
/// arenas (8×cores by default) only ever return the heap top to the OS: transient
/// allocations during scans and queries linger as touched-but-free pages scattered
/// across dozens of heaps. Two arenas bound that retention; MALLOC_ARENA_MAX remains
/// the override channel.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn cap_glibc_arenas() {
    if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
        unsafe { libc::mallopt(libc::M_ARENA_MAX, 2) };
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn cap_glibc_arenas() {}

#[cfg(not(target_os = "macos"))]
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let result = run().await;
    #[cfg(target_os = "windows")]
    if let Err(e) = &result {
        tray::show_startup_error(e);
    }
    result
}

// AppKit owns the main thread in a GUI session (src/tray_macos.rs), so the runtime
// is driven from whichever thread run_app hands the server to
#[cfg(target_os = "macos")]
fn main() -> anyhow::Result<()> {
    if tray::hand_off_to_login_item() {
        return Ok(());
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        // a failed runtime build is a startup error too: under the login item
        // it must not relaunch into the same resource exhaustion every 30s
        Err(e) => {
            let error = anyhow::Error::new(e).context("build the async runtime");
            tray::show_startup_error(&error);
            if tray::startup_failure_exits_cleanly() {
                std::process::exit(0);
            }
            return Err(error);
        }
    };
    // under the login item a panic before the listener is up is a startup error
    // like any other; elsewhere, and once serving, it keeps unwinding so the
    // process exits as crashed
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tray::run_app(move || runtime.block_on(run()))
    }));
    let result = match outcome {
        Ok(result) => result,
        Err(panic) if tray::startup_failure_exits_cleanly() => Err(anyhow::anyhow!(
            "unexpected error: {}",
            panic_message(panic.as_ref())
        )),
        Err(panic) => std::panic::resume_unwind(panic),
    };
    if let Err(e) = &result {
        // a failure after serving is a crash for launchd to restart: a modal
        // alert would hold the process down until someone dismisses it
        if !tray::serving() && !tray::duplicate_of_running_server(e) {
            tray::show_startup_error(e);
        }
        // after the modal alert returns, so the process stays up while it shows
        if tray::startup_failure_exits_cleanly() {
            std::process::exit(0);
        }
    }
    result
}

#[cfg(target_os = "macos")]
fn panic_message(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("the server panicked")
}

async fn run() -> anyhow::Result<()> {
    cap_glibc_arenas();
    // before Cli::parse, so --help/--version and parse errors print to the
    // invoking terminal despite the windows subsystem
    #[cfg(target_os = "windows")]
    tray::attach_parent_console();
    let cli = config::Cli::parse();
    // Start time must be recorded now, not lazily on the first metrics request,
    // or process.uptime starts counting from that request.
    kmrs_service::metrics::process_start();
    let logs_dir = config::config_dir(&cli).join("logs");
    let logging = logging::init(&logs_dir);

    #[cfg(all(feature = "profiling", unix))]
    kmrs_api::profiling::spawn_heap_dump_listener();

    let config = config::ServerConfig::load(&cli)?;
    logging.apply_config_level(config.log_level.as_deref());
    std::fs::create_dir_all(&config.config_dir).context("create config dir")?;

    // Sort locale must be set before any collator is constructed (lazily on the
    // first connection collation registration); later calls are ignored.
    kmrs_core::sort_locale::set_sort_locale(config.sort_locale.clone());

    // opening the main database creates the file, so its absence beforehand marks
    // the very first start
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let first_run = !config.database.file.exists();
    let db = Database::open(&config.database).context("open main database")?;
    // Dedicated pools over the same file for background task execution; task
    // reads/writes never share pool slots with HTTP/API requests. The task side,
    // tasks queue and kmrs database are low-concurrency auxiliary pools.
    let task_db =
        Database::open(&config.database.aux_pools()).context("open task database pools")?;
    let tasks_db = Database::open(&config.tasks_db.aux_pools()).context("open tasks database")?;
    let kmrs_db = Database::open(&config.kmrs_db.aux_pools()).context("open kmrs database")?;
    // Spring Session JDBC store: like the Java datasource and its Flyway
    // initializer, only exists when komga.jdbc-session-enabled=true, and
    // sessions are then persisted in sessions.sqlite (same row layout as Java).
    let sessions_db = if config.jdbc_session_enabled {
        let sessions_db =
            Database::open(&config.sessions_db.aux_pools()).context("open sessions database")?;
        Migrator::new(
            &kmrs_db::sessions_migrations(),
            config.migration_placeholders.clone(),
        )
        .migrate(&*sessions_db.rw()?)
        .context("sessions db migration")?;
        Some(sessions_db)
    } else {
        None
    };

    {
        let migrations = kmrs_db::main_migrations();
        let applied = Migrator::new(&migrations, config.migration_placeholders.clone())
            .migrate(&*db.rw()?)
            .context("main db migration")?;
        if applied > 0 {
            tracing::info!("applied {applied} main db migrations");
        }
        let tasks_migrations = kmrs_db::tasks_migrations();
        Migrator::new(&tasks_migrations, config.migration_placeholders.clone())
            .migrate(&*tasks_db.rw()?)
            .context("tasks db migration")?;
        let kmrs_migrations = kmrs_db::kmrs_migrations();
        Migrator::new(&kmrs_migrations, config.migration_placeholders.clone())
            .migrate(&*kmrs_db.rw()?)
            .context("kmrs db migration")?;
    }

    let task_notify: kmrs_service::TaskNotify = std::sync::Arc::new(tokio::sync::Notify::new());
    let search_rebuild = match kmrs_search::decide_startup(&config.lucene_dir) {
        kmrs_search::StartupDecision::Ready => false,
        kmrs_search::StartupDecision::Rebuild { wipe } => {
            if wipe {
                tracing::info!(
                    "wiping outdated search index at {}",
                    config.lucene_dir.display()
                );
                kmrs_search::wipe_index_dir(&config.lucene_dir).context("wipe search index")?;
            }
            true
        }
    };
    let search_index =
        Arc::new(kmrs_search::SearchIndex::open(&config.lucene_dir).context("open search index")?);
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let sessions = match sessions_db {
        Some(db) => auth::SessionStore::jdbc(db, config.session_timeout),
        None => auth::SessionStore::new(config.session_timeout),
    };
    let state = AppState {
        sessions: sessions.clone(),
        user_auth: Arc::new(auth::UserAuthentication::new(db.clone(), sessions)),
        settings: Arc::new(settings::SettingsProvider::load(db.clone())),
        tsid: Arc::new(kmrs_core::tsid::TsidFactory::new_random_node()),
        events: events::event_bus(),
        task_emitter: Arc::new(kmrs_service::TaskEmitter::new(
            db.clone(),
            tasks_db.clone(),
            task_notify.clone(),
        )),
        search_index: search_index.clone(),
        tracker: Arc::new(kmrs_service::tracker::TrackerServices::from_db(
            kmrs_db.clone(),
        )),
        kepub: kmrs_service::kepub::KepubConverter::new(kmrs_service::kepub::default_tmp_dir()),
        kobo_proxy: kmrs_service::kobo_proxy::KoboProxy::new(),
        shutdown_tx,
        api_key_activity_throttle: Arc::new(auth::ApiKeyActivityThrottle::new()),
        latest_update: kmrs_service::update_check::LatestUpdate::default(),
        db,
        task_db,
        tasks_db,
        kmrs_db,
        config: Arc::new(config.clone()),
    };

    // the task processor outlives the HTTP server and is joined after the graceful
    // shutdown signal, so claimed tasks finish instead of being dropped mid-run
    let (processor_shutdown_tx, processor_shutdown_rx) = tokio::sync::watch::channel(false);
    let processor = kmrs_service::processor::TaskProcessor::start_with_shutdown(
        state.clone(),
        task_notify,
        processor_shutdown_rx,
    );
    kmrs_service::scheduler::ScanScheduler::start(state.clone());
    let update_check = kmrs_service::update_check::start(state.clone());
    kmrs_service::maintenance::MaintenanceScheduler::start_auth_activity_cleanup(state.clone());
    kmrs_service::maintenance::MaintenanceScheduler::start_history_cleanup(state.clone());
    if config.jdbc_session_enabled {
        kmrs_service::maintenance::MaintenanceScheduler::start_session_cleanup(state.clone());
    }
    // Thumbnail file storage: migrate existing blobs to files in the background. The
    // orphan sweep starts only after the migration — freshly written files are
    // referenced once their row is updated, and a concurrent sweep would delete them.
    let thumbnail_migration = if config.thumbnail_storage == config::ThumbnailStorage::File {
        let state = state.clone();
        Some(tokio::task::spawn_blocking(move || {
            thumbnails::migrate_blobs_to_files(&state)
        }))
    } else {
        None
    };
    let sweep_state = state.clone();
    tokio::spawn(async move {
        if let Some(migration) = thumbnail_migration {
            if let Err(e) = migration.await {
                tracing::error!("thumbnail file-storage migration task failed: {e}");
            }
        }
        kmrs_service::maintenance::MaintenanceScheduler::start_thumbnail_sweep(sweep_state);
    });
    kmrs_service::komf::KomfProvisioner::start(state.clone());
    search_index::check_on_startup(&state, search_rebuild);
    search_index::consume_events(state.clone(), state.events.tap());
    webhook::consume_events(state.clone());
    kmrs_service::reading_stats::consume_events(state.clone(), state.events.tap());
    kmrs_service::tracker_sync::consume_events(state.clone(), state.events.tap());

    let app = build_router(state.clone());

    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], config.port));
    tracing::info!("kmrs listening on {addr}");
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("bind {addr}"))?;
    #[cfg(target_os = "macos")]
    tray::mark_serving();
    // startup output had its chance to reach an invoking terminal; serving must
    // not die with a terminal the user closes later
    #[cfg(target_os = "windows")]
    {
        tray::detach_console();
    }
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let desktop_update = desktop::update_handle();
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    desktop::follow_update_check(
        desktop_update.clone(),
        state.latest_update.subscribe_found(),
    );
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let tray = tray::start(
        state.config.port,
        tray::TrayPaths {
            config_dir: state.config.config_dir.clone(),
            logs_dir,
        },
        state.shutdown_tx.clone(),
        desktop_update,
    );
    // the initial admin claim happens in the web UI; only in an interactive
    // session (tray present) is there a desktop to show it on
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    if first_run && tray.is_some() {
        tray::open_in_browser(state.config.port);
    }
    let serve_result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal(shutdown_rx, state.shutdown_tx.clone()))
    .await;
    // the tray stands for a serving server: it goes as soon as serving ends, on
    // the error path too, not after the task drain below
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    if let Some(tray) = tray {
        tray.stop();
    }
    serve_result?;

    update_check.abort();
    // stop the supervisor between drains, then give the claimed tasks a bounded grace
    // period before aborting (a hung task must not prevent the process from exiting)
    drop(processor_shutdown_tx);
    if tokio::time::timeout(std::time::Duration::from_secs(30), processor)
        .await
        .is_err()
    {
        tracing::warn!("task processor did not finish within 30s, aborting");
    }
    drop(update_check);
    drop(state);
    Ok(())
}

async fn shutdown_signal(
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
) {
    // SIGTERM is how the system asks the server to stop: `docker stop` (where kmrs
    // runs as PID 1, so an unhandled SIGTERM is ignored and Docker kills it after
    // its timeout), systemd, and launchd at logout or when Open at Login is
    // turned off while the login item runs the server
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(e) => {
                tracing::warn!("SIGTERM handler unavailable: {e}");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {},
        _ = terminate => {},
        _ = shutdown_rx.changed() => {},
    }
    tracing::info!("shutting down");
    // graceful shutdown waits for every open connection; SSE streams only end
    // when told to, so a signal-initiated shutdown must reach them as well
    shutdown_tx.send_replace(true);
}
