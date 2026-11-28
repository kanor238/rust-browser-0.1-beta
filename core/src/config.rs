//! Настройки браузера. Формат файла: строки `ключ = значение`, `#` в начале
//! строки это комментарий. Сюда не попадают история и куки, только переключатели.

use std::path::{Path, PathBuf};

use crate::search::{self, BUILTIN, CustomEngine};
use crate::theme;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Блокировать подресурсы с трекеров.
    pub block_trackers: bool,
    /// Блокировать подресурсы с рекламных доменов.
    pub block_ads: bool,
    /// Блокировать сторонние скрипты (запросы к `*.js` не с домена страницы).
    pub block_scripts: bool,
    /// Вырезать utm_*, fbclid, gclid и т. п. из адресов переходов.
    pub strip_tracking_params: bool,
    /// HTTP-кэш включён.
    pub cache: bool,
    /// Аппаратное ускорение (действует после перезапуска).
    pub hw_accel: bool,
    /// Писать сетевые запросы в журнал админ-панели.
    pub log_network: bool,
    /// Свой User-Agent. Пусто: значение по умолчанию.
    pub user_agent: String,
    /// Тема оформления: id из `theme::modes()`.
    pub theme: String,
    /// Название выбранного поисковика: встроенного или своего.
    pub search_engine: String,
    /// Свои поисковики в порядке добавления.
    pub custom_engines: Vec<CustomEngine>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            block_trackers: true,
            block_ads: true,
            block_scripts: false,
            strip_tracking_params: true,
            cache: true,
            hw_accel: true,
            log_network: true,
            user_agent: String::new(),
            theme: theme::SYSTEM.to_string(),
            search_engine: search::DEFAULT.to_string(),
            custom_engines: Vec::new(),
        }
    }
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Some(true),
        "false" | "off" | "no" | "0" => Some(false),
        _ => None,
    }
}

impl Config {
    fn slot(&mut self, key: &str) -> Option<&mut bool> {
        Some(match key {
            "block_trackers" => &mut self.block_trackers,
            "block_ads" => &mut self.block_ads,
            "block_scripts" => &mut self.block_scripts,
            "strip_tracking_params" => &mut self.strip_tracking_params,
            "cache" => &mut self.cache,
            "hw_accel" => &mut self.hw_accel,
            "log_network" => &mut self.log_network,
            _ => return None,
        })
    }

    /// Все поисковики: (название, шаблон). Сначала встроенные, потом свои.
    pub fn engines(&self) -> impl Iterator<Item = (&str, &str)> {
        BUILTIN.into_iter().chain(
            self.custom_engines
                .iter()
                .map(|e| (e.name.as_str(), e.template.as_str())),
        )
    }

    /// Шаблон выбранного поисковика.
    pub fn search_template(&self) -> &str {
        self.engines()
            .find(|(name, _)| *name == self.search_engine)
            .map_or(BUILTIN[2].1, |(_, template)| template)
    }

    pub fn select_search(&mut self, name: &str) -> Result<(), String> {
        let found = self
            .engines()
            .find(|(n, _)| search::same_name(n, name))
            .map(|(n, _)| n.to_string());
        let Some(found) = found else {
            return Err(format!("нет поисковика «{}»", name.trim()));
        };
        self.search_engine = found;
        Ok(())
    }

    /// Выбирает следующий или предыдущий поисковик по кругу.
    pub fn cycle_search(&mut self, back: bool) {
        let names: Vec<String> = self.engines().map(|(n, _)| n.to_string()).collect();
        let n = names.len();
        let current = names.iter().position(|x| *x == self.search_engine).unwrap_or(0);
        self.search_engine = names[(current + if back { n - 1 } else { 1 }) % n].clone();
    }

    pub fn add_engine(&mut self, name: &str, template: &str) -> Result<(), String> {
        let (name, template) = (name.trim(), template.trim());
        search::validate_name(name)?;
        search::validate_template(template)?;
        if self.engines().any(|(n, _)| search::same_name(n, name)) {
            return Err(format!("поисковик «{name}» уже есть"));
        }
        if self.custom_engines.len() >= search::MAX_CUSTOM {
            return Err(format!("своих поисковиков не больше {}", search::MAX_CUSTOM));
        }
        self.custom_engines.push(CustomEngine {
            name: name.to_string(),
            template: template.to_string(),
        });
        Ok(())
    }

    /// Удаляет свой поисковик. Если он был выбран, выбирается поисковик по умолчанию.
    pub fn remove_engine(&mut self, name: &str) -> Result<(), String> {
        let Some(i) = self
            .custom_engines
            .iter()
            .position(|e| search::same_name(&e.name, name))
        else {
            return Err(format!("нет своего поисковика «{}»", name.trim()));
        };
        let removed = self.custom_engines.remove(i);
        if self.search_engine == removed.name {
            self.search_engine = search::DEFAULT.to_string();
        }
        Ok(())
    }

