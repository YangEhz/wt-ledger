// INPUT: 本地台账目录路径、工作区根路径、当前机器标识与 HTTP/1.1 TCP 请求流。
// OUTPUT: 仅监听 127.0.0.1 的内嵌本地 Web 看板服务、带 X-Wtl-Token 校验的 REST API 与状态响应。
// POS: `wtl web` 本地网页看板后端服务层，零外部 HTTP 依赖、复用 git/sync/audit 核心逻辑。

use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::BuildHasher;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::audit::{build_audit_report, AuditReport};
use crate::git::{
    canonicalize_clean, get_dirty_count, git_pull, git_push, remove_local_worktree,
    resolve_worktree_abs, scan_root_worktrees, validate_worktree_delete,
};
use crate::model::{load_ledger, now_iso, save_ledger, DoneStatus, Ledger, Status};
use crate::sync::{apply_sync, resolve_allowed_repos};
use crate::update::{spawn_background_update, UpdateNotice};

const INDEX_HTML: &str = include_str!("index.html");
const TOKEN_PLACEHOLDER: &str = "__WTL_SESSION_TOKEN__";
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 256 * 1024;
const MAX_UNDO_STEPS: usize = 20;
const DEFAULT_AUDIT_STALE_DAYS: i64 = 14;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
struct WebContext {
    ledger_dir: PathBuf,
    workspace_root: PathBuf,
    machine: String,
    session_token: String,
    write_lock: Arc<Mutex<()>>,
    undo_stack: Mutex<Vec<(String, Ledger)>>,
    update_notice: Arc<Mutex<UpdateNotice>>,
}

/// Bound local HTTP server ready to accept loopback requests.
pub struct WebServer {
    listener: TcpListener,
    addr: SocketAddr,
    ctx: Arc<WebContext>,
}

