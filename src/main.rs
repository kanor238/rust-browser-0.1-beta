#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use euclid::Scale;
use rbrowser_core::admin::{self, AdminServer, Command, ProcInfo, Shared, Snapshot, TabInfo};
use rbrowser_core::config;
use rbrowser_core::filter::{Verdict, classify};
use rbrowser_core::newtab::{self, Bookmarks};
use rbrowser_core::{Config, Tabs, clean_url, parse_input, theme, youtube_watch_url};
use servo::{
    ConsoleLogLevel, CreateNewWebViewRequest, DevicePoint, EventLoopWaker, InputEvent, Key,
    KeyState, KeyboardEvent, LoadStatus, MouseButton as ServoButton, MouseButtonAction,
    MouseButtonEvent, MouseMoveEvent, NamedKey, NavigationRequest, PermissionRequest,
    RenderingContext, Servo, ServoBuilder, StorageType, Theme as PageTheme, WebResourceLoad,
    WebResourceResponse, WebView, WebViewBuilder, WebViewDelegate, WebViewPoint, WheelDelta,
    WheelEvent, WheelMode, WindowRenderingContext,
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use url::Url;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{
    Key as WinitKey, KeyCode, ModifiersState, NamedKey as WinitNamed, PhysicalKey,
};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::{Theme as WindowTheme, Window, WindowId};

/// Тема системного заголовка окна. None: следовать за ОС.
fn window_theme(mode: &str) -> Option<WindowTheme> {
    theme::palette(mode).map(|p| {
        if p.dark {
            WindowTheme::Dark
        } else {
            WindowTheme::Light
        }
    })
}

#[derive(Clone)]
struct Waker(EventLoopProxy<()>);

impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }
    fn wake(&self) {
        let _ = self.0.send_event(());
    }
}

/// Вкладка: страница движка плюс счётчики для админ-панели.
struct Tab {
    /// Стабильный номер: индекс в списке меняется, номер нет.
    uid: u64,
    view: WebView,
    requests: Cell<u32>,
    blocked: Cell<u32>,
    errors: Cell<u32>,
    prev_requests: Cell<u32>,
    rps: Cell<f32>,
    opened: Instant,
}

/// Замеры процесса браузера и его дочерних процессов.
struct Sampler {
    sys: System,
    pid: Pid,
    cores: usize,
}

impl Sampler {
    fn new() -> Self {
        Self {
            sys: System::new(),
            pid: sysinfo::get_current_pid().unwrap_or(Pid::from_u32(std::process::id())),
            cores: std::thread::available_parallelism().map_or(1, |n| n.get()),
        }
    }

