//! Админ-панель: страница, JSON-API и очередь команд. Только std.
//!
//! Браузер поднимает сервер на 127.0.0.1 со случайным портом. Адрес панели
//! содержит случайный токен, без него сервер отвечает 404. Дополнительно
//! проверяются заголовки Host и Origin, поэтому чужая страница в соседней
//! вкладке не сможет дёргать команды (DNS rebinding и CSRF).
//!
//! Движок в этот модуль не входит: главный поток браузера кладёт готовый
//! снимок состояния (`Shared::publish`), забирает команды (`take_commands`)
//! и пишет события в журнал (`Shared::log`).

use std::collections::VecDeque;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::newtab::{self, Bookmarks};
use crate::search;
use crate::theme;

const PAGE: &str = include_str!("admin.html");
const LOG_CAP: usize = 3000;
const LOG_PAGE: usize = 500;
const MAX_BODY: usize = 256 * 1024;
const MAX_HEAD: usize = 16 * 1024;

// ---------------------------------------------------------------- JSON

pub fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn json_f32(v: f32) -> String {
    if v.is_finite() {
        format!("{v:.1}")
    } else {
        "0".into()
    }
}

// ------------------------------------------------------------ Снимок

pub struct TabInfo {
    /// Стабильный номер вкладки (не индекс).
    pub uid: u64,
    pub index: usize,
    pub active: bool,
    pub title: String,
    pub url: String,
    pub requests: u32,
    pub blocked: u32,
    pub errors: u32,
    /// Запросов в секунду за последний интервал.
    pub rps: f32,
    pub age_secs: u64,
    /// Это сама админ-панель.
    pub admin: bool,
}

pub struct ProcInfo {
    pub pid: u32,
    pub name: String,
    /// Доля всех ядер, %.
    pub cpu: f32,
    /// Байты.
    pub mem: u64,
}

pub struct Snapshot {
    pub uptime_secs: u64,
    pub cores: usize,
    pub self_pid: u32,
    /// Доля всех ядер, %.
    pub self_cpu: f32,
    pub self_mem: u64,
    pub total_mem: u64,
    /// Дочерние процессы браузера (есть, только если движок запускает их).
    pub children: Vec<ProcInfo>,
    pub tabs: Vec<TabInfo>,
    pub cache_entries: usize,
    pub blocked_total: u32,
    pub config: Config,
    /// id палитры, которая показана сейчас (для «системной»: light или dark).
    pub theme_shown: &'static str,
    /// Нужен ли перезапуск, чтобы применить hw_accel.
    pub restart_needed: bool,
}

