//! HTTP server start-up: database, port selection, routes, shutdown.

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Request};
use axum::http::header::CACHE_CONTROL;
use axum::http::HeaderValue;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use axum::Router;
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::state::{exe_dir, random_bytes, to_hex, AppState, Shared};
use crate::{agent, api, assets, db, files, mdns};

pub const MAIN_PORT: u16 = 80;
pub const FALLBACK_PORT: u16 = 7777;

/// Open connections (a long upload, a paused video) get this much time to
/// finish after a stop request.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

fn router(state: Shared) -> Router {
    Router::new()
        .route("/", get(assets::index))
        .route("/assets/{name}", get(assets::asset))
        .route("/f/{*path}", get(files::serve))
        .route("/api/state", get(api::state))
        .route("/api/setup", post(api::setup))
        .route("/api/login", post(api::login))
        .route("/api/logout", post(api::logout))
        .route("/api/list", get(api::list))
        .route("/api/search", get(api::search))
        .route("/api/mkdir", post(api::mkdir))
        .route("/api/rename", post(api::rename))
        .route("/api/move", post(api::move_items))
        .route("/api/delete", post(api::delete_items))
        .route("/api/meta", post(api::set_meta))
        .route("/api/private", post(api::set_private))
        .route("/api/probe", get(api::probe))
        .route("/api/link", get(api::link))
        .route(
            "/api/upload",
            put(files::upload)
                .layer(DefaultBodyLimit::disable())
                .layer(middleware::from_fn_with_state(state.clone(), files::watch_upload)),
        )
        .route("/api/upload-failed", post(files::upload_failed))
        .route("/api/listen", get(api::listen_get).post(api::listen_set))
        .route("/api/tree", post(api::tree))
        .route("/api/view", post(api::view_set))
        .route("/api/admin/users", get(api::users_list).post(api::user_create))
        .route("/api/admin/users/{id}", post(api::user_update).delete(api::user_delete))
        .route("/api/admin/settings", get(api::settings_get).post(api::settings_set))
        .route("/api/admin/mailbox", post(crate::mailbox::settings_set))
        .route("/api/admin/mailbox/check", post(crate::mailbox::check))
        .route("/api/admin/log", get(api::log_list))
        .route("/api/admin/agent-keys", get(agent::keys_list).post(agent::key_create))
        .route("/api/admin/agent-keys/{id}", delete(agent::key_delete))
        .route("/api/agent/help", get(agent::help))
        .route("/api/agent/whoami", get(agent::whoami))
        .route("/api/agent/list", get(agent::list))
        .route("/api/agent/search", get(agent::search))
        .route("/api/agent/mkdir", post(agent::mkdir))
        .route("/api/agent/upload", put(agent::upload).layer(DefaultBodyLimit::disable()))
        .route("/api/agent/download", get(agent::download))
        .route("/api/agent/describe", post(agent::describe))
        .fallback(api::not_found)
        .layer(middleware::from_fn(no_store_for_api))
        .layer(middleware::from_fn_with_state(state.clone(), crate::index::watch))
        .with_state(state)
}

