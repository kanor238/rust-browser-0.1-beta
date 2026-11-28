//! Логика без зависимостей от движка: вкладки, адресная строка, приватность,
//! настройки, фильтры запросов и админ-панель (локальный HTTP-сервер).

pub mod admin;
pub mod config;
pub mod filter;
pub mod newtab;
pub mod search;
pub mod theme;

pub use config::Config;

const TRACKERS: &[&str] = &[
    "google-analytics.com",
    "googletagmanager.com",
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "connect.facebook.net",
    "mc.yandex.ru",
    "an.yandex.ru",
    "top-fwz1.mail.ru",
    "counter.yadro.ru",
    "hotjar.com",
    "scorecardresearch.com",
    "criteo.com",
    "criteo.net",
    "taboola.com",
    "outbrain.com",
    "adnxs.com",
    "amplitude.com",
    "mixpanel.com",
    "clarity.ms",
    "analytics.tiktok.com",
];

/// Точное совпадение домена из списка или его поддомен.
pub(crate) fn host_matches(host: &str, list: &[&str]) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    list.iter()
        .any(|t| host == *t || host.strip_suffix(t).is_some_and(|p| p.ends_with('.')))
}

/// Точное совпадение домена или его поддомен.
pub fn is_tracker(host: &str) -> bool {
    host_matches(host, TRACKERS)
}

fn is_tracking_param(pair: &str) -> bool {
    let name = pair.split('=').next().unwrap_or("").to_ascii_lowercase();
    name.starts_with("utm_")
        || [
            "gclid",
            "fbclid",
            "yclid",
            "msclkid",
            "dclid",
            "igshid",
            "mc_eid",
            "_openstat",
        ]
        .contains(&name.as_str())
}

/// Убирает метки слежения, не перекодируя остальные параметры.
pub fn clean_url(url: &str) -> String {
    let (main, fragment) = match url.find('#') {
        Some(i) => url.split_at(i),
        None => (url, ""),
    };
    let Some((base, query)) = main.split_once('?') else {
        return url.to_string();
    };
    if !query.split('&').any(is_tracking_param) {
        return url.to_string();
    }
    let kept: Vec<&str> = query.split('&').filter(|p| !is_tracking_param(p)).collect();
    if kept.is_empty() {
        format!("{base}{fragment}")
    } else {
        format!("{base}?{}{fragment}", kept.join("&"))
    }
}

/// Имя из одних цифр и точек считается адресом, только если это полный IPv4.
/// Иначе «3.14» открывалось бы как сайт, а не искалось.
fn is_number_not_ip(name: &str) -> bool {
    name.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && name.parse::<std::net::Ipv4Addr>().is_err()
}

/// Превращает ввод пользователя в адрес: URL или поиск по шаблону `template`.
pub fn parse_input(input: &str, template: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let spaces = s.chars().any(char::is_whitespace);
    if !spaces && (lower.starts_with("https://") || lower.starts_with("http://")) {
        return Some(clean_url(s));
    }
    let host = s.split(['/', '?', '#']).next().unwrap_or("");
    let name = host.split(':').next().unwrap_or("");
    if !spaces && !host.contains('@') && (name == "localhost" || name == "127.0.0.1") {
        return Some(format!("http://{s}"));
    }
    if !spaces
        && !host.contains('@')
        && name.contains('.')
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !is_number_not_ip(name)
    {
        return Some(clean_url(&format!("https://{s}")));
    }
    Some(search::search_url(template, s))
}

/// Для страницы ролика YouTube возвращает чистый адрес этого ролика.
/// Адрес собирается заново из проверенного id: лишнее во внешний плеер не попадёт.
pub fn youtube_watch_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let rest = rest.split('#').next()?;
    let (host, tail) = rest.split_once('/')?;
    let (path, query) = tail.split_once('?').unwrap_or((tail, ""));
    let id = match host {
        "youtu.be" => path,
        "youtube.com" | "www.youtube.com" | "m.youtube.com" => {
            if path == "watch" {
                query.split('&').find_map(|p| p.strip_prefix("v="))?
            } else {
                path.strip_prefix("shorts/")?
            }
        }
        _ => return None,
    };
    let valid = id.len() == 11
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    valid.then(|| format!("https://www.youtube.com/watch?v={id}"))
}

/// Список вкладок. Всегда помнит активную; закрытые хранит только в памяти.
pub struct Tabs<T> {
    items: Vec<T>,
    active: usize,
}

impl<T> Default for Tabs<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            active: 0,
        }
    }
}