fn engines_json(c: &Config) -> String {
    c.engines()
        .enumerate()
        .map(|(i, (name, template))| {
            format!(
                "{{\"name\":{},\"template\":{},\"custom\":{}}}",
                json_str(name),
                json_str(template),
                i >= search::BUILTIN.len()
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn themes_json() -> String {
    theme::modes()
        .map(|(id, name)| format!("{{\"id\":{},\"name\":{}}}", json_str(id), json_str(name)))
        .collect::<Vec<_>>()
        .join(",")
}

impl Snapshot {
    pub fn to_json(&self) -> String {
        let mut o = String::with_capacity(2048);
        o.push_str(&format!(
            "{{\"ready\":true,\"uptime\":{},\"cores\":{},\"pid\":{},\"cpu\":{},\"mem\":{},\"total_mem\":{},\"cache_entries\":{},\"blocked_total\":{},\"restart_needed\":{},",
            self.uptime_secs,
            self.cores,
            self.self_pid,
            json_f32(self.self_cpu),
            self.self_mem,
            self.total_mem,
            self.cache_entries,
            self.blocked_total,
            self.restart_needed,
        ));
        o.push_str("\"tabs\":[");
        for (i, t) in self.tabs.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            o.push_str(&format!(
                "{{\"uid\":{},\"index\":{},\"active\":{},\"title\":{},\"url\":{},\"requests\":{},\"blocked\":{},\"errors\":{},\"rps\":{},\"age\":{},\"admin\":{}}}",
                t.uid,
                t.index,
                t.active,
                json_str(&t.title),
                json_str(&t.url),
                t.requests,
                t.blocked,
                t.errors,
                json_f32(t.rps),
                t.age_secs,
                t.admin,
            ));
        }
        o.push_str("],\"children\":[");
        for (i, p) in self.children.iter().enumerate() {
            if i > 0 {
                o.push(',');
            }
            o.push_str(&format!(
                "{{\"pid\":{},\"name\":{},\"cpu\":{},\"mem\":{}}}",
                p.pid,
                json_str(&p.name),
                json_f32(p.cpu),
                p.mem
            ));
        }
        let c = &self.config;
        o.push_str(&format!(
            "],\"theme_shown\":{},\"themes\":[{}],\"config\":{{\"theme\":{},\"block_trackers\":{},\"block_ads\":{},\"block_scripts\":{},\"strip_tracking_params\":{},\"cache\":{},\"hw_accel\":{},\"log_network\":{},\"user_agent\":{},\"search_engine\":{},\"engines\":[{}]}},\"config_text\":{}}}",
            json_str(self.theme_shown),
            themes_json(),
            json_str(&c.theme),
            c.block_trackers,
            c.block_ads,
            c.block_scripts,
            c.strip_tracking_params,
            c.cache,
            c.hw_accel,
            c.log_network,
            json_str(&c.user_agent),
            json_str(&c.search_engine),
            engines_json(c),
            json_str(&c.to_text()),
        ));
        o
    }
}

// ------------------------------------------------------------ Журнал

#[derive(Clone, Debug)]
pub struct LogEntry {
    pub id: u64,
    pub at_ms: u64,
    /// net, block, nav, console, warn, error, info, action
    pub kind: &'static str,
    /// Номер вкладки, 0: не относится к вкладке.
    pub tab: u64,
    pub text: String,
}

struct LogInner {
    next: u64,
    items: VecDeque<LogEntry>,
}

pub struct Log {
    inner: Mutex<LogInner>,
    started: Instant,
}

impl Default for Log {
    fn default() -> Self {
        Self::new()
    }
}

impl Log {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(LogInner {
                next: 1,
                items: VecDeque::new(),
            }),
            started: Instant::now(),
        }
    }

    pub fn push(&self, kind: &'static str, tab: u64, text: impl Into<String>) {
        let mut text: String = text.into();
        if text.len() > 600 {
            let mut cut = 600;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push('…');
        }
        let at_ms = self.started.elapsed().as_millis() as u64;
        let mut g = self.inner.lock().unwrap();
        let id = g.next;
        g.next += 1;
        if g.items.len() >= LOG_CAP {
            g.items.pop_front();
        }
        g.items.push_back(LogEntry {
            id,
            at_ms,
            kind,
            tab,
            text,
        });
    }

    /// Записи с номером больше `since`, самые старые первыми, не больше `limit`.
    pub fn since(&self, since: u64, limit: usize) -> Vec<LogEntry> {
        let g = self.inner.lock().unwrap();
        g.items
            .iter()
            .filter(|e| e.id > since)
            .take(limit)
            .cloned()
            .collect()
    }

    /// Номера продолжают расти, поэтому открытые страницы не теряют позицию.
    pub fn clear(&self) {
        self.inner.lock().unwrap().items.clear();
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn log_json(entries: &[LogEntry]) -> String {
    let mut o = String::from("{\"entries\":[");
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        o.push_str(&format!(
            "{{\"id\":{},\"t\":{},\"k\":{},\"tab\":{},\"m\":{}}}",
            e.id,
            e.at_ms,
            json_str(e.kind),
            e.tab,
            json_str(&e.text)
        ));
    }
    o.push_str("]}");
    o
}

// ----------------------------------------------------------- Команды

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    ActivateTab(u64),
    ReloadTab(u64),
    KillTab(u64),
    KillProcess(u32),
    ClearCache,
    ClearCookies,
    ClearStorage,
    Set { key: String, value: String },
    SetConfig(Config),
    SelectSearch(String),
    AddSearch { name: String, template: String },
    RemoveSearch(String),
    Restart,
}

/// Общее состояние между главным потоком и потоками HTTP.
pub struct Shared {
    pub log: Log,
    snapshot: Mutex<String>,
    commands: Mutex<Vec<Command>>,
    /// Миллисекунды с запуска плюс 1; 0: страницу ещё не открывали.
    last_seen: AtomicU64,
    started: Instant,
    /// Тема ОС: нужна, чтобы страница сразу пришла в нужных цветах.
    system_dark: AtomicBool,
    /// Выбранный режим темы.
    theme_mode: Mutex<String>,
    /// Токен новой вкладки: отдельный, чтобы не раскрывать адрес панели.
    start_token: String,
    /// Копия настроек: новой вкладке нужны поисковики.
    config: Mutex<Config>,
    bookmarks: Mutex<Bookmarks>,
}

impl Default for Shared {
    fn default() -> Self {
        Self::new()
    }
}

impl Shared {
    pub fn new() -> Self {
        Self {
            log: Log::new(),
            snapshot: Mutex::new(String::new()),
            commands: Mutex::new(Vec::new()),
            last_seen: AtomicU64::new(0),
            started: Instant::now(),
            system_dark: AtomicBool::new(false),
            theme_mode: Mutex::new(theme::SYSTEM.to_string()),
            start_token: make_token(),
            config: Mutex::new(Config::default()),
            bookmarks: Mutex::new(Bookmarks::default()),
        }
    }

    pub fn set_theme(&self, mode: &str, system_dark: bool) {
        *self.theme_mode.lock().unwrap() = mode.to_string();
        self.system_dark.store(system_dark, Ordering::Relaxed);
    }

    fn shown_theme(&self) -> &'static theme::Palette {
        let mode = self.theme_mode.lock().unwrap().clone();
        theme::resolve(&mode, self.system_dark.load(Ordering::Relaxed))
    }

    fn render(&self, template: &str) -> String {
        template
            .replacen("__THEME__", self.shown_theme().id, 1)
            .replacen("/*THEME*/", &theme::css(), 1)
    }

    /// Главный поток вызывает это при запуске и после смены настроек.
    pub fn set_config(&self, config: &Config) {
        *self.config.lock().unwrap() = config.clone();
    }

    pub fn set_bookmarks(&self, bookmarks: Bookmarks) {
        *self.bookmarks.lock().unwrap() = bookmarks;
    }

    pub fn publish(&self, json: String) {
        *self.snapshot.lock().unwrap() = json;
    }

    pub fn take_commands(&self) -> Vec<Command> {
        std::mem::take(&mut *self.commands.lock().unwrap())
    }

    pub fn push_command(&self, c: Command) {
        self.commands.lock().unwrap().push(c);
    }

    fn touch(&self) {
        let ms = self.started.elapsed().as_millis() as u64;
        self.last_seen.store(ms + 1, Ordering::Relaxed);
    }

    /// Открыта ли панель прямо сейчас (опрашивала сервер за последние 5 с).
    pub fn is_active(&self) -> bool {
        let seen = self.last_seen.load(Ordering::Relaxed);
        if seen == 0 {
            return false;
        }
        let now = self.started.elapsed().as_millis() as u64 + 1;
        now.saturating_sub(seen) < 5000
    }
}