    /// Меняет один параметр. Ошибка содержит понятное пользователю описание.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let key = key.trim();
        let value = value.trim();
        if key == "search_engine" {
            return self.select_search(value);
        }
        if key == "custom_engine" {
            let Some((name, template)) = value.split_once('|') else {
                return Err("custom_engine: нужно «Название | шаблон»".into());
            };
            return self.add_engine(name, template);
        }
        if key == "theme" {
            let Some((id, _)) = theme::modes().find(|(id, _)| id.eq_ignore_ascii_case(value)) else {
                let all: Vec<&str> = theme::modes().map(|(id, _)| id).collect();
                return Err(format!("theme: нужно одно из: {}", all.join(", ")));
            };
            self.theme = id.to_string();
            return Ok(());
        }
        if key == "user_agent" {
            if value.chars().any(char::is_control) || value.len() > 300 {
                return Err("user_agent: управляющие символы или длина больше 300".into());
            }
            self.user_agent = value.to_string();
            return Ok(());
        }
        let Some(slot) = self.slot(key) else {
            return Err(format!("неизвестный параметр «{key}»"));
        };
        let Some(b) = parse_bool(value) else {
            return Err(format!("{key}: нужно true или false, а не «{value}»"));
        };
        *slot = b;
        Ok(())
    }

    /// Разбирает текст файла. Параметры, которых нет в тексте, берутся по умолчанию.
    pub fn parse(text: &str) -> Result<Config, String> {
        let mut cfg = Config::default();
        // Выбор проверяется в конце: свой поисковик может быть описан ниже.
        let mut selected: Option<(usize, &str)> = None;
        for (i, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let n = i + 1;
            let Some((k, v)) = line.split_once('=') else {
                return Err(format!("строка {n}: нет знака «=»"));
            };
            if k.trim() == "search_engine" {
                selected = Some((n, v));
                continue;
            }
            cfg.set(k, v).map_err(|e| format!("строка {n}: {e}"))?;
        }
        if let Some((n, name)) = selected {
            cfg.select_search(name)
                .map_err(|e| format!("строка {n}: {e}"))?;
        }
        Ok(cfg)
    }

    /// Текст для редактора и файла.
    pub fn to_text(&self) -> String {
        fn b(v: bool) -> &'static str {
            if v { "true" } else { "false" }
        }
        let mut text = format!(
            "# RBrowser: настройки. Переключатели: true или false.\n\
             # Блокировать подресурсы с трекеров\n\
             block_trackers = {}\n\
             # Блокировать подресурсы с рекламных доменов\n\
             block_ads = {}\n\
             # Блокировать сторонние скрипты (по расширению .js)\n\
             block_scripts = {}\n\
             # Вырезать utm_*, fbclid, gclid из адресов переходов\n\
             strip_tracking_params = {}\n\
             # HTTP-кэш\n\
             cache = {}\n\
             # Аппаратное ускорение (после перезапуска)\n\
             hw_accel = {}\n\
             # Журнал сетевых запросов в админ-панели\n\
             log_network = {}\n\
             # Свой User-Agent, пусто: по умолчанию\n\
             user_agent = {}\n",
            b(self.block_trackers),
            b(self.block_ads),
            b(self.block_scripts),
            b(self.strip_tracking_params),
            b(self.cache),
            b(self.hw_accel),
            b(self.log_network),
            self.user_agent
        );
        text.push_str(&format!(
            "# Поисковик: Google, Яндекс, DuckDuckGo, Bing или название своего\n\
             search_engine = {}\n\
             # Свои поисковики, по строке на каждый:\n\
             # custom_engine = Название | https://example.com/search?q=%s\n",
            self.search_engine
        ));
        for e in &self.custom_engines {
            text.push_str(&format!("custom_engine = {} | {}\n", e.name, e.template));
        }
        text.push_str(&format!(
            "# Тема: system, light, dark, sand, mint, ocean, plum\n\
             theme = {}\n",
            self.theme
        ));
        text
    }
}

/// Где лежит файл настроек: `%APPDATA%\rbrowser\config.ini` в Windows,
/// иначе `$XDG_CONFIG_HOME/rbrowser/config.ini` или `~/.config/rbrowser/config.ini`.
pub fn config_path() -> Option<PathBuf> {
    let base = if let Some(p) = std::env::var_os("APPDATA") {
        PathBuf::from(p)
    } else if let Some(p) = std::env::var_os("XDG_CONFIG_HOME") {
        PathBuf::from(p)
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(".config")
    };
    Some(base.join("rbrowser").join("config.ini"))
}

