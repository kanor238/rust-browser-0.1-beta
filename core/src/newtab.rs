//! Новая вкладка: страница, быстрые ссылки и их файл.
//!
//! Страницу отдаёт тот же локальный сервер, что и админ-панель, но по своему
//! токену: со стартовой страницы нельзя узнать адрес панели.
//! Ссылки лежат в `bookmarks.tsv` рядом с `config.ini`: по строке
//! `название<Tab>адрес`.

use std::path::{Path, PathBuf};

pub const PAGE: &str = include_str!("start.html");
pub const FILE_NAME: &str = "bookmarks.tsv";
pub const MAX_LINKS: usize = 60;
const MAX_TITLE: usize = 60;
const MAX_URL: usize = 2000;

/// Набор для первого запуска, пока файла ещё нет.
const DEFAULTS: [(&str, &str); 5] = [
    ("YouTube", "https://www.youtube.com/"),
    ("Википедия", "https://ru.wikipedia.org/"),
    ("GitHub", "https://github.com/"),
    ("Яндекс", "https://ya.ru/"),
    ("Habr", "https://habr.com/"),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// Номер на время работы браузера. Позиция меняется, номер нет,
    /// поэтому две открытые вкладки не изменят чужую ссылку.
    pub id: u64,
    pub title: String,
    pub url: String,
}

/// Приводит ввод к адресу http(s). Без схемы подставляется https://.
pub fn normalize_url(input: &str) -> Result<String, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("Введите адрес сайта".into());
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("В адресе не должно быть пробелов".into());
    }
    let lower = s.to_ascii_lowercase();
    let url = if lower.starts_with("https://") || lower.starts_with("http://") {
        s.to_string()
    } else if s.contains("://") {
        return Err("Поддерживаются только адреса http и https".into());
    } else {
        format!("https://{s}")
    };
    if url.len() > MAX_URL {
        return Err("Слишком длинный адрес".into());
    }
    let rest = url.split_once("://").map_or("", |(_, r)| r);
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
    let host = authority.split(':').next().unwrap_or("");
    // Без точки это скорее опечатка или чужая схема («javascript:…»).
    let host_ok = host == "localhost" || authority.starts_with('[') || host.contains('.');
    if authority.contains('@') || !host_ok || host.starts_with('.') {
        return Err("Проверьте адрес сайта, например: example.com".into());
    }
    Ok(url)
}

/// Название из поля формы; пустое заменяется именем сайта.
fn normalize_title(title: &str, url: &str) -> String {
    let clean: String = title.chars().filter(|c| !c.is_control()).collect();
    let mut t = clean.trim().to_string();
    if t.is_empty() {
        let rest = url.split_once("://").map_or(url, |(_, r)| r);
        let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        t = host.strip_prefix("www.").unwrap_or(host).to_string();
    }
    t.chars().take(MAX_TITLE).collect()
}

#[derive(Default)]
pub struct Bookmarks {
    links: Vec<Link>,
    last_id: u64,
    /// None: только в памяти.
    path: Option<PathBuf>,
}

impl Bookmarks {
    /// Читает файл. Второе значение: предупреждение для журнала.
    /// Если часть файла не разобрана, копия сохраняется в `.bak`.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        let mut b = Bookmarks {
            path: Some(path.to_path_buf()),
            ..Self::default()
        };
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let mut bad = 0;
                for line in text.trim_start_matches('\u{feff}').lines() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let parsed = line
                        .split_once('\t')
                        .and_then(|(t, u)| Some((t, normalize_url(u).ok()?)));
                    match parsed {
                        Some((title, url)) if b.links.len() < MAX_LINKS => {
                            let title = normalize_title(title, &url);
                            b.append(title, url);
                        }
                        _ => bad += 1,
                    }
                }
                let warning = (bad > 0).then(|| {
                    let _ = std::fs::copy(path, path.with_extension("tsv.bak"));
                    format!("закладки: пропущено строк: {bad}, копия файла в .bak")
                });
                (b, warning)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                for (title, url) in DEFAULTS {
                    b.append(title.into(), url.into());
                }
                (b, None)
            }
            Err(e) => {
                // Файл есть, но не читается: не перезаписываем его.
                b.path = None;
                (b, Some(format!("закладки не прочитаны: {e}")))
            }
        }
    }

    pub fn links(&self) -> &[Link] {
        &self.links
    }

    fn append(&mut self, title: String, url: String) {
        self.last_id += 1;
        self.links.push(Link {
            id: self.last_id,
            title,
            url,
        });
    }

    fn index(&self, id: u64) -> Result<usize, String> {
        self.links
            .iter()
            .position(|l| l.id == id)
            .ok_or_else(|| "Эта ссылка уже удалена".to_string())
    }

    /// Применяет изменение и сохраняет файл. Если запись не удалась,
    /// список остаётся прежним.
    fn commit(&mut self, links: Vec<Link>) -> Result<(), String> {
        if let Some(path) = &self.path {
            save(path, &links).map_err(|e| format!("Не удалось сохранить: {e}"))?;
        }
        self.links = links;
        Ok(())
    }

    /// `at`: позиция вставки (для отмены удаления), по умолчанию в конец.
    pub fn add(&mut self, title: &str, url: &str, at: Option<usize>) -> Result<(), String> {
        if self.links.len() >= MAX_LINKS {
            return Err(format!("Можно сохранить не больше {MAX_LINKS} ссылок"));
        }
        let url = normalize_url(url)?;
        let title = normalize_title(title, &url);
        let mut links = self.links.clone();
        let id = self.last_id + 1;
        let at = at.unwrap_or(links.len()).min(links.len());
        links.insert(at, Link { id, title, url });
        self.commit(links)?;
        self.last_id = id;
        Ok(())
    }

    pub fn edit(&mut self, id: u64, title: &str, url: &str) -> Result<(), String> {
        let i = self.index(id)?;
        let url = normalize_url(url)?;
        let mut links = self.links.clone();
        links[i].title = normalize_title(title, &url);
        links[i].url = url;
        self.commit(links)
    }

    pub fn remove(&mut self, id: u64) -> Result<(), String> {
        let i = self.index(id)?;
        let mut links = self.links.clone();
        links.remove(i);
        self.commit(links)
    }
}

