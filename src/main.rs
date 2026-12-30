use axum::{
    body::Body,
    extract::{Path, Request, State},
    http::{header, HeaderName, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Router,
};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use clap::{Parser, ValueEnum};
use dav_server::{fakels::FakeLs, localfs::LocalFs, memls::MemLs, DavHandler};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path as StdPath, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::{
    fs::{self, File},
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{mpsc, RwLock},
};
use tokio_util::io::ReaderStream;

const HEADER_DAV: HeaderName = HeaderName::from_static("dav");
const HEADER_MS_AUTHOR_VIA: HeaderName = HeaderName::from_static("ms-author-via");
const DEFAULT_SOCK_PATH: &str = "/run/pi-dav.sock";
const TOKEN_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Copy, Clone, Debug, ValueEnum)]
enum LockMode {
    Mem,
    Fake,
}

#[derive(Parser, Debug)]
#[command(name = "pi-dav", version, about = "Minimal low-RAM WebDAV server for Raspberry Pi / DietPi")]
struct Args {
    #[arg(long, env = "DAV_ROOT")]
    root: PathBuf,

    #[arg(long, env = "DAV_BIND", default_value = "0.0.0.0")]
    bind: String,

    #[arg(long, env = "DAV_PORT", default_value_t = 8080)]
    port: u16,

    #[arg(long, env = "DAV_USER")]
    user: String,

    #[arg(long, env = "DAV_PASS")]
    pass: String,

    #[arg(long, env = "DAV_WORKERS", default_value_t = 2)]
    workers: usize,

    #[arg(long, env = "DAV_LOCK_SYSTEM", value_enum, default_value_t = LockMode::Mem)]
    lock_system: LockMode,

    #[arg(long, env = "DAV_PREFIX", default_value = "")]
    prefix: String,

    #[arg(long, env = "DAV_READ_BUF_SIZE", default_value_t = 65_536)]
    read_buf_size: usize,

    #[arg(long, env = "DAV_AUTOINDEX", default_value_t = false)]
    autoindex: bool,

    #[arg(long, env = "PI_DAV_SOCK", default_value = DEFAULT_SOCK_PATH)]
    sock: PathBuf,
}

#[derive(Clone, Debug)]
struct ShareEntry {
    path: PathBuf,
    is_dir: bool,
    is_drop: bool,
    expires_at: u64,
    remaining_downloads: Option<u32>, // None = unlimited until expiry
    count: u32,
}

#[derive(Clone)]
struct AppState {
    dav: DavHandler,
    dav_root_canon: Arc<PathBuf>,
    expected_auth: Arc<Vec<u8>>,
    shares: Arc<RwLock<HashMap<String, ShareEntry>>>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn gen_token() -> String {
    let mut bytes = [0u8; 6];
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes))
        .is_ok();
    if !filled {
        let seed = now_secs()
            .wrapping_mul(6364136223846793005)
            .wrapping_add(TOKEN_SEQ.fetch_add(1, Ordering::Relaxed));
        bytes = seed.to_le_bytes()[..6].try_into().unwrap();
    }
    bytes
        .iter()
        .map(|b| TOKEN_ALPHABET[(*b as usize) % TOKEN_ALPHABET.len()] as char)
        .collect()
}

fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("upload.bin");
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\' && *c != '"')
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "upload.bin".to_string()
    } else {
        cleaned
    }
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
    let root_canon = std::fs::canonicalize(&args.root)?;

    let mut builder = DavHandler::builder()
        .filesystem(LocalFs::new(&args.root, false, false, false))
        .autoindex(args.autoindex)
        .read_buf_size(args.read_buf_size);

    match args.lock_system {
        LockMode::Mem => builder = builder.locksystem(MemLs::new()),
        LockMode::Fake => builder = builder.locksystem(FakeLs::new()),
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
        dav_root_canon: Arc::new(root_canon),
        expected_auth: Arc::new(expected_header.into_bytes()),
        shares: Arc::new(RwLock::new(HashMap::new())),
    };

    // Start root-only local Unix control socket for pi-dav-ui Quick Share / Drop
    #[cfg(unix)]
    {
        let sock_state = state.clone();
        let sock_path = args.sock.clone();
        tokio::spawn(async move {
            if let Err(e) = run_control_socket(sock_path, sock_state).await {
                eprintln!("Control socket error: {e}");
            }
        });
    }

    // Authenticated WebDAV fallback router
    let dav_router = Router::new()
        .fallback(dav_endpoint)
        .layer(middleware::from_fn_with_state(state.clone(), basic_auth))
        .with_state(state.clone());

    // Public unauthenticated temporary token routes (/s/{token}, /u/{token})
    let app = Router::new()
        .route("/s/{token}", get(share_download))
        .route("/u/{token}", get(drop_page))
        .route("/u/{token}/upload", post(drop_upload))
        .fallback_service(dav_router)
        .with_state(state);

    let addr: SocketAddr = format!("{}:{}", args.bind, args.port).parse()?;
    let listener = TcpListener::bind(addr).await?;

    eprintln!(
        "pi-dav listening on http://{addr} | root={} | workers={worker_threads} | sock={}",
        args.root.display(),
        args.sock.display()
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    #[cfg(unix)]
    let _ = std::fs::remove_file(&args.sock);

    eprintln!("pi-dav shut down cleanly.");
    Ok(())
}