/// Background server handle returned by [`WebServer::spawn_background`].
pub struct RunningWebServer {
    addr: SocketAddr,
    token: String,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl RunningWebServer {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RunningWebServer {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

impl WebServer {
    /// Bind an HTTP server strictly on `127.0.0.1:<port>` (`0` selects an ephemeral port).
    pub fn bind(
        ledger_dir: &Path,
        workspace_root: &Path,
        machine: &str,
        port: u16,
    ) -> Result<Self> {
        Self::bind_with_update_notice(
            ledger_dir,
            workspace_root,
            machine,
            port,
            Arc::new(Mutex::new(UpdateNotice::None)),
        )
    }

    /// Bind an HTTP server with a shared background update notice handle.
    pub fn bind_with_update_notice(
        ledger_dir: &Path,
        workspace_root: &Path,
        machine: &str,
        port: u16,
        update_notice: Arc<Mutex<UpdateNotice>>,
    ) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .with_context(|| format!("无法绑定本地端口 127.0.0.1:{port}"))?;
        let addr = listener
            .local_addr()
            .context("failed to read bound local address")?;
        let ctx = Arc::new(WebContext {
            ledger_dir: ledger_dir.to_path_buf(),
            workspace_root: workspace_root.to_path_buf(),
            machine: machine.to_string(),
            session_token: generate_session_token(),
            write_lock: Arc::new(Mutex::new(())),
            undo_stack: Mutex::new(Vec::new()),
            update_notice,
        });
        Ok(Self {
            listener,
            addr,
            ctx,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn token(&self) -> &str {
        &self.ctx.session_token
    }

    /// Run the blocking HTTP accept loop until an unrecoverable error occurs.
    pub fn serve(self) -> Result<()> {
        let stop = Arc::new(AtomicBool::new(false));
        serve_loop(self.listener, self.ctx, stop);
        Ok(())
    }

    /// Spawn the accept loop on a background thread (used by integration tests).
    pub fn spawn_background(self) -> RunningWebServer {
        let addr = self.addr;
        let token = self.ctx.session_token.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let listener = self.listener;
        let ctx = self.ctx;
        let handle = thread::spawn(move || {
            serve_loop(listener, ctx, stop_clone);
        });
        RunningWebServer {
            addr,
            token,
            stop,
            handle: Some(handle),
        }
    }
}

/// Start the `wtl web` local server, optionally open the system browser, and block.
pub fn run_web(
    ledger_dir: &Path,
    workspace_root: &Path,
    machine: &str,
    port: u16,
    no_open: bool,
    config_path: &Path,
) -> Result<()> {
    let update_notice = spawn_background_update(config_path.to_path_buf());
    let server = WebServer::bind_with_update_notice(
        ledger_dir,
        workspace_root,
        machine,
        port,
        update_notice,
    )?;
    let url = server.url();
    println!("wtl web 已启动：{url}  (按 Ctrl+C 退出)");
    if !no_open {
        open_browser(&url);
    }
    server.serve()
}

fn is_safe_url_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            ':' | '/' | '.' | '-' | '_' | '~' | '?' | '=' | '#' | '@' | '+' | ',' | '[' | ']'
        )
}

/// Validate that `url` is a safe `http://` or `https://` URL without shell metacharacters.
pub(crate) fn validate_http_url(url: &str) -> Result<&str> {
    let trimmed = url.trim();
    let after_scheme = if trimmed
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
    {
        &trimmed[7..]
    } else if trimmed
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
    {
        &trimmed[8..]
    } else {
        bail!("仅支持 http:// 或 https:// 链接");
    };
    if after_scheme.is_empty() || after_scheme.starts_with('/') {
        bail!("无效的 URL：{trimmed}");
    }
    if !trimmed.chars().all(is_safe_url_char) {
        bail!("URL 包含不安全或不支持的字符");
    }
    Ok(trimmed)
}

fn open_browser(url: &str) {
    let Ok(safe_url) = validate_http_url(url) else {
        return;
    };
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(safe_url).spawn();
    #[cfg(target_os = "windows")]
    let _ = Command::new("cmd")
        .args(["/C", "start", "", safe_url])
        .spawn();
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let _ = Command::new("xdg-open").arg(safe_url).spawn();
}

fn serve_loop(listener: TcpListener, ctx: Arc<WebContext>, stop: Arc<AtomicBool>) {
    for incoming in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = incoming else {
            continue;
        };
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let ctx_clone = Arc::clone(&ctx);
        thread::spawn(move || {
            handle_connection(stream, &ctx_clone);
        });
    }
}

fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    #[cfg(unix)]
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_ok();
    #[cfg(not(unix))]
    let filled = false;
    if !filled {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = u64::from(std::process::id());
        let seq = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut state = (nanos as u64)
            ^ ((nanos >> 64) as u64).rotate_left(17)
            ^ pid.rotate_left(31)
            ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        for i in 0..4u64 {
            let os_mixed = RandomState::new().hash_one(i);
            state = splitmix64(state ^ os_mixed);
            bytes[(i as usize) * 8..((i as usize) + 1) * 8].copy_from_slice(&state.to_le_bytes());
        }
    }
    let mut hex = String::with_capacity(64);
    for b in bytes {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Debug)]
struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

#[derive(Debug)]
struct HttpResponse {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
}

impl HttpResponse {
    fn html_ok(html: String) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "text/html; charset=utf-8",
            body: html.into_bytes(),
        }
    }

    fn json_ok<T: Serialize>(value: &T) -> Self {
        match serde_json::to_vec(value) {
            Ok(body) => Self {
                status: 200,
                reason: "OK",
                content_type: "application/json; charset=utf-8",
                body,
            },
            Err(err) => Self::json_err(500, "Internal Server Error", &err.to_string()),
        }
    }

    fn json_err(status: u16, reason: &'static str, message: &str) -> Self {
        let body = serde_json::to_vec(&serde_json::json!({ "error": message }))
            .unwrap_or_else(|_| b"{\"error\":\"internal error\"}".to_vec());
        Self {
            status,
            reason,
            content_type: "application/json; charset=utf-8",
            body,
        }
    }
}

