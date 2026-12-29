use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderName, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::Response,
    Router,
};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use clap::{Parser, ValueEnum};
use dav_server::{fakels::FakeLs, localfs::LocalFs, memls::MemLs, DavHandler};
use std::{net::SocketAddr, path::PathBuf, sync::Arc};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;

const HEADER_DAV: HeaderName = HeaderName::from_static("dav");
const HEADER_MS_AUTHOR_VIA: HeaderName = HeaderName::from_static("ms-author-via");

#[derive(Copy, Clone, Debug, ValueEnum)]
enum LockMode {
    /// Full in-memory RFC 4918 locking (recommended for iOS Files, Windows Explorer, Linux davfs2)
    Mem,
    /// Stateless fake locking (~0 RAM, basic compatibility for macOS/Windows)
    Fake,
}

#[derive(Parser, Debug)]
#[command(name = "pi-dav", version, about = "Minimal low-RAM WebDAV server for Raspberry Pi / DietPi")]
struct Args {
    /// Directory on disk to serve over WebDAV (e.g. /mnt/hdd/vault)
    #[arg(long, env = "DAV_ROOT")]
    root: PathBuf,

    /// Address to bind to
    #[arg(long, env = "DAV_BIND", default_value = "0.0.0.0")]
    bind: String,

    /// TCP port to listen on
    #[arg(long, env = "DAV_PORT", default_value_t = 8080)]
    port: u16,

    /// Username for HTTP Basic Authentication
    #[arg(long, env = "DAV_USER")]
    user: String,

    /// Password for HTTP Basic Authentication
    #[arg(long, env = "DAV_PASS")]
    pass: String,

    /// Tokio worker threads (keep low on 512 MB RAM devices)
    #[arg(long, env = "DAV_WORKERS", default_value_t = 2)]
    workers: usize,

    /// WebDAV lock system implementation
    #[arg(long, env = "DAV_LOCK_SYSTEM", value_enum, default_value_t = LockMode::Mem)]
    lock_system: LockMode,

    /// Optional URL path prefix to strip (e.g. /webdav)
    #[arg(long, env = "DAV_PREFIX", default_value = "")]
    prefix: String,

    /// Read buffer size in bytes for file streaming (default: 64 KiB)
    #[arg(long, env = "DAV_READ_BUF_SIZE", default_value_t = 65_536)]
    read_buf_size: usize,

    /// Enable basic HTML directory index for GET on folders in a browser
    #[arg(long, env = "DAV_AUTOINDEX", default_value_t = false)]
    autoindex: bool,
}

#[derive(Clone)]
struct AppState {
    dav: DavHandler,
    expected_auth: Arc<Vec<u8>>,
}

fn main() {
    let args = Args::parse();

    if !args.root.is_dir() {
        eprintln!(
            "Error: DAV_ROOT '{}' does not exist or is not a directory.",
            args.root.display()
        );
        std::process::exit(1);
    }

    if args.user.is_empty() || args.pass.is_empty() {
        eprintln!("Error: DAV_USER and DAV_PASS must be non-empty.");
        std::process::exit(1);
    }

    let worker_threads = args.workers.clamp(1, 8);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");

    runtime.block_on(async move {
        if let Err(err) = run(args, worker_threads).await {
            eprintln!("Server error: {err}");
            std::process::exit(1);
        }
    });
}

async fn run(args: Args, worker_threads: usize) -> Result<(), Box<dyn std::error::Error>> {
    let mut builder = DavHandler::builder()
        .filesystem(LocalFs::new(&args.root, false, false, false))
        .autoindex(args.autoindex)
        .read_buf_size(args.read_buf_size);

    match args.lock_system {
        LockMode::Mem => {
            builder = builder.locksystem(MemLs::new());
        }
        LockMode::Fake => {
            builder = builder.locksystem(FakeLs::new());
        }
    }

    let prefix = args.prefix.trim_end_matches('/');
    if !prefix.is_empty() {
        builder = builder.strip_prefix(prefix);
    }

    let dav = builder.build_handler();

    let raw_creds = format!("{}:{}", args.user, args.pass);
    let expected_header = format!("Basic {}", BASE64.encode(raw_creds.as_bytes()));
    let state = AppState {
        dav,
        expected_auth: Arc::new(expected_header.into_bytes()),
    };

    let app = Router::new()
        .fallback(dav_endpoint)
        .layer(middleware::from_fn_with_state(state.clone(), basic_auth))
        .with_state(state);

    let addr: SocketAddr = format!("{}:{}", args.bind, args.port).parse()?;
    let listener = TcpListener::bind(addr).await?;

    eprintln!(
        "pi-dav listening on http://{addr} | root={} | workers={worker_threads} | lock={:?} | autoindex={}",
        args.root.display(),
        args.lock_system,
        args.autoindex
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    eprintln!("pi-dav shut down cleanly.");
    Ok(())
}

async fn basic_auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let provided = req
        .headers()
        .get(header::AUTHORIZATION)
        .map(|v| v.as_bytes());

    let authorized = match provided {
        Some(bytes) => bool::from(bytes.ct_eq(state.expected_auth.as_slice())),
        None => false,
    };

    if authorized {
        next.run(req).await
    } else {
        let mut resp = Response::new(Body::from("Unauthorized\n"));
        *resp.status_mut() = StatusCode::UNAUTHORIZED;
        resp.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Basic realm=\"pi-dav\", charset=\"UTF-8\""),
        );
        resp.headers_mut()
            .insert(HEADER_DAV, HeaderValue::from_static("1, 2"));
        resp.headers_mut()
            .insert(HEADER_MS_AUTHOR_VIA, HeaderValue::from_static("DAV"));
        resp
    }
}

async fn dav_endpoint(State(state): State<AppState>, req: Request) -> Response {
    let is_options = req.method() == Method::OPTIONS;
    let dav_resp = state.dav.handle(req).await;

    let (parts, body) = dav_resp.into_parts();
    let mut resp = Response::from_parts(parts, Body::new(body));

    // Client-compatibility headers for Windows Explorer, iOS Files, and Linux davfs2/GVFS
    if is_options {
        resp.headers_mut()
            .insert(HEADER_DAV, HeaderValue::from_static("1, 2"));
        resp.headers_mut()
            .insert(HEADER_MS_AUTHOR_VIA, HeaderValue::from_static("DAV"));
        resp.headers_mut().insert(
            header::ALLOW,
            HeaderValue::from_static(
                "OPTIONS, GET, HEAD, PUT, DELETE, MKCOL, COPY, MOVE, PROPFIND, PROPPATCH, LOCK, UNLOCK",
            ),
        );
        resp.headers_mut()
            .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    }

    resp
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