    /// (CPU % от всех ядер, память процесса, вся память, дочерние процессы).
    fn sample(&mut self) -> (f32, u64, u64, Vec<ProcInfo>) {
        let kind = ProcessRefreshKind::nothing().with_cpu().with_memory();
        self.sys
            .refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
        self.sys.refresh_memory();
        let cores = self.cores as f32;
        let (cpu, mem) = self
            .sys
            .process(self.pid)
            .map_or((0.0, 0), |p| (p.cpu_usage() / cores, p.memory()));
        // Все потомки: сначала прямые дети, потом их дети и так далее.
        let mut family: HashSet<Pid> = HashSet::new();
        family.insert(self.pid);
        loop {
            let mut grew = false;
            for (pid, p) in self.sys.processes() {
                if !family.contains(pid) && p.parent().is_some_and(|pp| family.contains(&pp)) {
                    family.insert(*pid);
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let mut children: Vec<ProcInfo> = self
            .sys
            .processes()
            .iter()
            .filter(|(pid, _)| **pid != self.pid && family.contains(*pid))
            .map(|(pid, p)| ProcInfo {
                pid: pid.as_u32(),
                name: p.name().to_string_lossy().into_owned(),
                cpu: p.cpu_usage() / cores,
                mem: p.memory(),
            })
            .collect();
        children.sort_by(|a, b| b.mem.cmp(&a.mem));
        (cpu, mem, self.sys.total_memory(), children)
    }

    fn kill(&self, pid: u32) -> bool {
        self.sys
            .process(Pid::from_u32(pid))
            .is_some_and(|p| p.kill())
    }
}

/// Применяет к движку то, что можно менять на лету: кэш и User-Agent.
fn apply_prefs(cfg: &Config, default_ua: &str) {
    // Блокировку чтения снимаем до set(), иначе будет взаимная блокировка.
    let mut prefs = (*servo::prefs::get()).clone();
    prefs.network_http_cache_disabled = !cfg.cache;
    prefs.user_agent = if cfg.user_agent.is_empty() {
        default_ua.to_string()
    } else {
        cfg.user_agent.clone()
    };
    servo::prefs::set(prefs);
}

/// Переменные программного рендеринга, см. `main`.
const SOFTWARE_GL: [(&str, &str); 2] = [
    ("LIBGL_ALWAYS_SOFTWARE", "1"),
    ("ANGLE_DEFAULT_PLATFORM", "swiftshader"),
];

fn restart_app(started_hw: bool) {
    if let Ok(exe) = std::env::current_exe() {
        let mut command = std::process::Command::new(exe);
        // Новый процесс наследует окружение. Без очистки включить ускорение
        // обратно было бы нельзя. Новый запуск сам задаст их по настройкам.
        if !started_hw {
            for (name, _) in SOFTWARE_GL {
                command.env_remove(name);
            }
        }
        let _ = command.spawn();
    }
}

struct State {
    window: Window,
    servo: Servo,
    context: Rc<WindowRenderingContext>,
    tabs: RefCell<Tabs<Rc<Tab>>>,
    closed: RefCell<Vec<Url>>,
    address: RefCell<Option<String>>,
    blocked: Cell<u32>,
    // Админ-панель.
    shared: Arc<Shared>,
    config: RefCell<Config>,
    config_path: Option<PathBuf>,
    default_ua: String,
    /// Значение hw_accel при запуске: отличие от текущего значит «нужен перезапуск».
    started_hw: bool,
    admin_url: String,
    admin_port: u16,
    /// Адрес новой вкладки. Пусто: локальный сервер не запустился.
    newtab_url: String,
    next_uid: Cell<u64>,
    started: Instant,
    /// Последняя известная тема ОС.
    system_dark: Cell<bool>,
    sampler: RefCell<Sampler>,
    child_pids: RefCell<Vec<u32>>,
    last_snapshot: Cell<Option<Instant>>,
    cache_count: Cell<usize>,
    cache_at: Cell<Option<Instant>>,
    restart: Cell<bool>,
    /// Последний ролик, отданный в mpv: чтобы не открыть его дважды.
    last_video: RefCell<Option<String>>,
}

impl State {
    /// Клон дескриптора: RefCell не остаётся занятым во время вызовов Servo.
    fn active(&self) -> Option<WebView> {
        self.tabs.borrow().active().map(|t| t.view.clone())
    }

    fn all_tabs(&self) -> Vec<Rc<Tab>> {
        self.tabs.borrow().iter().cloned().collect()
    }

    fn is_active(&self, view: &WebView) -> bool {
        self.active().is_some_and(|a| a.id() == view.id())
    }

    fn tab_of(&self, view: &WebView) -> Option<Rc<Tab>> {
        self.all_tabs().into_iter().find(|t| t.view.id() == view.id())
    }

    fn tab_by_uid(&self, uid: u64) -> Option<(usize, Rc<Tab>)> {
        self.all_tabs().into_iter().enumerate().find(|(_, t)| t.uid == uid)
    }

    fn log(&self, kind: &'static str, tab: u64, text: impl Into<String>) {
        self.shared.log.push(kind, tab, text);
    }

    fn scale(&self) -> Scale<f32, servo::DeviceIndependentPixel, servo::DevicePixel> {
        Scale::new(self.window.scale_factor() as f32)
    }

    // ------------------------------------------------ темы

    fn palette(&self) -> &'static theme::Palette {
        theme::resolve(&self.config.borrow().theme, self.system_dark.get())
    }

    fn start_url(&self) -> Url {
        Url::parse(&self.newtab_url)
            .unwrap_or_else(|_| Url::parse("about:blank").expect("about:blank"))
    }

    fn is_start_url(&self, url: &str) -> bool {
        !self.newtab_url.is_empty() && url.starts_with(&self.newtab_url)
    }

    fn is_admin_url(&self, url: &str) -> bool {
        // С пустым адресом (сервер не запустился) под префикс попало бы всё.
        !self.admin_url.is_empty() && url.starts_with(&self.admin_url)
    }

    /// Сообщает странице тему (для prefers-color-scheme).
    fn theme_view(&self, view: &WebView) {
        view.notify_theme_change(if self.palette().dark {
            PageTheme::Dark
        } else {
            PageTheme::Light
        });
        self.paint_start(view);
    }

    fn paint_start(&self, view: &WebView) {
        if view.url().is_some_and(|u| self.is_start_url(u.as_str())) {
            view.evaluate_javascript(theme::apply_script(self.palette()), |_| {});
        }
    }

    /// Применяет тему ко всему: заголовок окна, админ-панель, вкладки.
    fn sync_theme(&self) {
        let mode = self.config.borrow().theme.clone();
        let wanted = window_theme(&mode);
        self.window.set_theme(wanted);
        if wanted.is_none() {
            // Пока тема задана вручную, событий о смене темы ОС нет: читаем заново.
            // Если платформа тему не сообщает, остаётся последняя известная.
            if let Some(t) = self.window.theme() {
                self.system_dark.set(t == WindowTheme::Dark);
            }
        }
        self.shared.set_theme(&mode, self.system_dark.get());
        for tab in self.all_tabs() {
            self.theme_view(&tab.view);
        }
        // Открытая панель получит новый снимок без задержки.
        self.last_snapshot.set(None);
        self.window.request_redraw();
    }

    fn system_theme_changed(&self, new: WindowTheme) {
        // При ручной теме это отклик на наш set_theme, а не смена темы ОС.
        if self.config.borrow().theme != theme::SYSTEM {
            return;
        }
        self.system_dark.set(new == WindowTheme::Dark);
        let shown = self.palette();
        self.shared.set_theme(theme::SYSTEM, self.system_dark.get());
        for tab in self.all_tabs() {
            self.theme_view(&tab.view);
        }
        self.last_snapshot.set(None);
        self.window.request_redraw();
        self.log("info", 0, format!("тема системы изменилась: {}", shown.name));
    }

    fn open(self: &Rc<Self>, url: Url) {
        let view = WebViewBuilder::new(&self.servo, self.context.clone())
            .url(url)
            .hidpi_scale_factor(self.scale())
            .delegate(self.clone())
            .build();
        self.theme_view(&view);
        let uid = self.next_uid.get();
        self.next_uid.set(uid + 1);
        self.tabs.borrow_mut().push(Rc::new(Tab {
            uid,
            view,
            requests: Cell::new(0),
            blocked: Cell::new(0),
            errors: Cell::new(0),
            prev_requests: Cell::new(0),
            rps: Cell::new(0.0),
            opened: Instant::now(),
        }));
        self.log("info", uid, "вкладка открыта");
        self.activate();
    }

    /// Открывает админ-панель или переключается на уже открытую.
    fn open_admin(self: &Rc<Self>) {
        let Ok(url) = Url::parse(&self.admin_url) else {
            self.log("error", 0, "админ-панель недоступна: сервер не запущен");
            return;
        };
        let found = self.all_tabs().iter().position(|t| {
            t.view
                .url()
                .is_some_and(|u| self.is_admin_url(u.as_str()))
        });
        match found {
            Some(i) => {
                self.tabs.borrow_mut().select(i);
                self.activate();
            }
            None => self.open(url),
        }
    }

    /// Фоновые вкладки скрываются, активная показывается.
    fn activate(&self) {
        let views: Vec<WebView> = self.all_tabs().iter().map(|t| t.view.clone()).collect();
        let active = self.active();
        for view in views {
            if active.as_ref().is_some_and(|a| a.id() == view.id()) {
                view.show();
                view.resize(self.window.inner_size());
                view.set_focused(true);
            } else {
                view.set_focused(false);
                view.hide();
            }
        }
        self.update_title();
        self.window.request_redraw();
    }

    fn update_title(&self) {
        let title = if let Some(text) = self.address.borrow().as_ref() {
            let config = self.config.borrow();
            let total = config.engines().count();
            let number = config
                .engines()
                .position(|(name, _)| name == config.search_engine)
                .map_or(1, |i| i + 1);
            // Поисковик стоит первым: конец длинного заголовка обрезается.
            format!(
                "[▾ {} {number}/{total}, ↑↓] Адрес или поиск: {text}_  (Enter / Esc)",
                config.search_engine
            )
        } else if let Some(view) = self.active() {
            let (i, n) = {
                let tabs = self.tabs.borrow();
                (tabs.active_index() + 1, tabs.len())
            };
            let name = view.page_title().unwrap_or_default();
            let url = view.url().filter(|u| u.scheme() != "data");
            // Адреса панели и новой вкладки содержат токен: в заголовок их не выводим.
            let url = url
                .map(|u| {
                    if self.is_start_url(u.as_str()) {
                        "rbrowser://newtab".to_string()
                    } else if self.is_admin_url(u.as_str()) {
                        "админ-панель".to_string()
                    } else {
                        u.to_string()
                    }
                })
                .unwrap_or_default();
            format!(
                "[{i}/{n}] {name} | {url} | заблокировано: {}",
                self.blocked.get()
            )
        } else {
            "RBrowser".into()
        };
        self.window.set_title(&title);
    }

    fn close(&self, view: &WebView) {
        let index = self
            .all_tabs()
            .iter()
            .position(|t| t.view.id() == view.id());
        let Some(index) = index else { return };
        let removed = self.tabs.borrow_mut().remove(index);
        if let Some(tab) = removed {
            if let Some(url) = tab.view.url() {
                self.closed.borrow_mut().push(url);
            }
            self.log("info", tab.uid, "вкладка закрыта");
        }
        self.activate();
    }

    /// Возвращает true, если нажатие было командой браузера.
    fn shortcut(self: &Rc<Self>, code: KeyCode, mods: ModifiersState) -> bool {
        if mods.alt_key() && !mods.control_key() {
            let Some(view) = self.active() else {
                return false;
            };
            match code {
                KeyCode::ArrowLeft if view.can_go_back() => {
                    view.go_back(1);
                }
                KeyCode::ArrowRight if view.can_go_forward() => {
                    view.go_forward(1);
                }
                _ => return false,
            }
            return true;
        }
        // Ctrl+Alt это AltGr: не перехватываем.
        if !mods.control_key() || mods.alt_key() {
            return false;
        }
        match code {
            KeyCode::KeyL if mods.shift_key() => {
                let next = theme::next_mode(&self.config.borrow().theme);
                self.edit_config(|c| c.set("theme", next));
            }
            KeyCode::KeyL => *self.address.borrow_mut() = Some(String::new()),
            KeyCode::KeyA if mods.shift_key() => self.open_admin(),
            KeyCode::KeyT if mods.shift_key() => {
                let url = self.closed.borrow_mut().pop();
                if let Some(url) = url {
                    self.open(url)
                }
            }
            KeyCode::KeyT => {
                // Ввод остаётся у страницы: курсор сразу в её поле поиска.
                *self.address.borrow_mut() = None;
                self.open(self.start_url());
            }
            KeyCode::KeyW => {
                if let Some(view) = self.active() {
                    self.close(&view)
                }
            }
            KeyCode::KeyD => {
                if let Some(url) = self.active().and_then(|v| v.url()) {
                    self.open(url)
                }
            }
            KeyCode::KeyR => {
                if let Some(view) = self.active() {
                    view.reload()
                }
            }
            KeyCode::Tab => {
                self.tabs.borrow_mut().cycle(mods.shift_key());
                self.activate();
            }
            _ => {
                const DIGITS: [KeyCode; 9] = [
                    KeyCode::Digit1,
                    KeyCode::Digit2,
                    KeyCode::Digit3,
                    KeyCode::Digit4,
                    KeyCode::Digit5,
                    KeyCode::Digit6,
                    KeyCode::Digit7,
                    KeyCode::Digit8,
                    KeyCode::Digit9,
                ];
                let Some(i) = DIGITS.iter().position(|d| *d == code) else {
                    return false;
                };
                self.tabs.borrow_mut().select(i);
                self.activate();
            }
        }
        self.update_title();
        true
    }

    fn edit_address(&self, key: &WinitKey, text: Option<&str>) {
        match key {
            WinitKey::Named(WinitNamed::Escape) => *self.address.borrow_mut() = None,
            WinitKey::Named(arrow @ (WinitNamed::ArrowUp | WinitNamed::ArrowDown)) => {
                let mut config = self.config.borrow().clone();
                config.cycle_search(*arrow == WinitNamed::ArrowUp);
                // Выбор сразу сохраняется, набранный текст остаётся.
                self.apply_config(config);
            }
            WinitKey::Named(WinitNamed::Enter) => {
                let input = self.address.borrow_mut().take().unwrap_or_default();
                let url = parse_input(&input, self.config.borrow().search_template())
                    .and_then(|s| Url::parse(&s).ok());
                if let (Some(url), Some(view)) = (url, self.active()) {
                    view.load(url);
                }
            }
            WinitKey::Named(WinitNamed::Backspace) => {
                if let Some(a) = self.address.borrow_mut().as_mut() {
                    a.pop();
                }
            }
            _ => {
                if let (Some(a), Some(t)) = (self.address.borrow_mut().as_mut(), text) {
                    a.extend(t.chars().filter(|c| !c.is_control()));
                }
            }
        }
        self.update_title();
    }

    /// В Servo нет Media Source Extensions, поэтому ролики YouTube играет mpv.
    fn play_external(&self, view: &WebView, url: &Url) {
        if !self.is_active(view) {
            return;
        }
        let video = youtube_watch_url(url.as_str());
        if *self.last_video.borrow() == video {
            return;
        }
        *self.last_video.borrow_mut() = video.clone();
        let Some(video) = video else { return };
        let uid = self.tab_of(view).map_or(0, |t| t.uid);
        match std::process::Command::new("mpv")
            .args(["--force-window=immediate", "--", video.as_str()])
            .spawn()
        {
            Ok(_) => self.log("action", uid, format!("mpv: {video}")),
            Err(e) => self.log("error", uid, format!("mpv не запустился: {e}")),
        }
    }

    // ------------------------------------------------ админ-панель

    /// Применяет новые настройки: движок, файл, журнал.
    fn apply_config(&self, new: Config) {
        let old = self.config.replace(new.clone());
        if old == new {
            return;
        }
        apply_prefs(&new, &self.default_ua);
        self.shared.set_config(&new);
        if let Some(path) = &self.config_path {
            if let Err(e) = config::save(path, &new) {
                self.log("error", 0, format!("не удалось сохранить настройки: {e}"));
            }
        }
        if old.theme != new.theme {
            self.sync_theme();
        }
        let mut changed = Vec::new();
        let (o, n) = (old.to_text(), new.to_text());
        for line in n.lines().filter(|l| !l.starts_with('#') && !o.lines().any(|x| x == *l)) {
            changed.push(line.to_string());
        }
        // При удалении строки новых строк в тексте нет.
        if changed.is_empty() {
            changed.push("удалён свой поисковик".to_string());
        }
        self.log("action", 0, format!("настройки: {}", changed.join("; ")));
    }

    /// Меняет копию настроек и применяет её, только если изменение прошло проверку.
    fn edit_config(&self, edit: impl FnOnce(&mut Config) -> Result<(), String>) {
        let mut config = self.config.borrow().clone();
        match edit(&mut config) {
            Ok(()) => {
                self.apply_config(config);
                self.update_title();
            }
            Err(e) => self.log("error", 0, e),
        }
    }

    fn process_commands(self: &Rc<Self>) {
        for command in self.shared.take_commands() {
            match command {
                Command::ActivateTab(uid) => {
                    if let Some((i, _)) = self.tab_by_uid(uid) {
                        self.tabs.borrow_mut().select(i);
                        self.activate();
                    }
                }
                Command::ReloadTab(uid) => {
                    if let Some((_, t)) = self.tab_by_uid(uid) {
                        t.view.reload();
                        self.log("action", uid, "вкладка обновлена");
                    }
                }
                Command::KillTab(uid) => {
                    if let Some((_, t)) = self.tab_by_uid(uid) {
                        let view = t.view.clone();
                        drop(t);
                        self.log("action", uid, "вкладка прибита из админ-панели");
                        self.close(&view);
                    }
                }
                Command::KillProcess(pid) => {
                    let known = self.child_pids.borrow().contains(&pid);
                    if !known {
                        self.log(
                            "error",
                            0,
                            format!("pid {pid}: это не дочерний процесс браузера"),
                        );
                    } else if self.sampler.borrow().kill(pid) {
                        self.log("action", 0, format!("процесс {pid} завершён"));
                    } else {
                        self.log("error", 0, format!("не удалось завершить процесс {pid}"));
                    }
                }
                Command::ClearCache => {
                    self.servo.network_manager().clear_cache();
                    self.cache_at.set(None);
                    self.log("action", 0, "HTTP-кэш сброшен");
                }
                Command::ClearCookies => {
                    self.servo.site_data_manager().clear_cookies(None);
                    self.log("action", 0, "куки удалены");
                }
                Command::ClearStorage => {
                    let kinds = StorageType::Local | StorageType::Session;
                    let manager = self.servo.site_data_manager();
                    let sites: Vec<String> =
                        manager.site_data(kinds).into_iter().map(|s| s.name()).collect();
                    let refs: Vec<&str> = sites.iter().map(String::as_str).collect();
                    manager.clear_site_data(&refs, kinds);
                    self.log(
                        "action",
                        0,
                        format!("localStorage и sessionStorage очищены ({} сайтов)", sites.len()),
                    );
                }
                Command::Set { key, value } => self.edit_config(|c| c.set(&key, &value)),
                Command::SetConfig(cfg) => {
                    self.apply_config(cfg);
                    self.update_title();
                }
                Command::SelectSearch(name) => self.edit_config(|c| c.select_search(&name)),
                Command::AddSearch { name, template } => {
                    self.edit_config(|c| c.add_engine(&name, &template))
                }
                Command::RemoveSearch(name) => self.edit_config(|c| c.remove_engine(&name)),
                Command::Restart => {
                    self.log("action", 0, "перезапуск браузера");
                    self.restart.set(true);
                }
            }
        }
    }

    /// Раз в секунду, пока панель открыта: замеры и снимок для страницы.
    fn tick(&self) {
        if !self.shared.is_active() {
            return;
        }
        let now = Instant::now();
        let dt = match self.last_snapshot.get() {
            Some(t) if now.duration_since(t) < Duration::from_millis(800) => return,
            Some(t) => now.duration_since(t).as_secs_f32().max(0.2),
            None => 1.0,
        };
        self.last_snapshot.set(Some(now));

        let (cpu, mem, total, children) = self.sampler.borrow_mut().sample();
        *self.child_pids.borrow_mut() = children.iter().map(|p| p.pid).collect();

        let cache_stale = self
            .cache_at
            .get()
            .is_none_or(|t| now.duration_since(t) > Duration::from_secs(4));
        if cache_stale {
            self.cache_count
                .set(self.servo.network_manager().cache_entries().len());
            self.cache_at.set(Some(now));
        }

        let active = self.tabs.borrow().active_index();
        let tabs: Vec<TabInfo> = self
            .all_tabs()
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let requests = t.requests.get();
                t.rps
                    .set(requests.saturating_sub(t.prev_requests.get()) as f32 / dt);
                t.prev_requests.set(requests);
                let url = t.view.url().filter(|u| u.scheme() != "data");
                let admin = url
                    .as_ref()
                    .is_some_and(|u| self.is_admin_url(u.as_str()));
                let start = url
                    .as_ref()
                    .is_some_and(|u| self.is_start_url(u.as_str()));
                let (title, url) = if admin {
                    ("Админ-панель".to_string(), "rbrowser://admin".to_string())
                } else if start {
                    ("Новая вкладка".to_string(), "rbrowser://newtab".to_string())
                } else {
                    (
                        t.view.page_title().unwrap_or_default(),
                        url.map(|u| u.to_string()).unwrap_or_default(),
                    )
                };
                TabInfo {
                    uid: t.uid,
                    index: i + 1,
                    active: i == active,
                    title,
                    url,
                    requests,
                    blocked: t.blocked.get(),
                    errors: t.errors.get(),
                    rps: t.rps.get(),
                    age_secs: t.opened.elapsed().as_secs(),
                    admin,
                }
            })
            .collect();

        let config = self.config.borrow().clone();
        let snapshot = Snapshot {
            uptime_secs: self.started.elapsed().as_secs(),
            cores: self.sampler.borrow().cores,
            self_pid: std::process::id(),
            self_cpu: cpu,
            self_mem: mem,
            total_mem: total,
            children,
            tabs,
            cache_entries: self.cache_count.get(),
            blocked_total: self.blocked.get(),
            restart_needed: config.hw_accel != self.started_hw,
            theme_shown: theme::resolve(&config.theme, self.system_dark.get()).id,
            config,
        };
        self.shared.publish(snapshot.to_json());
    }
}