// ---------- HTTP Basic Auth & WebDAV ----------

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

// ---------- Quick Share: GET /s/{token} ----------

async fn share_download(
    State(state): State<AppState>,
    Path(token): Path<String>,
) -> Response {
    let entry = {
        let mut map = state.shares.write().await;
        let now = now_secs();
        map.retain(|_, v| v.expires_at > now);

        let Some(e) = map.get_mut(&token) else {
            return (StatusCode::NOT_FOUND, "Share link not found or expired.\n").into_response();
        };
        if e.is_drop {
            return (StatusCode::BAD_REQUEST, "Token is for upload drop.\n").into_response();
        }
        if let Some(rem) = e.remaining_downloads {
            if rem == 0 {
                map.remove(&token);
                return (StatusCode::GONE, "Download limit reached.\n").into_response();
            }
            e.remaining_downloads = Some(rem - 1);
        }
        e.count += 1;
        let cloned = e.clone();
        if cloned.remaining_downloads == Some(0) {
            map.remove(&token);
        }
        cloned
    };

    if entry.is_dir {
        let dir_name = entry
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("folder");
        let zip_name = format!("{}.zip", sanitize_filename(dir_name));
        let root_dir = entry.path.clone();

        let (tx, rx) = mpsc::channel::<Result<Vec<u8>, std::io::Error>>(4);
        tokio::spawn(async move {
            if let Err(err) = stream_store_zip(root_dir, tx.clone()).await {
                let _ = tx.send(Err(err)).await;
            }
        });

        let body = Body::from_stream(tokio_stream_from_rx(rx));
        let mut resp = Response::new(body);
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/zip"),
        );
        if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{zip_name}\"")) {
            resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
        }
        resp
    } else {
        let file = match File::open(&entry.path).await {
            Ok(f) => f,
            Err(_) => return (StatusCode::NOT_FOUND, "File no longer available.\n").into_response(),
        };
        let fname = entry
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .map(sanitize_filename)
            .unwrap_or_else(|| "download.bin".into());
        let meta = file.metadata().await.ok();
        let stream = ReaderStream::with_capacity(file, 65_536);
        let mut resp = Response::new(Body::from_stream(stream));
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{fname}\"")) {
            resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
        }
        if let Some(m) = meta {
            if let Ok(len) = HeaderValue::from_str(&m.len().to_string()) {
                resp.headers_mut().insert(header::CONTENT_LENGTH, len);
            }
        }
        resp
    }
}

// ---------- Reverse Quick Drop: GET /u/{token} & POST /u/{token}/upload ----------