fn save(path: &Path, links: &[Link]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text: String = links
        .iter()
        .map(|l| format!("{}\t{}\n", l.title, l.url))
        .collect();
    // Через временный файл: сбой во время записи не обрежет список.
    let tmp = path.with_extension("tsv.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rb-links-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(FILE_NAME)
    }

    #[test]
    fn urls() {
        assert_eq!(normalize_url(" example.com/a ").unwrap(), "https://example.com/a");
        assert_eq!(normalize_url("HTTP://a.test").unwrap(), "HTTP://a.test");
        assert!(normalize_url("localhost:3000").is_ok());
        assert!(normalize_url("http://[::1]:8000/").is_ok());
        for bad in [
            "", "  ", "javascript:alert(1)", "javascript:a.b()", "data:text/html,x",
            "file:///etc/passwd", "ftp://a.test", "https://", "word", "a b.com",
            "https://user@evil.test", "https://.com",
        ] {
            assert!(normalize_url(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn titles() {
        assert_eq!(normalize_title(" a\tb\n ", "https://x.test"), "ab");
        assert_eq!(normalize_title("", "https://www.x.test/p"), "x.test");
        assert_eq!(normalize_title(&"я".repeat(100), "https://x.test").chars().count(), MAX_TITLE);
    }

    #[test]
    fn changes_survive_restart() {
        let path = temp("restart");
        let (mut b, warning) = Bookmarks::load(&path);
        assert!(warning.is_none());
        assert_eq!(b.links().len(), DEFAULTS.len());
        let first = b.links()[0].id;
        b.edit(first, "Видео", "youtube.com").unwrap();
        b.add("Свой", "a.test", Some(1)).unwrap();
        b.remove(b.links()[2].id).unwrap();
        let (again, _) = Bookmarks::load(&path);
        let view = |b: &Bookmarks| -> Vec<(String, String)> {
            b.links().iter().map(|l| (l.title.clone(), l.url.clone())).collect()
        };
        assert_eq!(view(&again), view(&b));
        assert_eq!(again.links()[1].title, "Свой");
        assert!(b.remove(999).is_err() && b.edit(999, "x", "a.test").is_err());
    }

    #[test]
    fn empty_list_stays_empty() {
        let path = temp("empty");
        let (mut b, _) = Bookmarks::load(&path);
        while let Some(id) = b.links().first().map(|l| l.id) {
            b.remove(id).unwrap();
        }
        assert!(Bookmarks::load(&path).0.links().is_empty());
    }

    #[test]
    fn broken_lines_are_backed_up() {
        let path = temp("broken");
        std::fs::write(&path, "ok\thttps://a.test\nмусор\nx\tjavascript:1\n").unwrap();
        let (b, warning) = Bookmarks::load(&path);
        assert_eq!(b.links().len(), 1);
        assert!(warning.is_some() && path.with_extension("tsv.bak").exists());
    }

    #[test]
    fn failed_save_changes_nothing() {
        let path = temp("fail");
        let (mut b, _) = Bookmarks::load(&path);
        // Каталог на месте временного файла: запись не получится.
        std::fs::create_dir_all(path.with_extension("tsv.tmp")).unwrap();
        let before = b.links().to_vec();
        assert!(b.add("x", "a.test", None).is_err());
        assert_eq!(b.links(), before);
    }

    #[test]
    fn limit() {
        let mut b = Bookmarks::default();
        for _ in 0..MAX_LINKS {
            b.add("x", "a.test", None).unwrap();
        }
        assert!(b.add("x", "a.test", None).is_err());
    }
}