impl WebViewDelegate for State {
    fn notify_new_frame_ready(&self, view: WebView) {
        if self.is_active(&view) {
            self.window.request_redraw()
        }
    }
    fn notify_page_title_changed(&self, _view: WebView, _title: Option<String>) {
        self.update_title();
    }
    fn notify_url_changed(&self, view: WebView, url: Url) {
        // Срабатывает и при переходах внутри YouTube без перезагрузки страницы.
        self.play_external(&view, &url);
        self.paint_start(&view);
        self.update_title();
    }
    /// Возврат «назад» и копии вкладок несут тему, с которой были созданы.
    fn notify_load_status_changed(&self, view: WebView, status: LoadStatus) {
        if status == LoadStatus::Complete {
            self.paint_start(&view);
        }
    }
    fn notify_closed(&self, view: WebView) {
        self.close(&view);
    }

    /// Блокируем только подресурсы: отмена основной страницы может подвесить вкладку.
    /// Заодно ведём счётчики вкладок и журнал сети для админ-панели.
    fn load_web_resource(&self, view: WebView, load: WebResourceLoad) {
        let request = load.request();
        let Ok(url) = Url::parse(request.url.as_str()) else {
            return;
        };
        let main = request.is_for_main_frame;
        // Запросы самой админ-панели не считаем и не блокируем.
        if url.host_str() == Some("127.0.0.1") && url.port() == Some(self.admin_port) {
            return;
        }
        let tab = self.tab_of(&view);
        let uid = tab.as_ref().map_or(0, |t| t.uid);
        if let Some(t) = &tab {
            if main {
                // Новая страница: счётчики вкладки начинаются заново.
                t.requests.set(0);
                t.blocked.set(0);
                t.errors.set(0);
                t.prev_requests.set(0);
            }
            t.requests.set(t.requests.get() + 1);
        }
        let verdict = if main {
            Verdict::Allow
        } else {
            let page_host = view.url().and_then(|u| u.host_str().map(str::to_string));
            classify(
                url.host_str().unwrap_or(""),
                url.path(),
                page_host.as_deref(),
                &self.config.borrow(),
            )
        };
        if verdict == Verdict::Allow {
            if main {
                self.log("nav", uid, url.to_string());
            } else if self.config.borrow().log_network {
                self.log("net", uid, url.to_string());
            }
            return;
        }
        self.blocked.set(self.blocked.get() + 1);
        if let Some(t) = &tab {
            t.blocked.set(t.blocked.get() + 1);
        }
        self.log("block", uid, format!("{url} [{}]", verdict.label()));
        load.intercept(WebResourceResponse::new(url))
            .cancel();
        self.update_title();
    }