/// Читает файл. Нет файла: значения по умолчанию. Битый файл: ошибка.
pub fn load(path: &Path) -> Result<Config, String> {
    match std::fs::read_to_string(path) {
        // Блокнот может добавить в начало файла метку BOM.
        Ok(text) => Config::parse(text.trim_start_matches('\u{feff}')),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn save(path: &Path, cfg: &Config) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    // Через временный файл: сбой во время записи не обрежет настройки.
    let tmp = path.with_extension("ini.tmp");
    std::fs::write(&tmp, cfg.to_text()).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let mut c = Config::default();
        c.block_scripts = true;
        c.cache = false;
        c.user_agent = "Mozilla/5.0 (X11) Test=1".into();
        assert_eq!(Config::parse(&c.to_text()).unwrap(), c);
    }

    #[test]
    fn defaults_for_missing() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
        let c = Config::parse("# x\n\n cache = off \n").unwrap();
        assert!(!c.cache && c.block_trackers);
    }

    #[test]
    fn errors_have_line_numbers() {
        let e = Config::parse("cache = true\nfoo = 1\n").unwrap_err();
        assert!(e.starts_with("строка 2"), "{e}");
        let e = Config::parse("cache true").unwrap_err();
        assert!(e.starts_with("строка 1"), "{e}");
        let e = Config::parse("cache = maybe").unwrap_err();
        assert!(e.contains("true или false"), "{e}");
    }

    #[test]
    fn search_selection_and_custom_engines() {
        let mut c = Config::default();
        assert_eq!(c.search_template(), "https://duckduckgo.com/?q=%s");
        c.select_search("яндекс").unwrap();
        assert_eq!(c.search_engine, "Яндекс");
        c.add_engine(" Мой ", "https://example.com/search?q=%s&a=b|c").unwrap();
        assert!(c.add_engine("мой", "https://x.test/%s").is_err());
        assert!(c.add_engine("google", "https://x.test/%s").is_err());
        assert!(c.add_engine("a|b", "https://x.test/%s").is_err());
        c.select_search("МОЙ").unwrap();
        assert_eq!(c.search_template(), "https://example.com/search?q=%s&a=b|c");
        assert_eq!(Config::parse(&c.to_text()).unwrap(), c);
        assert!(c.remove_engine("Google").is_err());
        c.remove_engine("мой").unwrap();
        assert_eq!(c.search_engine, "DuckDuckGo");
        assert!(c.custom_engines.is_empty());
    }

    #[test]
    fn search_cycle_wraps() {
        let mut c = Config::default();
        c.select_search("Google").unwrap();
        c.cycle_search(true);
        assert_eq!(c.search_engine, "Bing");
        c.cycle_search(false);
        assert_eq!(c.search_engine, "Google");
    }

    #[test]
    fn search_parsing() {
        let c = Config::parse("search_engine = x\ncustom_engine = X | https://x.test/?q=%s\n").unwrap();
        assert_eq!(c.search_engine, "X");
        let e = Config::parse("cache = true\nsearch_engine = nope").unwrap_err();
        assert!(e.starts_with("строка 2"), "{e}");
        let e = Config::parse("custom_engine = X | ftp://x/%s").unwrap_err();
        assert!(e.starts_with("строка 1"), "{e}");
        // Старый файл без новых строк читается как раньше.
        assert_eq!(Config::parse("cache = off").unwrap().search_engine, "DuckDuckGo");
    }

    #[test]
    fn survives_restart() {
        let dir = std::env::temp_dir().join(format!("rbrowser-test-{}", std::process::id()));
        let path = dir.join("config.ini");
        let mut c = Config::default();
        c.add_engine("Свой", "https://example.com/search?q=%s").unwrap();
        c.select_search("Свой").unwrap();
        save(&path, &Config::default()).unwrap();
        save(&path, &c).unwrap();
        assert_eq!(load(&path).unwrap(), c);
        std::fs::write(&path, format!("\u{feff}{}", c.to_text())).unwrap();
        assert_eq!(load(&path).unwrap(), c);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn theme_is_saved() {
        let mut c = Config::default();
        assert_eq!(c.theme, "system");
        c.set("theme", "Ocean").unwrap();
        assert_eq!(Config::parse(&c.to_text()).unwrap().theme, "ocean");
        assert!(c.set("theme", "neon").is_err());
        assert_eq!(c.theme, "ocean");
        // Файл от прошлой версии читается: тема системная.
        assert_eq!(Config::parse("cache = off").unwrap().theme, "system");
    }

    #[test]
    fn user_agent_validation() {
        let mut c = Config::default();
        assert!(c.set("user_agent", "a\nb").is_err());
        assert!(c.set("user_agent", &"x".repeat(301)).is_err());
        assert!(c.set("user_agent", "  Custom/1.0 ").is_ok());
        assert_eq!(c.user_agent, "Custom/1.0");
    }
}