// -------------------------------------------------------------- HTTP

#[derive(Default, Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub host: String,
    pub origin: Option<String>,
    pub body: String,
}

const CSP: &str =
    "default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:";
/// Новой вкладке нужны значки сайтов из быстрых ссылок.
const START_CSP: &str = "default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: https: http:";

pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub csp: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    fn text(status: u16, msg: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "text/plain; charset=utf-8",
            csp: CSP,
            body: msg.into().into_bytes(),
        }
    }
    fn json(body: String) -> Self {
        Self {
            status: 200,
            content_type: "application/json; charset=utf-8",
            csp: CSP,
            body: body.into_bytes(),
        }
    }
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(v) => {
                        out.push(v);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(p), String::new()),
        })
        .collect()
}

fn param<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    req.query
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

/// Сравнение без раннего выхода: время не зависит от места расхождения.
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

impl Shared {
    /// Обработка одного запроса. `wake` будит главный поток браузера.
    pub fn handle(&self, token: &str, port: u16, wake: &dyn Fn(), req: &Request) -> Response {
        if req.host != format!("127.0.0.1:{port}") {
            return Response::text(403, "bad host");
        }
        if let Some(o) = &req.origin {
            if *o != format!("http://127.0.0.1:{port}") {
                return Response::text(403, "bad origin");
            }
        }
        let Some(rest) = req.path.strip_prefix('/') else {
            return Response::text(404, "not found");
        };
        // Токен сравниваем целиком и отдельно от остального пути.
        let (tok, rest) = rest.split_once('/').unwrap_or((rest, ""));
        if same(tok, &self.start_token) {
            return self.start_page(rest, wake, req);
        }
        if !same(tok, token) {
            return Response::text(404, "not found");
        }
        match (req.method.as_str(), rest) {
            ("GET", "") => Response {
                status: 200,
                content_type: "text/html; charset=utf-8",
                csp: CSP,
                body: self.render(PAGE).into_bytes(),
            },
            ("GET", "api/state") => {
                self.touch();
                wake();
                let s = self.snapshot.lock().unwrap().clone();
                Response::json(if s.is_empty() {
                    "{\"ready\":false}".into()
                } else {
                    s
                })
            }
            ("GET", "api/log") => {
                let since = param(req, "since")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0);
                Response::json(log_json(&self.log.since(since, LOG_PAGE)))
            }
            ("POST", "api/cmd") => self.command(req, wake),
            ("GET", _) | ("POST", _) => Response::text(404, "not found"),
            _ => Response::text(405, "method not allowed"),
        }
    }

    // -------------------------------------------------- новая вкладка

    fn start_json(&self) -> String {
        let config = self.config.lock().unwrap().clone();
        let engines: Vec<String> = config.engines().map(|(n, _)| json_str(n)).collect();
        let links: Vec<String> = self
            .bookmarks
            .lock()
            .unwrap()
            .links()
            .iter()
            .map(|l| {
                format!(
                    "{{\"id\":{},\"title\":{},\"url\":{}}}",
                    l.id,
                    json_str(&l.title),
                    json_str(&l.url)
                )
            })
            .collect();
        format!(
            "{{\"theme\":{},\"engine\":{},\"engines\":[{}],\"links\":[{}]}}",
            json_str(self.shown_theme().id),
            json_str(&config.search_engine),
            engines.join(","),
            links.join(",")
        )
    }

    fn start_page(&self, rest: &str, wake: &dyn Fn(), req: &Request) -> Response {
        match (req.method.as_str(), rest) {
            ("GET", "") => Response {
                status: 200,
                content_type: "text/html; charset=utf-8",
                csp: START_CSP,
                body: self.render(newtab::PAGE).into_bytes(),
            },
            ("GET", "api/state") => Response::json(self.start_json()),
            // Те же правила «адрес или поиск», что и в строке Ctrl+L.
            ("GET", "api/resolve") => {
                let template = self.config.lock().unwrap().search_template().to_string();
                match crate::parse_input(param(req, "q").unwrap_or(""), &template) {
                    Some(url) => Response::text(200, url),
                    None => Response::text(400, "пустой запрос"),
                }
            }
            ("POST", "api/cmd") => match self.start_command(wake, req) {
                Ok(()) => Response::json(self.start_json()),
                Err(e) => Response::text(400, e),
            },
            ("GET", _) | ("POST", _) => Response::text(404, "not found"),
            _ => Response::text(405, "method not allowed"),
        }
    }

    fn start_command(&self, wake: &dyn Fn(), req: &Request) -> Result<(), String> {
        let text = |name: &str| param(req, name).unwrap_or("");
        let id = || text("id").parse::<u64>().map_err(|_| "id: нужно число".to_string());
        match text("name") {
            "link_add" => self.bookmarks.lock().unwrap().add(
                text("title"),
                text("url"),
                param(req, "at").and_then(|v| v.parse().ok()),
            ),
            "link_edit" => {
                let id = id()?;
                let mut links = self.bookmarks.lock().unwrap();
                links.edit(id, text("title"), text("url"))
            }
            "link_remove" => {
                let id = id()?;
                self.bookmarks.lock().unwrap().remove(id)
            }
            "engine" => {
                let chosen = {
                    let mut config = self.config.lock().unwrap();
                    config.select_search(text("value"))?;
                    config.search_engine.clone()
                };
                // Файл настроек пишет главный поток.
                self.push_command(Command::SelectSearch(chosen));
                wake();
                Ok(())
            }
            _ => Err("неизвестная команда".into()),
        }
    }

    fn command(&self, req: &Request, wake: &dyn Fn()) -> Response {
        let Some(name) = param(req, "name") else {
            return Response::text(400, "нет параметра name");
        };
        let arg = param(req, "arg").unwrap_or("");
        let id = || arg.parse::<u64>().map_err(|_| "arg: нужно число".to_string());
        let cmds: Result<Vec<Command>, String> = match name {
            "tab_activate" => id().map(|n| vec![Command::ActivateTab(n)]),
            "tab_reload" => id().map(|n| vec![Command::ReloadTab(n)]),
            "tab_kill" => id().map(|n| vec![Command::KillTab(n)]),
            "proc_kill" => arg
                .parse::<u32>()
                .map(|n| vec![Command::KillProcess(n)])
                .map_err(|_| "arg: нужен pid".to_string()),
            "clear_cache" => Ok(vec![Command::ClearCache]),
            "clear_cookies" => Ok(vec![Command::ClearCookies]),
            "clear_storage" => Ok(vec![Command::ClearStorage]),
            "clear_all" => Ok(vec![
                Command::ClearCache,
                Command::ClearCookies,
                Command::ClearStorage,
            ]),
            "restart" => Ok(vec![Command::Restart]),
            "log_clear" => {
                self.log.clear();
                Ok(vec![])
            }
            "set" => {
                let key = param(req, "key").unwrap_or("").to_string();
                let value = param(req, "value").unwrap_or("").to_string();
                Config::default()
                    .set(&key, &value)
                    .map(|_| vec![Command::Set { key, value }])
            }
            // Наличие и повторы проверяет главный поток: настройки есть только у него.
            "search_select" => Ok(vec![Command::SelectSearch(arg.to_string())]),
            "search_remove" => Ok(vec![Command::RemoveSearch(arg.to_string())]),
            "search_add" => {
                let name = param(req, "title").unwrap_or("").trim().to_string();
                let template = param(req, "template").unwrap_or("").trim().to_string();
                Config::default()
                    .add_engine(&name, &template)
                    .map(|_| vec![Command::AddSearch { name, template }])
            }
            "set_config" => Config::parse(&req.body).map(|c| vec![Command::SetConfig(c)]),
            other => Err(format!("неизвестная команда «{other}»")),
        };
        match cmds {
            Ok(list) => {
                for c in list {
                    self.push_command(c);
                }
                wake();
                Response::text(200, "ok")
            }
            Err(e) => Response::text(400, e),
        }
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(p) = find(&buf, b"\r\n\r\n") {
            break p;
        }
        if buf.len() > MAX_HEAD {
            return None;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut req = Request {
        method,
        path: path.to_string(),
        query: parse_query(query),
        ..Request::default()
    };
    let mut content_length = 0usize;
    for line in lines {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim();
        match k.trim().to_ascii_lowercase().as_str() {
            "host" => req.host = v.to_string(),
            "origin" => req.origin = Some(v.to_string()),
            "content-length" => content_length = v.parse().ok()?,
            _ => {}
        }
    }
    if content_length > MAX_BODY {
        return None;
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);
    req.body = String::from_utf8_lossy(&body).into_owned();
    Some(req)
}

fn status_text(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Error",
    }
}