fn write_http_response(stream: &mut TcpStream, resp: &HttpResponse) {
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n",
        resp.status,
        resp.reason,
        resp.content_type,
        resp.body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&resp.body);
    let _ = stream.flush();
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn read_http_request<R: Read>(reader: &mut R) -> std::result::Result<HttpRequest, HttpResponse> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_header_end(&raw) {
            break pos;
        }
        if raw.len() > MAX_HEADER_BYTES {
            return Err(HttpResponse::json_err(
                431,
                "Request Header Fields Too Large",
                "HTTP 请求头过大",
            ));
        }
        let n = reader
            .read(&mut chunk)
            .map_err(|_| HttpResponse::json_err(400, "Bad Request", "读取请求失败"))?;
        if n == 0 {
            return Err(HttpResponse::json_err(400, "Bad Request", "空请求"));
        }
        raw.extend_from_slice(&chunk[..n]);
    };

    let header_text = std::str::from_utf8(&raw[..header_end])
        .map_err(|_| HttpResponse::json_err(400, "Bad Request", "请求头非有效 UTF-8"))?;
    let mut lines = header_text.split("\r\n");
    let req_line = lines
        .next()
        .ok_or_else(|| HttpResponse::json_err(400, "Bad Request", "缺少请求行"))?;
    let mut parts = req_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| HttpResponse::json_err(400, "Bad Request", "缺少 HTTP 方法"))?
        .to_string();
    let raw_target = parts
        .next()
        .ok_or_else(|| HttpResponse::json_err(400, "Bad Request", "缺少请求路径"))?;
    let path = raw_target
        .split('?')
        .next()
        .unwrap_or(raw_target)
        .to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_length = match headers.get("content-length") {
        Some(raw_len) => raw_len
            .parse::<usize>()
            .map_err(|_| HttpResponse::json_err(400, "Bad Request", "无效的 Content-Length"))?,
        None => 0,
    };
    if content_length > MAX_BODY_BYTES {
        return Err(HttpResponse::json_err(
            413,
            "Payload Too Large",
            "请求体超过 256 KB 上限",
        ));
    }

    let body_start = header_end + 4;
    let mut body = raw[body_start..].to_vec();
    if body.len() > content_length {
        body.truncate(content_length);
    }
    while body.len() < content_length {
        let remaining = content_length - body.len();
        let to_read = remaining.min(chunk.len());
        let n = reader
            .read(&mut chunk[..to_read])
            .map_err(|_| HttpResponse::json_err(400, "Bad Request", "读取请求体失败"))?;
        if n == 0 {
            return Err(HttpResponse::json_err(400, "Bad Request", "请求体不完整"));
        }
        body.extend_from_slice(&chunk[..n]);
    }

    Ok(HttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn handle_connection(mut stream: TcpStream, ctx: &WebContext) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let resp = match read_http_request(&mut stream) {
        Ok(req) => route_request(&req, ctx),
        Err(err_resp) => err_resp,
    };
    write_http_response(&mut stream, &resp);
}

fn route_request(req: &HttpRequest, ctx: &WebContext) -> HttpResponse {
    if req.method == "POST" && req.path.starts_with("/api/") {
        let provided = req
            .headers
            .get("x-wtl-token")
            .map(String::as_str)
            .unwrap_or("");
        if !constant_time_eq(provided, &ctx.session_token) {
            return HttpResponse::json_err(403, "Forbidden", "缺少或无效的 X-Wtl-Token");
        }
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => {
            let html = INDEX_HTML.replace(TOKEN_PLACEHOLDER, &ctx.session_token);
            HttpResponse::html_ok(html)
        }
        ("GET", "/api/state") => match build_state_payload(ctx) {
            Ok(payload) => HttpResponse::json_ok(&payload),
            Err(err) => HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
        },
        ("POST", "/api/release") => handle_set_release(&req.body, ctx),
        ("POST", "/api/summary") => handle_set_summary(&req.body, ctx),
        ("POST", "/api/toggle-ready") => handle_toggle_ready(&req.body, ctx),
        ("POST", "/api/done") => handle_done(&req.body, ctx),
        ("POST", "/api/reopen") => handle_reopen(&req.body, ctx),
        ("POST", "/api/undo") => handle_undo(ctx),
        ("POST", "/api/sync") => handle_sync(ctx),
        ("POST", "/api/pull-push") => handle_pull_push(ctx),
        ("POST", "/api/delete-worktree") => handle_delete_worktree(&req.body, ctx),
        _ => HttpResponse::json_err(404, "Not Found", "未找到对应路由"),
    }
}