    fn request_navigation(&self, view: WebView, request: NavigationRequest) {
        let cleaned = if self.config.borrow().strip_tracking_params {
            clean_url(request.url.as_str())
        } else {
            request.url.to_string()
        };
        match Url::parse(&cleaned) {
            Ok(url) if cleaned != request.url.as_str() => {
                request.deny();
                view.load(url);
            }
            _ => request.allow(),
        }
    }

    /// Консоль страницы: ошибки и предупреждения попадают в журнал панели.
    fn show_console_message(&self, view: WebView, level: ConsoleLogLevel, message: String) {
        let name = format!("{level:?}").to_ascii_lowercase();
        let kind = match name.as_str() {
            "error" => "error",
            "warn" | "warning" => "warn",
            _ => "console",
        };
        let tab = self.tab_of(&view);
        if kind == "error" {
            if let Some(t) = &tab {
                t.errors.set(t.errors.get() + 1);
            }
        }
        self.log(kind, tab.map_or(0, |t| t.uid), message);
    }

    /// Камера, микрофон, геолокация, уведомления: всегда запрет.
    fn request_permission(&self, _view: WebView, request: PermissionRequest) {
        request.deny();
    }

    /// Всплывающие окна не открываются.
    fn request_create_new(&self, _parent: WebView, _request: CreateNewWebViewRequest) {}
}