fn write_response(stream: &mut TcpStream, r: &Response) {
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: {}\r\nConnection: close\r\n\r\n",
        r.status,
        status_text(r.status),
        r.content_type,
        r.body.len(),
        r.csp
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&r.body);
    let _ = stream.flush();
}

fn serve(mut stream: TcpStream, shared: &Shared, token: &str, port: u16, wake: &dyn Fn()) {
    let response = match read_request(&mut stream) {
        Some(req) => shared.handle(token, port, wake, &req),
        None => Response::text(400, "bad request"),
    };
    write_response(&mut stream, &response);
}

/// Токен из 256 бит: `RandomState` в std инициализируется случайными ключами ОС.
fn make_token() -> String {
    let mut s = String::with_capacity(64);
    for i in 0..4u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        h.write_u32(std::process::id());
        s.push_str(&format!("{:016x}", h.finish()));
    }
    s
}

pub struct AdminServer {
    pub port: u16,
    pub token: String,
    start_token: String,
}

impl AdminServer {
    /// Адрес страницы панели.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/{}/", self.port, self.token)
    }

    /// Адрес новой вкладки.
    pub fn start_url(&self) -> String {
        format!("http://127.0.0.1:{}/{}/", self.port, self.start_token)
    }
}

/// Запускает сервер в отдельных потоках. `wake` вызывается из них и должен
/// быть потокобезопасным (например, будить цикл событий окна).
pub fn start(
    shared: Arc<Shared>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> std::io::Result<AdminServer> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let token = make_token();
    let tok = token.clone();
    let start_token = shared.start_token.clone();
    std::thread::Builder::new()
        .name("admin-http".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let shared = shared.clone();
                let wake = wake.clone();
                let tok = tok.clone();
                let _ = std::thread::Builder::new()
                    .name("admin-conn".into())
                    .spawn(move || serve(stream, &shared, &tok, port, &*wake));
            }
        })?;
    Ok(AdminServer {
        port,
        token,
        start_token,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn req(method: &str, path: &str, query: &str, body: &str) -> Request {
        Request {
            method: method.into(),
            path: path.into(),
            query: parse_query(query),
            host: "127.0.0.1:5000".into(),
            origin: None,
            body: body.into(),
        }
    }

    #[test]
    fn json_escaping() {
        assert_eq!(json_str("a\"b\\c\n\u{1}я"), "\"a\\\"b\\\\c\\n\\u0001я\"");
    }

    #[test]
    fn decoding() {
        assert_eq!(percent_decode("a%20b+c%D1%8F%zz%"), "a b cя%zz%");
        assert_eq!(percent_decode("%4"), "%4");
        let q = parse_query("name=set&key=user_agent&value=Mozilla%2F5.0+X&flag");
        assert_eq!(q[2], ("value".to_string(), "Mozilla/5.0 X".to_string()));
        assert_eq!(q[3], ("flag".to_string(), String::new()));
    }

    #[test]
    fn log_ring_and_since() {
        let l = Log::new();
        for i in 0..(LOG_CAP + 10) {
            l.push("net", 1, format!("m{i}"));
        }
        assert_eq!(l.len(), LOG_CAP);
        let all = l.since(0, usize::MAX);
        assert_eq!(all.first().unwrap().text, "m10");
        let last = all.last().unwrap().id;
        assert!(l.since(last, 10).is_empty());
        l.clear();
        assert!(l.is_empty());
        l.push("info", 0, "x");
        assert_eq!(l.since(last, 10).len(), 1);
    }

    #[test]
    fn log_truncates_on_char_boundary() {
        let l = Log::new();
        l.push("info", 0, "я".repeat(500));
        let e = &l.since(0, 1)[0];
        assert!(e.text.ends_with('…') && e.text.len() <= 604);
    }

    #[test]
    fn security_checks() {
        let s = Shared::new();
        let wake = || {};
        let tok = "secret";
        let mut r = req("GET", "/secret/api/state", "", "");
        assert_eq!(s.handle(tok, 5000, &wake, &r).status, 200);
        r.path = "/wrong/api/state".into();
        assert_eq!(s.handle(tok, 5000, &wake, &r).status, 404);
        r.path = "/api/state".into();
        assert_eq!(s.handle(tok, 5000, &wake, &r).status, 404);
        r.path = "/secret/api/state".into();
        r.host = "evil.example:5000".into();
        assert_eq!(s.handle(tok, 5000, &wake, &r).status, 403);
        r.host = "127.0.0.1:5000".into();
        r.origin = Some("https://evil.example".into());
        assert_eq!(s.handle(tok, 5000, &wake, &r).status, 403);
        r.origin = Some("http://127.0.0.1:5000".into());
        assert_eq!(s.handle(tok, 5000, &wake, &r).status, 200);
    }

    #[test]
    fn page_and_state() {
        let s = Shared::new();
        let woke = AtomicUsize::new(0);
        let wake = || {
            woke.fetch_add(1, Ordering::Relaxed);
        };
        let page = s.handle("t", 5000, &wake, &req("GET", "/t/", "", ""));
        assert_eq!(page.status, 200);
        assert!(page.content_type.starts_with("text/html"));
        assert!(!s.is_active());
        let st = s.handle("t", 5000, &wake, &req("GET", "/t/api/state", "", ""));
        assert_eq!(String::from_utf8(st.body).unwrap(), "{\"ready\":false}");
        assert!(s.is_active());
        assert_eq!(woke.load(Ordering::Relaxed), 1);
        s.publish("{\"ready\":true}".into());
        let st = s.handle("t", 5000, &wake, &req("GET", "/t/api/state", "", ""));
        assert_eq!(String::from_utf8(st.body).unwrap(), "{\"ready\":true}");
    }

    #[test]
    fn commands() {
        let s = Shared::new();
        let wake = || {};
        let post = |q: &str, body: &str| s.handle("t", 5000, &wake, &req("POST", "/t/api/cmd", q, body));
        assert_eq!(post("name=tab_kill&arg=7", "").status, 200);
        assert_eq!(post("name=tab_kill&arg=x", "").status, 400);
        assert_eq!(post("name=proc_kill&arg=4242", "").status, 200);
        assert_eq!(post("name=clear_all", "").status, 200);
        assert_eq!(post("name=set&key=cache&value=false", "").status, 200);
        assert_eq!(post("name=set&key=cache&value=maybe", "").status, 400);
        assert_eq!(post("name=set&key=nope&value=1", "").status, 400);
        assert_eq!(post("name=set_config", "cache = off\nblock_ads = false").status, 200);
        assert_eq!(post("name=set_config", "bad line").status, 400);
        assert_eq!(post("name=fly", "").status, 400);
        assert_eq!(post("", "").status, 400);
        // GET на команду запрещён: она меняла бы состояние через <img src>.
        let get = s.handle("t", 5000, &wake, &req("GET", "/t/api/cmd", "name=restart", ""));
        assert_eq!(get.status, 404);

        let cmds = s.take_commands();
        assert_eq!(cmds[0], Command::KillTab(7));
        assert_eq!(cmds[1], Command::KillProcess(4242));
        assert_eq!(&cmds[2..5], &[Command::ClearCache, Command::ClearCookies, Command::ClearStorage]);
        assert_eq!(
            cmds[5],
            Command::Set { key: "cache".into(), value: "false".into() }
        );
        match &cmds[6] {
            Command::SetConfig(c) => assert!(!c.cache && !c.block_ads),
            other => panic!("{other:?}"),
        }
        assert_eq!(cmds.len(), 7);
        assert!(s.take_commands().is_empty());
    }

    #[test]
    fn search_commands() {
        let s = Shared::new();
        let post = |q: &str| s.handle("t", 5000, &|| {}, &req("POST", "/t/api/cmd", q, ""));
        assert_eq!(post("name=search_select&arg=Google").status, 200);
        let q = "name=search_add&title=My&template=https%3A%2F%2Fa.test%2F%3Fq%3D%25s%26x%3D1";
        assert_eq!(post(q).status, 200);
        assert_eq!(post("name=search_add&title=My&template=ftp%3A%2F%2Fa").status, 400);
        assert_eq!(post("name=search_remove&arg=My").status, 200);
        assert_eq!(
            s.take_commands(),
            [
                Command::SelectSearch("Google".into()),
                Command::AddSearch { name: "My".into(), template: "https://a.test/?q=%s&x=1".into() },
                Command::RemoveSearch("My".into()),
            ]
        );
    }

    #[test]
    fn new_tab_routes() {
        let s = Shared::new();
        let t = s.start_token.clone();
        let call = |method: &str, path: &str, query: &str| {
            let r = s.handle("admin", 5000, &|| {}, &req(method, &format!("/{t}/{path}"), query, ""));
            (r.status, String::from_utf8(r.body).unwrap(), r.csp)
        };
        let (status, page, csp) = call("GET", "", "");
        assert_eq!((status, csp), (200, START_CSP));
        assert!(!page.contains("__THEME__") && !page.contains("/*THEME*/"));
        assert!(!page.contains("admin/"));

        assert_eq!(call("POST", "api/cmd", "name=link_add&title=%22x%22&url=a.test").0, 200);
        assert!(call("GET", "api/state", "").1.contains("\\\"x\\\""));
        assert_eq!(call("POST", "api/cmd", "name=link_add&url=javascript%3Aalert(1)").0, 400);
        assert_eq!(call("POST", "api/cmd", "name=link_remove&id=zz").0, 400);
        // Изменения только через POST.
        assert_eq!(call("GET", "api/cmd", "name=link_remove&id=1").0, 404);
        // Команды админ-панели по токену новой вкладки недоступны.
        assert_eq!(call("POST", "api/cmd", "name=restart").0, 400);
        assert_eq!(call("GET", "api/log", "").0, 404);
        assert!(s.take_commands().is_empty());

        assert_eq!(call("POST", "api/cmd", "name=engine&value=google").0, 200);
        assert_eq!(s.take_commands(), [Command::SelectSearch("Google".into())]);
        // Поиск сразу идёт через выбранный поисковик.
        assert_eq!(call("GET", "api/resolve", "q=a+b").1, "https://www.google.com/search?q=a+b");
        assert_eq!(call("GET", "api/resolve", "q=example.com").1, "https://example.com");
        assert_eq!(call("GET", "api/resolve", "q=").0, 400);

        let mut foreign = req("POST", &format!("/{t}/api/cmd"), "name=link_remove&id=1", "");
        foreign.origin = Some("https://evil.example".into());
        assert_eq!(s.handle("admin", 5000, &|| {}, &foreign).status, 403);
    }

    #[test]
    fn log_endpoint() {
        let s = Shared::new();
        s.log.push("block", 2, "https://x.test/a.js (трекер)");
        s.log.push("error", 2, "boom \"quoted\"");
        let r = s.handle("t", 5000, &|| {}, &req("GET", "/t/api/log", "since=1", ""));
        let body = String::from_utf8(r.body).unwrap();
        assert!(body.contains("\"id\":2") && !body.contains("\"id\":1,"));
        assert!(body.contains("boom \\\"quoted\\\""));
    }

    #[test]
    fn snapshot_json_is_well_formed() {
        let snap = Snapshot {
            uptime_secs: 5,
            cores: 8,
            theme_shown: "dark",
            self_pid: 10,
            self_cpu: 12.34,
            self_mem: 1000,
            total_mem: 2000,
            children: vec![ProcInfo { pid: 11, name: "x\"y".into(), cpu: f32::NAN, mem: 5 }],
            tabs: vec![TabInfo {
                uid: 1,
                index: 1,
                active: true,
                title: "Т".into(),
                url: "https://a.test/".into(),
                requests: 3,
                blocked: 1,
                errors: 0,
                rps: 0.5,
                age_secs: 9,
                admin: false,
            }],
            cache_entries: 4,
            blocked_total: 1,
            config: Config::default(),
            restart_needed: false,
        };
        let j = snap.to_json();
        assert!(j.starts_with("{\"ready\":true"));
        assert!(j.contains("\"cpu\":12.3"));
        assert!(j.contains("\"cpu\":0,")); // NaN превращается в 0
        assert!(j.contains("x\\\"y"));
        assert!(j.ends_with('}'));
        // Скобки сбалансированы вне строк.
        let (mut depth, mut in_str, mut esc) = (0i32, false, false);
        for c in j.chars() {
            if in_str {
                if esc { esc = false } else if c == '\\' { esc = true } else if c == '"' { in_str = false }
            } else {
                match c {
                    '"' => in_str = true,
                    '{' | '[' => depth += 1,
                    '}' | ']' => depth -= 1,
                    _ => {}
                }
            }
        }
        assert_eq!(depth, 0);
    }

    #[test]
    fn loopback_server() {
        let shared = Arc::new(Shared::new());
        let woke = Arc::new(AtomicUsize::new(0));
        let w = woke.clone();
        let srv = start(
            shared.clone(),
            Arc::new(move || {
                w.fetch_add(1, Ordering::Relaxed);
            }),
        )
        .unwrap();
        let get = |path: &str, host: Option<&str>| -> String {
            let mut c = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
            let host = host.map(String::from).unwrap_or(format!("127.0.0.1:{}", srv.port));
            write!(c, "GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
            let mut out = String::new();
            c.read_to_string(&mut out).unwrap();
            out
        };
        let ok = get(&format!("/{}/api/state", srv.token), None);
        assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
        assert!(ok.contains("{\"ready\":false}"));
        assert!(get("/nope/api/state", None).starts_with("HTTP/1.1 404"));
        assert!(get(&format!("/{}/", srv.token), Some("localhost:1")).starts_with("HTTP/1.1 403"));

        let mut c = TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
        let body = "cache = false";
        write!(
            c,
            "POST /{}/api/cmd?name=set_config HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nContent-Length: {}\r\n\r\n{}",
            srv.token, srv.port, srv.port, body.len(), body
        )
        .unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
        assert!(matches!(shared.take_commands().as_slice(), [Command::SetConfig(c)] if !c.cache));
        assert!(woke.load(Ordering::Relaxed) >= 2);
        assert_eq!(srv.url(), format!("http://127.0.0.1:{}/{}/", srv.port, srv.token));
    }

    #[test]
    fn tokens_differ_and_are_long() {
        let a = make_token();
        let b = make_token();
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }
}