#[derive(Debug, Serialize)]
struct StatePayload {
    machine: String,
    workspace_root: String,
    ledger_dir: String,
    ledger: Ledger,
    audit: AuditReport,
    update_notice: UpdateNotice,
}

#[derive(Debug, Serialize)]
struct ActionPayload {
    message: String,
    state: StatePayload,
}

#[derive(Debug, Deserialize)]
struct ReleaseReq {
    branch: String,
    release: String,
}

#[derive(Debug, Deserialize)]
struct SummaryReq {
    branch: String,
    summary: String,
}

#[derive(Debug, Deserialize)]
struct ToggleReadyReq {
    branch: String,
}

#[derive(Debug, Deserialize)]
struct DoneReq {
    branch: String,
    status: String,
}

#[derive(Debug, Deserialize)]
struct ReopenReq {
    branch: String,
}

#[derive(Debug, Deserialize)]
struct DeleteWorktreeReq {
    repo: String,
    branch: String,
    machine: String,
    worktree: String,
    #[serde(default)]
    dirty: usize,
    confirmation: String,
}

fn data_path(ctx: &WebContext) -> PathBuf {
    ctx.ledger_dir.join("branches.json")
}

fn build_state_payload(ctx: &WebContext) -> Result<StatePayload> {
    let ledger = load_ledger(&data_path(ctx))?;
    let audit = build_audit_report(&ledger, DEFAULT_AUDIT_STALE_DAYS, None, false, None)?;
    let ws_canon = canonicalize_clean(&ctx.workspace_root);
    let ld_canon = canonicalize_clean(&ctx.ledger_dir);
    let update_notice = ctx
        .update_notice
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    Ok(StatePayload {
        machine: ctx.machine.clone(),
        workspace_root: ws_canon.to_string_lossy().into_owned(),
        ledger_dir: ld_canon.to_string_lossy().into_owned(),
        ledger,
        audit,
        update_notice,
    })
}

fn parse_json_body<T: for<'de> Deserialize<'de>>(
    body: &[u8],
) -> std::result::Result<T, HttpResponse> {
    serde_json::from_slice(body)
        .map_err(|err| HttpResponse::json_err(400, "Bad Request", &format!("JSON 解析失败：{err}")))
}

fn push_web_undo(ctx: &WebContext, desc: impl Into<String>, snapshot: Ledger) {
    let mut stack = ctx.undo_stack.lock().unwrap_or_else(|e| e.into_inner());
    if stack.len() >= MAX_UNDO_STEPS {
        let overflow = stack.len() + 1 - MAX_UNDO_STEPS;
        stack.drain(..overflow);
    }
    stack.push((desc.into(), snapshot));
}