struct App {
    waker: Waker,
    state: Option<Rc<State>>,
    mods: ModifiersState,
    cursor: DevicePoint,
    shared: Arc<Shared>,
    admin: Option<AdminServer>,
    config: Config,
    config_path: Option<PathBuf>,
}

impl App {
    fn send(&self, event: InputEvent) {
        if let Some(view) = self.state.as_ref().and_then(|s| s.active()) {
            view.notify_input_event(event);
        }
    }
    fn point(&self) -> WebViewPoint {
        WebViewPoint::Device(self.cursor)
    }
}

fn page_key(key: &WinitKey) -> Option<Key> {
    Some(match key {
        WinitKey::Character(c) => Key::Character(c.to_string()),
        WinitKey::Named(n) => match n {
            WinitNamed::Space => Key::Character(" ".into()),
            WinitNamed::Enter => Key::Named(NamedKey::Enter),
            WinitNamed::Tab => Key::Named(NamedKey::Tab),
            WinitNamed::Backspace => Key::Named(NamedKey::Backspace),
            WinitNamed::Delete => Key::Named(NamedKey::Delete),
            WinitNamed::Escape => Key::Named(NamedKey::Escape),
            WinitNamed::ArrowUp => Key::Named(NamedKey::ArrowUp),
            WinitNamed::ArrowDown => Key::Named(NamedKey::ArrowDown),
            WinitNamed::ArrowLeft => Key::Named(NamedKey::ArrowLeft),
            WinitNamed::ArrowRight => Key::Named(NamedKey::ArrowRight),
            WinitNamed::Home => Key::Named(NamedKey::Home),
            WinitNamed::End => Key::Named(NamedKey::End),
            WinitNamed::PageUp => Key::Named(NamedKey::PageUp),
            WinitNamed::PageDown => Key::Named(NamedKey::PageDown),
            _ => return None,
        },
        _ => return None,
    })
}