/// API answers are never cached by the browser.
async fn no_store_for_api(request: Request, next: Next) -> Response {
    let is_api = request.uri().path().starts_with("/api/");
    let mut response = next.run(request).await;
    if is_api {
        response.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// Takes port 80, or 7777 when 80 is busy.
async fn bind(ip: IpAddr) -> Result<(TcpListener, u16), String> {
    match TcpListener::bind(SocketAddr::new(ip, MAIN_PORT)).await {
        Ok(listener) => Ok((listener, MAIN_PORT)),
        Err(e) => {
            crate::log_warn!("port {MAIN_PORT} is not available ({e}), using port {FALLBACK_PORT} instead");
            TcpListener::bind(SocketAddr::new(ip, FALLBACK_PORT))
                .await
                .map(|listener| (listener, FALLBACK_PORT))
                .map_err(|e| format!("port {FALLBACK_PORT} is not available either: {e}"))
        }
    }
}

fn build_state() -> Result<Shared, String> {
    let db_path = exe_dir().join("fserver.db");
    let conn = db::open(&db_path).map_err(|e| format!("cannot open {}: {e}", db_path.display()))?;
    let read = |key: &str| db::get_setting(&conn, key).map_err(|e| format!("database: {e}"));

    let secret = match read("secret")? {
        Some(hex) => hex.into_bytes(),
        None => {
            let hex = to_hex(&random_bytes(32));
            db::set_setting(&conn, "secret", &hex).map_err(|e| format!("database: {e}"))?;
            hex.into_bytes()
        }
    };
    let setup_done = read("admin_hash")?.is_some();
    let root = read("root_dir")?.map(PathBuf::from);
    match &root {
        Some(root) => {
            if let Err(e) = std::fs::create_dir_all(root.join(files::DEFAULT_DIR)) {
                crate::log_warn!("storage folder {} is not available now: {e}", root.display());
            } else {
                crate::log_info!("storage folder: {}", root.display());
            }
        }
        None => crate::log_info!("first run: open the page in a browser to finish the setup"),
    }
    Ok(Arc::new(AppState::new(conn, root, secret, setup_done)))
}

/// Runs the server until `stop` completes. `on_ready` is called with the
/// port once the server accepts connections.
pub async fn serve<F>(stop: F, on_ready: impl FnOnce(u16)) -> Result<(), String>
where
    F: Future<Output = ()>,
{
    crate::log_info!("fserver {} starting", env!("CARGO_PKG_VERSION"));
    let state = build_state()?;

    // FSERVER_BIND and FSERVER_MDNS exist for development runs only:
    // `FSERVER_BIND=127.0.0.1` keeps the server off the network.
    let custom_ip = std::env::var("FSERVER_BIND").ok().and_then(|v| v.parse::<IpAddr>().ok());
    let ip = custom_ip.unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let (listener, port) = bind(ip).await?;
    state.port.store(port, Ordering::Relaxed);
    crate::log_info!("listening on {ip}:{port}");
    crate::mailbox::start(state.clone());
    crate::index::start(state.clone());

    let app = router(state.clone());
    let (stop_tx, stop_rx) = watch::channel(false);
    let mut tasks = Vec::new();
    let mut listeners = vec![listener];
    if custom_ip.is_none() {
        // IPv6 is optional: the same port on the IPv6 wildcard address.
        match TcpListener::bind(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port)).await {
            Ok(listener) => listeners.push(listener),
            Err(e) => crate::log_info!("IPv6 listener is not available: {e}"),
        }
    }
    for listener in listeners {
        let app = app.clone();
        let mut stop_rx = stop_rx.clone();
        tasks.push(tokio::spawn(async move {
            let result = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
                .with_graceful_shutdown(async move {
                    let _ = stop_rx.wait_for(|stopped| *stopped).await;
                })
                .await;
            if let Err(e) = result {
                crate::log_error!("server: {e}");
            }
        }));
    }

    // The action journal keeps three years: clean it at start and once a day.
    {
        let state = state.clone();
        let mut stop_rx = stop_rx.clone();
        tasks.push(tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(24 * 3600));
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = stop_rx.wait_for(|stopped| *stopped) => break,
                }
                match db::prune_log(&state.db()) {
                    Ok(0) => {}
                    Ok(removed) => crate::log_info!("journal: {removed} entries older than {} days removed", db::LOG_KEEP_DAYS),
                    Err(e) => crate::log_error!("journal clean-up: {e}"),
                }
            }
        }));
    }

    if std::env::var("FSERVER_MDNS").as_deref() != Ok("0") {
        let name = db::get_setting(&state.db(), "mdns_name")
            .ok()
            .flatten()
            .unwrap_or_else(|| mdns::DEFAULT_NAME.to_string());
        let started = tokio::task::spawn_blocking(move || mdns::Mdns::start(&name, port)).await;
        if let Ok(started) = started {
            *state.mdns.lock().unwrap_or_else(|e| e.into_inner()) = started;
        }
    }

    on_ready(port);
    stop.await;

    crate::log_info!("stopping");
    let _ = stop_tx.send(true);
    let mdns_state = state.clone();
    let _ = tokio::task::spawn_blocking(move || {
        mdns_state.mdns.lock().unwrap_or_else(|e| e.into_inner()).stop();
    })
    .await;
    let all = async {
        for task in tasks {
            let _ = task.await;
        }
    };
    let _ = tokio::time::timeout(SHUTDOWN_GRACE, all).await;
    crate::log_info!("stopped");
    Ok(())
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the async runtime: {e}"))
}

/// Blocking entry point shared by the console mode and the service.
pub fn run_blocking<F>(stop: F, on_ready: impl FnOnce(u16)) -> Result<(), String>
where
    F: Future<Output = ()>,
{
    let runtime = runtime()?;
    let result = runtime.block_on(serve(stop, on_ready));
    // Do not wait for stuck connections or blocking file operations.
    runtime.shutdown_timeout(Duration::from_secs(2));
    result
}

/// `fserver run`: the server in a console window, stopped with Ctrl+C.
pub fn run_console() -> i32 {
    let stop = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let ready = |port: u16| {
        let suffix = if port == MAIN_PORT { String::new() } else { format!(":{port}") };
        println!("{}", crate::service::text_running(&suffix));
    };
    match run_blocking(stop, ready) {
        Ok(()) => 0,
        Err(e) => {
            crate::log_error!("{e}");
            1
        }
    }
}