fn handle_set_release(body: &[u8], ctx: &WebContext) -> HttpResponse {
    let req: ReleaseReq = match parse_json_body(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let branch = req.branch.trim();
    if branch.is_empty() {
        return HttpResponse::json_err(400, "Bad Request", "branch 不能为空");
    }
    let _guard = ctx.write_lock.lock().unwrap_or_else(|e| e.into_inner());
    let path = data_path(ctx);
    let mut ledger = match load_ledger(&path) {
        Ok(l) => l,
        Err(err) => return HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    };
    let prev_ledger = ledger.clone();
    let ts = now_iso();
    let release = req.release.trim().to_string();
    let mut updated = 0usize;
    for entry in &mut ledger.entries {
        if entry.branch == branch {
            entry.release.clone_from(&release);
            entry.updated_at.clone_from(&ts);
            updated += 1;
        }
    }
    if updated == 0 {
        return HttpResponse::json_err(404, "Not Found", &format!("未找到分支：{branch}"));
    }
    ledger.updated_at = ts;
    if let Err(err) = save_ledger(&path, &mut ledger) {
        return HttpResponse::json_err(500, "Internal Server Error", &err.to_string());
    }
    push_web_undo(ctx, format!("定版本 {branch}"), prev_ledger);
    match build_state_payload(ctx) {
        Ok(state) => HttpResponse::json_ok(&state),
        Err(err) => HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    }
}

fn handle_set_summary(body: &[u8], ctx: &WebContext) -> HttpResponse {
    let req: SummaryReq = match parse_json_body(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let branch = req.branch.trim();
    if branch.is_empty() {
        return HttpResponse::json_err(400, "Bad Request", "branch 不能为空");
    }
    let _guard = ctx.write_lock.lock().unwrap_or_else(|e| e.into_inner());
    let path = data_path(ctx);
    let mut ledger = match load_ledger(&path) {
        Ok(l) => l,
        Err(err) => return HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    };
    let prev_ledger = ledger.clone();
    let ts = now_iso();
    let summary = req.summary.trim().to_string();
    let mut updated = 0usize;
    for entry in &mut ledger.entries {
        if entry.branch == branch {
            entry.summary.clone_from(&summary);
            entry.updated_at.clone_from(&ts);
            updated += 1;
        }
    }
    if updated == 0 {
        return HttpResponse::json_err(404, "Not Found", &format!("未找到分支：{branch}"));
    }
    ledger.updated_at = ts;
    if let Err(err) = save_ledger(&path, &mut ledger) {
        return HttpResponse::json_err(500, "Internal Server Error", &err.to_string());
    }
    push_web_undo(ctx, format!("改摘要 {branch}"), prev_ledger);
    match build_state_payload(ctx) {
        Ok(state) => HttpResponse::json_ok(&state),
        Err(err) => HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    }
}

fn handle_toggle_ready(body: &[u8], ctx: &WebContext) -> HttpResponse {
    let req: ToggleReadyReq = match parse_json_body(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let branch = req.branch.trim();
    if branch.is_empty() {
        return HttpResponse::json_err(400, "Bad Request", "branch 不能为空");
    }
    let _guard = ctx.write_lock.lock().unwrap_or_else(|e| e.into_inner());
    let path = data_path(ctx);
    let mut ledger = match load_ledger(&path) {
        Ok(l) => l,
        Err(err) => return HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    };
    let prev_ledger = ledger.clone();
    let any_ready = ledger
        .entries
        .iter()
        .any(|e| e.branch == branch && e.status == Status::Ready);
    let target = if any_ready {
        Status::Active
    } else {
        Status::Ready
    };
    let ts = now_iso();
    let mut updated = 0usize;
    for entry in &mut ledger.entries {
        if entry.branch == branch && entry.status.is_open() {
            entry.status = target;
            entry.manual_status = true;
            entry.updated_at.clone_from(&ts);
            updated += 1;
        }
    }
    if updated == 0 {
        return HttpResponse::json_err(
            400,
            "Bad Request",
            &format!("分支 {branch} 没有可切换的活跃记录"),
        );
    }
    ledger.updated_at = ts;
    if let Err(err) = save_ledger(&path, &mut ledger) {
        return HttpResponse::json_err(500, "Internal Server Error", &err.to_string());
    }
    push_web_undo(ctx, format!("切换 ready {branch}"), prev_ledger);
    match build_state_payload(ctx) {
        Ok(state) => HttpResponse::json_ok(&state),
        Err(err) => HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    }
}

fn handle_done(body: &[u8], ctx: &WebContext) -> HttpResponse {
    let req: DoneReq = match parse_json_body(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let branch = req.branch.trim();
    if branch.is_empty() {
        return HttpResponse::json_err(400, "Bad Request", "branch 不能为空");
    }
    let done_status = match req.status.trim().to_ascii_lowercase().as_str() {
        "merged" => DoneStatus::Merged,
        "archived" => DoneStatus::Archived,
        other => {
            return HttpResponse::json_err(
                400,
                "Bad Request",
                &format!("不支持的结束状态：{other}（仅允许 merged 或 archived）"),
            );
        }
    };
    let target: Status = done_status.into();

    let _guard = ctx.write_lock.lock().unwrap_or_else(|e| e.into_inner());
    let path = data_path(ctx);
    let mut ledger = match load_ledger(&path) {
        Ok(l) => l,
        Err(err) => return HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    };
    let prev_ledger = ledger.clone();
    let ts = now_iso();
    let mut updated = 0usize;
    for entry in &mut ledger.entries {
        if entry.branch == branch {
            entry.status = target;
            entry.manual_status = true;
            entry.updated_at.clone_from(&ts);
            updated += 1;
        }
    }
    if updated == 0 {
        return HttpResponse::json_err(404, "Not Found", &format!("未找到分支：{branch}"));
    }
    ledger.updated_at = ts;
    if let Err(err) = save_ledger(&path, &mut ledger) {
        return HttpResponse::json_err(500, "Internal Server Error", &err.to_string());
    }
    push_web_undo(ctx, format!("归档 {branch}"), prev_ledger);
    match build_state_payload(ctx) {
        Ok(state) => HttpResponse::json_ok(&state),
        Err(err) => HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    }
}

fn handle_reopen(body: &[u8], ctx: &WebContext) -> HttpResponse {
    let req: ReopenReq = match parse_json_body(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let branch = req.branch.trim();
    if branch.is_empty() {
        return HttpResponse::json_err(400, "Bad Request", "branch 不能为空");
    }

    let _guard = ctx.write_lock.lock().unwrap_or_else(|e| e.into_inner());
    let path = data_path(ctx);
    let mut ledger = match load_ledger(&path) {
        Ok(l) => l,
        Err(err) => return HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    };
    let prev_ledger = ledger.clone();
    let ts = now_iso();
    let mut updated = 0usize;
    for entry in &mut ledger.entries {
        if entry.branch == branch {
            entry.status = Status::Active;
            entry.manual_status = true;
            entry.updated_at.clone_from(&ts);
            updated += 1;
        }
    }
    if updated == 0 {
        return HttpResponse::json_err(404, "Not Found", &format!("未找到分支：{branch}"));
    }
    ledger.updated_at = ts;
    if let Err(err) = save_ledger(&path, &mut ledger) {
        return HttpResponse::json_err(500, "Internal Server Error", &err.to_string());
    }
    push_web_undo(ctx, format!("放回活跃 {branch}"), prev_ledger);
    match build_state_payload(ctx) {
        Ok(state) => HttpResponse::json_ok(&state),
        Err(err) => HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    }
}

fn handle_undo(ctx: &WebContext) -> HttpResponse {
    let _guard = ctx.write_lock.lock().unwrap_or_else(|e| e.into_inner());
    let popped = {
        let mut stack = ctx.undo_stack.lock().unwrap_or_else(|e| e.into_inner());
        stack.pop()
    };
    let Some((desc, mut prev_ledger)) = popped else {
        return HttpResponse::json_err(400, "Bad Request", "暂无可撤回操作");
    };
    let path = data_path(ctx);
    if let Err(err) = save_ledger(&path, &mut prev_ledger) {
        let mut stack = ctx.undo_stack.lock().unwrap_or_else(|e| e.into_inner());
        stack.push((desc, prev_ledger));
        return HttpResponse::json_err(500, "Internal Server Error", &err.to_string());
    }
    let message = format!("已撤回：{desc}");
    match build_state_payload(ctx) {
        Ok(state) => HttpResponse::json_ok(&ActionPayload { message, state }),
        Err(err) => HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    }
}

fn run_local_sync(ctx: &WebContext) -> Result<(usize, usize)> {
    let path = data_path(ctx);
    let mut ledger = load_ledger(&path)?;
    let allowed = resolve_allowed_repos(false, None, &ledger);
    let discovered = scan_root_worktrees(
        &ctx.workspace_root,
        &ctx.ledger_dir,
        allowed.as_ref(),
        false,
    )?;
    let (synced, removed) = apply_sync(
        &mut ledger,
        &discovered,
        &ctx.machine,
        false,
        &now_iso(),
        allowed.as_ref(),
        false,
    );
    save_ledger(&path, &mut ledger)?;
    Ok((synced, removed))
}

fn handle_sync(ctx: &WebContext) -> HttpResponse {
    let _guard = ctx.write_lock.lock().unwrap_or_else(|e| e.into_inner());
    let (synced, removed) = match run_local_sync(ctx) {
        Ok(res) => res,
        Err(err) => return HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    };
    let message = format!(
        "[{}] sync 完成：更新 {synced} 条，移除本机残留 {removed} 条",
        ctx.machine
    );
    match build_state_payload(ctx) {
        Ok(state) => HttpResponse::json_ok(&ActionPayload { message, state }),
        Err(err) => HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    }
}

fn handle_pull_push(ctx: &WebContext) -> HttpResponse {
    let _guard = ctx.write_lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(err) = git_pull(&ctx.ledger_dir) {
        return HttpResponse::json_err(400, "Bad Request", &err.to_string());
    }
    let pushed = match git_push(&ctx.ledger_dir) {
        Ok(v) => v,
        Err(err) => return HttpResponse::json_err(400, "Bad Request", &err.to_string()),
    };
    let message = if pushed {
        "pull + push 完成，已推送台账变更到 origin".to_string()
    } else {
        "pull 完成（本地台账无新变更，无需推送）".to_string()
    };
    match build_state_payload(ctx) {
        Ok(state) => HttpResponse::json_ok(&ActionPayload { message, state }),
        Err(err) => HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    }
}

fn handle_delete_worktree(body: &[u8], ctx: &WebContext) -> HttpResponse {
    let req: DeleteWorktreeReq = match parse_json_body(body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if req.repo.trim().is_empty() || req.branch.trim().is_empty() || req.worktree.trim().is_empty()
    {
        return HttpResponse::json_err(400, "Bad Request", "repo / branch / worktree 均不能为空");
    }

    let _guard = ctx.write_lock.lock().unwrap_or_else(|e| e.into_inner());
    let path = data_path(ctx);
    let ledger = match load_ledger(&path) {
        Ok(l) => l,
        Err(err) => return HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    };

    // Require authoritative metadata from the ledger; never trust arbitrary client paths.
    let repo_key = req.repo.trim();
    let branch_key = req.branch.trim();
    let machine_key = req.machine.trim();
    let Some(entry) = ledger
        .entries
        .iter()
        .find(|e| e.repo == repo_key && e.branch == branch_key)
    else {
        return HttpResponse::json_err(
            404,
            "Not Found",
            "台账中未找到该分支记录，请先 sync 刷新后重试",
        );
    };
    let Some(m_state) = entry
        .machines
        .get(machine_key)
        .filter(|m| !m.worktree.trim().is_empty())
    else {
        return HttpResponse::json_err(
            404,
            "Not Found",
            "台账中未找到该机器对应的 worktree 记录，请先 sync 刷新后重试",
        );
    };
    let effective_wt = m_state.worktree.trim().to_string();
    let is_main_wt = m_state.is_main_wt.unwrap_or(false) || effective_wt == entry.repo;
    let ledger_dirty = m_state.dirty;

    let wt_abs = resolve_worktree_abs(&ctx.workspace_root, &effective_wt);
    if let Err(err) = validate_worktree_delete(&ctx.machine, machine_key, is_main_wt, &wt_abs) {
        return HttpResponse::json_err(400, "Bad Request", &err.to_string());
    }

    // Never trust client dirty count alone: take the max of live git status, ledger, and request.
    let live_dirty = get_dirty_count(&wt_abs);
    let effective_dirty = live_dirty.max(ledger_dirty).max(req.dirty);

    let confirm_trimmed = req.confirmation.trim();
    if effective_dirty > 0 {
        if confirm_trimmed != "DELETE" {
            return HttpResponse::json_err(
                400,
                "Bad Request",
                &format!("该目录存在 {effective_dirty} 个脏文件，必须严格输入 DELETE 才能强制删除"),
            );
        }
    } else if !confirm_trimmed.eq_ignore_ascii_case("y") {
        return HttpResponse::json_err(400, "Bad Request", "干净目录请输入 y 确认删除");
    }

    if let Err(err) = remove_local_worktree(
        &ctx.machine,
        &req.machine,
        is_main_wt,
        &wt_abs,
        effective_dirty > 0,
    ) {
        return HttpResponse::json_err(400, "Bad Request", &err.to_string());
    }

    let sync_note = match run_local_sync(ctx) {
        Ok((synced, removed)) => format!("（已重扫台账：更新 {synced}，移除 {removed}）"),
        Err(err) => format!("（删除成功，但重扫台账失败：{err}）"),
    };
    let message = format!(
        "已安全删除 worktree：{}/{} -> {}{sync_note}",
        req.repo,
        req.branch,
        wt_abs.display()
    );
    match build_state_payload(ctx) {
        Ok(state) => HttpResponse::json_ok(&ActionPayload { message, state }),
        Err(err) => HttpResponse::json_err(500, "Internal Server Error", &err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn validate_http_url_accepts_safe_urls_and_rejects_shell_injection() {
        assert_eq!(
            validate_http_url("http://127.0.0.1:18080").unwrap(),
            "http://127.0.0.1:18080"
        );
        assert_eq!(
            validate_http_url("https://github.com/YangEhz/wt-ledger/pull/1#issue").unwrap(),
            "https://github.com/YangEhz/wt-ledger/pull/1#issue"
        );
        assert!(validate_http_url("file:///C:/Windows/System32/cmd.exe").is_err());
        assert!(validate_http_url("javascript:alert(1)").is_err());
        assert!(validate_http_url("https://example.com/mr/1&calc.exe").is_err());
        assert!(validate_http_url("https://example.com/mr/1\" && calc").is_err());
        assert!(validate_http_url("https://example.com/%TEMP%").is_err());
        assert!(validate_http_url("https://").is_err());
    }

    #[test]
    fn generates_unique_64_hex_session_tokens() {
        let t1 = generate_session_token();
        let t2 = generate_session_token();
        assert_eq!(t1.len(), 64);
        assert_eq!(t2.len(), 64);
        assert!(t1.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(t1, t2);
    }

    #[test]
    fn constant_time_eq_checks_exact_match() {
        assert!(constant_time_eq("abc123", "abc123"));
        assert!(!constant_time_eq("abc123", "abc124"));
        assert!(!constant_time_eq("abc123", "abc12"));
    }

    #[test]
    fn parses_valid_get_and_post_requests() {
        let raw_get = b"GET /api/state?foo=1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        let req = read_http_request(&mut Cursor::new(raw_get)).unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/api/state");
        assert!(req.body.is_empty());

        let body = r#"{"branch":"feat/a","release":"1.0.0"}"#;
        let raw_post = format!(
            "POST /api/release HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Wtl-Token: secret\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        let req = read_http_request(&mut Cursor::new(raw_post.as_bytes())).unwrap();
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/api/release");
        assert_eq!(
            req.headers.get("x-wtl-token").map(String::as_str),
            Some("secret")
        );
        assert_eq!(req.body, body.as_bytes());
    }

    #[test]
    fn rejects_oversized_body_with_413() {
        let raw = format!(
            "POST /api/summary HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES + 1
        );
        let err = read_http_request(&mut Cursor::new(raw.as_bytes())).unwrap_err();
        assert_eq!(err.status, 413);
    }
}