impl ApplicationHandler<()> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let window = event_loop
            .create_window(
                Window::default_attributes()
                    .with_title("RBrowser")
                    .with_theme(window_theme(&self.config.theme)),
            )
            .expect("window");
        let context = Rc::new(
            WindowRenderingContext::new(
                event_loop.display_handle().expect("display handle"),
                window.window_handle().expect("window handle"),
                window.inner_size(),
            )
            .expect("rendering context"),
        );
        context.make_current().expect("OpenGL context");
        let servo = ServoBuilder::default()
            .event_loop_waker(Box::new(self.waker.clone()))
            .build();
        // Настройки применяются после build(): он выставляет свои значения по умолчанию.
        let default_ua = servo::prefs::get().user_agent.clone();
        apply_prefs(&self.config, &default_ua);
        let (admin_url, admin_port) = self
            .admin
            .as_ref()
            .map_or((String::new(), 0), |a| (a.url(), a.port));
        let newtab_url = self
            .admin
            .as_ref()
            .map_or(String::new(), |a| a.start_url());
        self.shared.set_config(&self.config);
        let system_dark = event_loop.system_theme().map_or_else(
            || window.theme() == Some(WindowTheme::Dark),
            |t| t == WindowTheme::Dark,
        );
        let state = Rc::new(State {
            window,
            servo,
            context,
            tabs: RefCell::default(),
            closed: RefCell::default(),
            address: RefCell::default(),
            blocked: Cell::new(0),
            shared: self.shared.clone(),
            config: RefCell::new(self.config.clone()),
            config_path: self.config_path.clone(),
            default_ua,
            started_hw: self.config.hw_accel,
            admin_url,
            admin_port,
            newtab_url,
            next_uid: Cell::new(1),
            started: Instant::now(),
            system_dark: Cell::new(system_dark),
            sampler: RefCell::new(Sampler::new()),
            child_pids: RefCell::default(),
            last_snapshot: Cell::new(None),
            cache_count: Cell::new(0),
            cache_at: Cell::new(None),
            restart: Cell::new(false),
            last_video: RefCell::default(),
        });
        state.sync_theme();
        state.open(state.start_url());
        self.state = Some(state);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, _event: ()) {
        if let Some(state) = &self.state {
            state.servo.spin_event_loop();
            state.process_commands();
            state.tick();
            if state.restart.get() {
                restart_app(state.started_hw);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(state) = self.state.clone() else {
            return;
        };
        state.servo.spin_event_loop();
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::ThemeChanged(new) => state.system_theme_changed(new),
            WindowEvent::RedrawRequested => {
                if let Some(view) = state.active() {
                    view.paint();
                    state.context.present();
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(view) = state.active() {
                    view.resize(size)
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                let views: Vec<WebView> = state.all_tabs().iter().map(|t| t.view.clone()).collect();
                for view in views {
                    view.set_hidpi_scale_factor(state.scale())
                }
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = DevicePoint::new(position.x as f32, position.y as f32);
                self.send(InputEvent::MouseMove(MouseMoveEvent::new(self.point())));
            }
            WindowEvent::MouseInput {
                state: pressed,
                button,
                ..
            } => {
                let button = match button {
                    MouseButton::Left => ServoButton::Primary,
                    MouseButton::Right => ServoButton::Secondary,
                    MouseButton::Middle => ServoButton::Auxiliary,
                    _ => return,
                };
                let action = match pressed {
                    ElementState::Pressed => MouseButtonAction::Down,
                    ElementState::Released => MouseButtonAction::Up,
                };
                self.send(InputEvent::MouseButton(MouseButtonEvent::new(
                    action,
                    button,
                    self.point(),
                )));
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x as f64 * 76.0, y as f64 * 76.0),
                    MouseScrollDelta::PixelDelta(p) => (p.x, p.y),
                };
                let delta = WheelDelta {
                    x,
                    y,
                    z: 0.0,
                    mode: WheelMode::DeltaPixel,
                };
                self.send(InputEvent::Wheel(WheelEvent::new(delta, self.point())));
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let down = event.state == ElementState::Pressed;
                if down {
                    // Физические клавиши: сочетания работают и в русской раскладке.
                    if let PhysicalKey::Code(code) = event.physical_key {
                        if state.shortcut(code, self.mods) {
                            if state.tabs.borrow().is_empty() {
                                event_loop.exit()
                            }
                            return;
                        }
                    }
                }
                if state.address.borrow().is_some() {
                    if down {
                        state.edit_address(&event.logical_key, event.text.as_deref())
                    }
                    return;
                }
                // Модификаторы странице пока не передаются: иначе Ctrl+C напечатает "c".
                if self.mods.control_key() && !self.mods.alt_key() {
                    return;
                }
                if let Some(key) = page_key(&event.logical_key) {
                    let key_state = if down { KeyState::Down } else { KeyState::Up };
                    self.send(InputEvent::Keyboard(KeyboardEvent::from_state_and_key(
                        key_state, key,
                    )));
                }
            }
            _ => {}
        }
    }
}