impl<T> Tabs<T> {
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn active_index(&self) -> usize {
        self.active
    }
    pub fn active(&self) -> Option<&T> {
        self.items.get(self.active)
    }
    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.items.iter()
    }

    pub fn push(&mut self, tab: T) {
        self.items.push(tab);
        self.active = self.items.len() - 1;
    }

    pub fn select(&mut self, i: usize) {
        if i < self.items.len() {
            self.active = i;
        }
    }

    pub fn cycle(&mut self, back: bool) {
        let n = self.items.len();
        if n > 0 {
            self.active = (self.active + if back { n - 1 } else { 1 }) % n;
        }
    }

    pub fn remove(&mut self, i: usize) -> Option<T> {
        if i >= self.items.len() {
            return None;
        }
        let tab = self.items.remove(i);
        if i < self.active || self.active >= self.items.len() {
            self.active = self.active.saturating_sub(1);
        }
        Some(tab)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trackers() {
        assert!(is_tracker("mc.yandex.ru"));
        assert!(is_tracker("WWW.Google-Analytics.com."));
        assert!(!is_tracker("yandex.ru"));
        assert!(!is_tracker("notdoubleclick.net"));
        assert!(!is_tracker("doubleclick.net.example.com"));
    }

    #[test]
    fn cleaning() {
        assert_eq!(
            clean_url("https://a.com/?utm_source=x&id=1&fbclid=2#top"),
            "https://a.com/?id=1#top"
        );
        assert_eq!(clean_url("https://a.com/?gclid=1"), "https://a.com/");
        assert_eq!(
            clean_url("https://a.com/?q=%20&&x"),
            "https://a.com/?q=%20&&x"
        );
        assert_eq!(
            clean_url("https://a.com/#?utm_source=x"),
            "https://a.com/#?utm_source=x"
        );
    }

    #[test]
    fn address() {
        let parse_input = |s: &str| super::parse_input(s, "https://duckduckgo.com/?q=%s");
        assert_eq!(parse_input("  "), None);
        assert_eq!(
            parse_input("example.com/a").unwrap(),
            "https://example.com/a"
        );
        assert_eq!(
            parse_input("localhost:8000").unwrap(),
            "http://localhost:8000"
        );
        assert_eq!(
            parse_input("кот и пёс").unwrap().split('=').next().unwrap(),
            "https://duckduckgo.com/?q"
        );
        assert_eq!(
            parse_input("a b&c").unwrap(),
            "https://duckduckgo.com/?q=a+b%26c"
        );
        assert!(
            parse_input("javascript:alert(1)")
                .unwrap()
                .starts_with("https://duckduckgo.com/")
        );
    }

    #[test]
    fn address_uses_selected_engine() {
        let t = "https://example.com/search?q=%s";
        for query in ["rust", "3.14", "999.999.999.999", "что такое node.js"] {
            assert!(
                parse_input(query, t).unwrap().starts_with("https://example.com/search?q="),
                "{query}"
            );
        }
        assert_eq!(parse_input("192.168.0.1/a", t).unwrap(), "https://192.168.0.1/a");
        assert_eq!(parse_input("https://rust-lang.org", t).unwrap(), "https://rust-lang.org");
    }

    #[test]
    fn youtube() {
        let want = Some("https://www.youtube.com/watch?v=jNQXAC9IVRw".to_string());
        for url in [
            "https://www.youtube.com/watch?v=jNQXAC9IVRw",
            "https://m.youtube.com/watch?list=x&v=jNQXAC9IVRw&t=5#a",
            "https://youtu.be/jNQXAC9IVRw?si=1",
            "https://youtube.com/shorts/jNQXAC9IVRw",
        ] {
            assert_eq!(youtube_watch_url(url), want, "{url}");
        }
        for url in [
            "https://www.youtube.com/",
            "https://www.youtube.com/watch?v=short",
            "https://www.youtube.com/watch?v=--exec=calc",
            "https://youtube.com.evil.test/watch?v=jNQXAC9IVRw",
            "http://www.youtube.com/watch?v=jNQXAC9IVRw",
        ] {
            assert_eq!(youtube_watch_url(url), None, "{url}");
        }
    }

    #[test]
    fn tabs() {
        let mut t = Tabs::default();
        for i in 0..3 {
            t.push(i);
        }
        t.select(1);
        assert_eq!(t.remove(0), Some(0));
        assert_eq!(t.active(), Some(&1));
        t.cycle(true);
        assert_eq!(t.active(), Some(&2));
        assert_eq!(t.remove(1), Some(2));
        assert_eq!(t.active(), Some(&1));
        t.remove(0);
        t.cycle(false);
        assert!(t.is_empty() && t.active().is_none());
        assert_eq!(t.remove(0), None);
    }
}