async fn drop_page(State(state): State<AppState>, Path(token): Path<String>) -> Response {
    let entry = {
        let mut map = state.shares.write().await;
        let now = now_secs();
        map.retain(|_, v| v.expires_at > now);
        map.get(&token).filter(|e| e.is_drop).cloned()
    };

    let Some(entry) = entry else {
        return (StatusCode::NOT_FOUND, "Upload link not found or expired.\n").into_response();
    };

    let folder = entry
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("folder")
        .replace('<', "&lt;")
        .replace('>', "&gt;");

    let html = format!(
        r#"<!doctype html><html><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>pi-dav Quick Drop</title>
<style>
body{{margin:0;background:#000;color:#fff;font-family:-apple-system,BlinkMacSystemFont,sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh;padding:20px;box-sizing:border-box}}
.card{{width:100%;max-width:380px;background:#1c1c1e;border:1px solid rgba(255,255,255,.1);border-radius:16px;padding:22px;text-align:center}}
h1{{font-size:18px;margin:0 0 6px}}p{{font-size:13px;color:#98989d;margin:0 0 18px}}
input{{display:block;width:100%;margin-bottom:14px;color:#fff;font-size:14px}}
button{{width:100%;height:46px;border:none;border-radius:12px;background:#0a84ff;color:#fff;font-size:15px;font-weight:600}}
#st{{margin-top:12px;font-size:13px;color:#30d158}}
</style></head><body><div class="card">
<h1>Send to {folder}/</h1>
<p>Select one or more files to upload directly to your Pi.</p>
<input id="f" type="file" multiple>
<button id="b">Upload</button><div id="st"></div>
<script>
document.getElementById('b').onclick=async()=>{{
  const files=document.getElementById('f').files;
  const st=document.getElementById('st');
  if(!files.length){{st.textContent='Pick a file first.';return;}}
  for(const f of files){{
    st.textContent='Uploading '+f.name+'...';
    const r=await fetch('/u/{token}/upload',{{method:'POST',headers:{{'X-Filename':encodeURIComponent(f.name)}},body:f}});
    if(!r.ok){{st.style.color='#ff453a';st.textContent='Failed: '+await r.text();return;}}
  }}
  st.style.color='#30d158';st.textContent='Uploaded '+files.length+' file(s)!';
}};
</script></div></body></html>"#
    );

    Html(html).into_response()
}

async fn drop_upload(
    State(state): State<AppState>,
    Path(token): Path<String>,
    req: Request,
) -> Response {
    let dir_path = {
        let mut map = state.shares.write().await;
        let now = now_secs();
        map.retain(|_, v| v.expires_at > now);
        let Some(entry) = map.get_mut(&token).filter(|e| e.is_drop) else {
            return (StatusCode::NOT_FOUND, "Upload link expired.\n").into_response();
        };
        entry.count += 1;
        entry.path.clone()
    };

    let raw_name = req
        .headers()
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .map(percent_decode)
        .unwrap_or_else(|| format!("drop_{}.bin", now_secs()));
    let safe_name = sanitize_filename(&raw_name);
    let dest = dir_path.join(safe_name);

    // Ensure destination stays inside DAV_ROOT
    if let Ok(parent_canon) = std::fs::canonicalize(&dir_path) {
        if !parent_canon.starts_with(state.dav_root_canon.as_ref()) {
            return (StatusCode::FORBIDDEN, "Invalid target folder.\n").into_response();
        }
    } else {
        return (StatusCode::NOT_FOUND, "Target folder missing.\n").into_response();
    }

    let mut file = match File::create(&dest).await {
        Ok(f) => f,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("Write error: {e}\n")).into_response(),
    };

    let mut body = req.into_body().into_data_stream();
    while let Some(chunk) = futures_next(&mut body).await {
        match chunk {
            Ok(bytes) => {
                if let Err(e) = file.write_all(&bytes).await {
                    return (StatusCode::INTERNAL_SERVER_ERROR, format!("IO error: {e}\n")).into_response();
                }
            }
            Err(e) => return (StatusCode::BAD_REQUEST, format!("Stream error: {e}\n")).into_response(),
        }
    }
    let _ = file.flush().await;

    (StatusCode::OK, "Uploaded\n").into_response()
}

// Tiny helper using axum's body data stream without importing futures-util
async fn futures_next(
    stream: &mut axum::body::BodyDataStream,
) -> Option<Result<axum::body::Bytes, axum::Error>> {
    use futures_core::Stream;
    std::future::poll_fn(|cx| std::pin::Pin::new(&mut *stream).poll_next(cx)).await
}

fn tokio_stream_from_rx(
    rx: mpsc::Receiver<Result<Vec<u8>, std::io::Error>>,
) -> RxStream {
    RxStream { rx }
}

struct RxStream {
    rx: mpsc::Receiver<Result<Vec<u8>, std::io::Error>>,
}

impl futures_core::Stream for RxStream {
    type Item = Result<axum::body::Bytes, std::io::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        match self.rx.poll_recv(cx) {
            std::task::Poll::Ready(Some(Ok(v))) => {
                std::task::Poll::Ready(Some(Ok(axum::body::Bytes::from(v))))
            }
            std::task::Poll::Ready(Some(Err(e))) => std::task::Poll::Ready(Some(Err(e))),
            std::task::Poll::Ready(None) => std::task::Poll::Ready(None),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

// ---------- Zero-compression streaming ZIP (Store method) ----------

struct CentralEntry {
    name: Vec<u8>,
    crc32: u32,
    size: u32,
    offset: u32,
}

fn crc32_update(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if (c & 1) != 0 { (c >> 1) ^ 0xedb8_8320 } else { c >> 1 };
        }
    }
    !c
}

async fn collect_files(base: &StdPath, dir: &StdPath, out: &mut Vec<(String, PathBuf, u64)>) {
    let mut rd = match fs::read_dir(dir).await {
        Ok(r) => r,
        Err(_) => return,
    };
    while let Ok(Some(entry)) = rd.next_entry().await {
        let p = entry.path();
        if let Ok(meta) = entry.metadata().await {
            if meta.is_dir() {
                Box::pin(collect_files(base, &p, out)).await;
            } else if meta.is_file() {
                if let Ok(rel) = p.strip_prefix(base) {
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    out.push((rel_str, p, meta.len()));
                }
            }
        }
    }
}

async fn stream_store_zip(
    root_dir: PathBuf,
    tx: mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
) -> Result<(), std::io::Error> {
    let mut files = Vec::new();
    collect_files(&root_dir, &root_dir, &mut files).await;

    let mut central = Vec::with_capacity(files.len());
    let mut offset: u64 = 0;
    let mut buf = vec![0u8; 65_536];

    for (rel_name, path, len) in files {
        // Compute CRC32 in streaming pass
        let mut f = File::open(&path).await?;
        let mut crc = 0u32;
        loop {
            let n = f.read(&mut buf).await?;
            if n == 0 { break; }
            crc = crc32_update(crc, &buf[..n]);
        }
        let name_bytes = rel_name.into_bytes();
        let size32 = len.min(u32::MAX as u64) as u32;
        let off32 = offset.min(u32::MAX as u64) as u32;

        // Local file header (30 bytes + name)
        let mut hdr = Vec::with_capacity(30 + name_bytes.len());
        hdr.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        hdr.extend_from_slice(&20u16.to_le_bytes());
        hdr.extend_from_slice(&0u16.to_le_bytes());
        hdr.extend_from_slice(&0u16.to_le_bytes()); // method 0 = Store
        hdr.extend_from_slice(&0u16.to_le_bytes());
        hdr.extend_from_slice(&0u16.to_le_bytes());
        hdr.extend_from_slice(&crc.to_le_bytes());
        hdr.extend_from_slice(&size32.to_le_bytes());
        hdr.extend_from_slice(&size32.to_le_bytes());
        hdr.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        hdr.extend_from_slice(&0u16.to_le_bytes());
        hdr.extend_from_slice(&name_bytes);
        offset += hdr.len() as u64;
        if tx.send(Ok(hdr)).await.is_err() { return Ok(()); }

        // File bytes
        let mut f = File::open(&path).await?;
        loop {
            let n = f.read(&mut buf).await?;
            if n == 0 { break; }
            offset += n as u64;
            if tx.send(Ok(buf[..n].to_vec())).await.is_err() { return Ok(()); }
        }

        central.push(CentralEntry { name: name_bytes, crc32: crc, size: size32, offset: off32 });
    }

    let cd_start = offset;
    let mut cd_buf = Vec::new();
    for e in &central {
        cd_buf.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd_buf.extend_from_slice(&20u16.to_le_bytes());
        cd_buf.extend_from_slice(&20u16.to_le_bytes());
        cd_buf.extend_from_slice(&0u16.to_le_bytes());
        cd_buf.extend_from_slice(&0u16.to_le_bytes());
        cd_buf.extend_from_slice(&0u16.to_le_bytes());
        cd_buf.extend_from_slice(&0u16.to_le_bytes());
        cd_buf.extend_from_slice(&e.crc32.to_le_bytes());
        cd_buf.extend_from_slice(&e.size.to_le_bytes());
        cd_buf.extend_from_slice(&e.size.to_le_bytes());
        cd_buf.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
        cd_buf.extend_from_slice(&0u16.to_le_bytes());
        cd_buf.extend_from_slice(&0u16.to_le_bytes());
        cd_buf.extend_from_slice(&0u16.to_le_bytes());
        cd_buf.extend_from_slice(&0u16.to_le_bytes());
        cd_buf.extend_from_slice(&0u32.to_le_bytes());
        cd_buf.extend_from_slice(&e.offset.to_le_bytes());
        cd_buf.extend_from_slice(&e.name);
    }
    let cd_size = cd_buf.len() as u32;
    let count = central.len() as u16;
    cd_buf.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    cd_buf.extend_from_slice(&0u16.to_le_bytes());
    cd_buf.extend_from_slice(&0u16.to_le_bytes());
    cd_buf.extend_from_slice(&count.to_le_bytes());
    cd_buf.extend_from_slice(&count.to_le_bytes());
    cd_buf.extend_from_slice(&cd_size.to_le_bytes());
    cd_buf.extend_from_slice(&(cd_start.min(u32::MAX as u64) as u32).to_le_bytes());
    cd_buf.extend_from_slice(&0u16.to_le_bytes());
    let _ = tx.send(Ok(cd_buf)).await;
    Ok(())
}

// ---------- Local Unix Control Socket (root-only) ----------

#[cfg(unix)]
async fn run_control_socket(sock_path: PathBuf, state: AppState) -> Result<(), std::io::Error> {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::net::UnixListener;
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path)?;
    let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));

    loop {
        let (stream, _) = listener.accept().await?;
        let st = state.clone();
        tokio::spawn(async move {
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }
            let resp = handle_control_cmd(line.trim(), &st).await;
            let _ = write_half.write_all(resp.as_bytes()).await;
            let _ = write_half.write_all(b"\n").await;
        });
    }
}

async fn handle_control_cmd(line: &str, state: &AppState) -> String {
    let mut parts = line.splitn(4, '\t');
    let cmd = parts.next().unwrap_or("");
    match cmd {
        "CREATE_SHARE" => {
            let ttl: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(900);
            let max_dl: Option<u32> = parts.next().and_then(|s| {
                if s == "0" || s.is_empty() { None } else { s.parse().ok() }
            });
            let raw_path = parts.next().unwrap_or("");
            let Ok(canon) = std::fs::canonicalize(raw_path) else {
                return "ERR\tPath not found".into();
            };
            if !canon.starts_with(state.dav_root_canon.as_ref()) {
                return "ERR\tOutside DAV_ROOT".into();
            }
            let is_dir = canon.is_dir();
            let token = gen_token();
            let expires_at = now_secs() + ttl.clamp(60, 86_400);
            state.shares.write().await.insert(
                token.clone(),
                ShareEntry {
                    path: canon,
                    is_dir,
                    is_drop: false,
                    expires_at,
                    remaining_downloads: max_dl,
                    count: 0,
                },
            );
            format!("OK\t{token}\t{expires_at}")
        }
        "CREATE_DROP" => {
            let ttl: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(900);
            let raw_path = parts.next().unwrap_or("");
            let Ok(canon) = std::fs::canonicalize(raw_path) else {
                return "ERR\tFolder not found".into();
            };
            if !canon.is_dir() || !canon.starts_with(state.dav_root_canon.as_ref()) {
                return "ERR\tInvalid folder".into();
            }
            let token = gen_token();
            let expires_at = now_secs() + ttl.clamp(60, 86_400);
            state.shares.write().await.insert(
                token.clone(),
                ShareEntry {
                    path: canon,
                    is_dir: true,
                    is_drop: true,
                    expires_at,
                    remaining_downloads: None,
                    count: 0,
                },
            );
            format!("OK\t{token}\t{expires_at}")
        }
        "LIST" => {
            let mut map = state.shares.write().await;
            let now = now_secs();
            map.retain(|_, v| v.expires_at > now);
            let mut rows = Vec::new();
            for (tok, e) in map.iter() {
                let kind = if e.is_drop { "drop" } else if e.is_dir { "dir" } else { "file" };
                let name = e.path.file_name().and_then(|n| n.to_str()).unwrap_or("item");
                let rem_secs = e.expires_at.saturating_sub(now);
                rows.push(format!("{tok}|{kind}|{rem_secs}|{}|{name}", e.count));
            }
            format!("OK\t{}", rows.join(";"))
        }
        "REVOKE" => {
            let tok = parts.next().unwrap_or("");
            state.shares.write().await.remove(tok);
            "OK\trevoked".into()
        }
        "REVOKE_ALL" => {
            let mut map = state.shares.write().await;
            let n = map.len();
            map.clear();
            format!("OK\t{n}")
        }
        _ => "ERR\tUnknown command".into(),
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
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