fn main() {
    // Настройки читаем первыми: аппаратное ускорение задаётся до старта потоков.
    let config_path = config::config_path();
    let (cfg, cfg_error) = match &config_path {
        Some(p) => match config::load(p) {
            Ok(c) => (c, None),
            Err(e) => (Config::default(), Some(e)),
        },
        None => (Config::default(), None),
    };
    if !cfg.hw_accel {
        // Программный рендеринг: Mesa и ANGLE. Работает не на каждой сборке.
        // SAFETY: других потоков ещё нет.
        unsafe {
            for (name, value) in SOFTWARE_GL {
                std::env::set_var(name, value);
            }
        }
    }
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("crypto provider");
    let event_loop = EventLoop::<()>::with_user_event()
        .build()
        .expect("event loop");

    let shared = Arc::new(Shared::new());
    shared.log.push("info", 0, "RBrowser запущен");
    if let Some(p) = &config_path {
        let (bookmarks, warning) = Bookmarks::load(&p.with_file_name(newtab::FILE_NAME));
        shared.set_bookmarks(bookmarks);
        if let Some(w) = warning {
            shared.log.push("error", 0, w);
        }
    }
    if let Some(e) = cfg_error {
        // Первое же изменение перезапишет файл: сохраняем копию с поисковиками.
        if let Some(p) = &config_path {
            let _ = std::fs::copy(p, p.with_extension("ini.bak"));
        }
        shared
            .log
            .push("error", 0, format!("файл настроек не прочитан, взяты значения по умолчанию: {e}"));
    }
    // Mutex нужен, чтобы замыкание было Sync независимо от версии winit.
    let proxy = Mutex::new(event_loop.create_proxy());
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if let Ok(p) = proxy.lock() {
            let _ = p.send_event(());
        }
    });
    let admin = match admin::start(shared.clone(), wake) {
        Ok(a) => Some(a),
        Err(e) => {
            shared
                .log
                .push("error", 0, format!("сервер админ-панели не запущен: {e}"));
            None
        }
    };

    let mut app = App {
        waker: Waker(event_loop.create_proxy()),
        state: None,
        mods: ModifiersState::empty(),
        cursor: DevicePoint::new(0.0, 0.0),
        shared,
        admin,
        config: cfg,
        config_path,
    };
    event_loop.run_app(&mut app).expect("run");
}
