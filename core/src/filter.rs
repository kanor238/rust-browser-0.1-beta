//! Решение «пропустить или заблокировать» для подресурса.

use crate::config::Config;
use crate::{host_matches, is_tracker};

const ADS: &[&str] = &[
    "adservice.google.com",
    "pagead2.googlesyndication.com",
    "amazon-adsystem.com",
    "adform.net",
    "rubiconproject.com",
    "pubmatic.com",
    "openx.net",
    "casalemedia.com",
    "33across.com",
    "moatads.com",
    "advertising.com",
    "smartadserver.com",
    "adsrvr.org",
    "adcolony.com",
    "ads.yahoo.com",
    "yabs.yandex.ru",
    "adfox.ru",
    "adriver.ru",
    "begun.ru",
    "ad.mail.ru",
    "tns-counter.ru",
    "teads.tv",
    "media.net",
    "revcontent.com",
    "mgid.com",
];

/// Двухуровневые зоны, где «сайт» это три метки, а не две.
const TWO_LEVEL: &[&str] = &[
    "co.uk", "org.uk", "ac.uk", "gov.uk", "com.au", "net.au", "org.au", "co.jp", "co.nz", "co.in",
    "co.kr", "co.za", "com.br", "com.tr", "com.cn", "com.mx", "com.ua", "com.ru", "msk.ru",
    "spb.ru",
];

pub fn is_ad(host: &str) -> bool {
    host_matches(host, ADS)
}

/// Грубое определение «сайта» (eTLD+1) без списка публичных суффиксов.
pub fn site_of(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.parse::<std::net::IpAddr>().is_ok() {
        return host;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    if n <= 2 {
        return host.clone();
    }
    let last_two = labels[n - 2..].join(".");
    let take = if TWO_LEVEL.contains(&last_two.as_str()) {
        3
    } else {
        2
    };
    labels[n.saturating_sub(take)..].join(".")
}

/// Сторонний ли запрос относительно страницы. Без страницы: не сторонний.
pub fn third_party(request_host: &str, page_host: Option<&str>) -> bool {
    match page_host {
        Some(p) => site_of(request_host) != site_of(p),
        None => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Tracker,
    Ad,
    Script,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Allow => "allow",
            Verdict::Tracker => "трекер",
            Verdict::Ad => "реклама",
            Verdict::Script => "сторонний скрипт",
        }
    }
}

fn is_script_path(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".js") || p.ends_with(".mjs")
}

/// Основной документ сюда передавать не нужно: его не блокируем никогда.
pub fn classify(host: &str, path: &str, page_host: Option<&str>, cfg: &Config) -> Verdict {
    if cfg.block_trackers && is_tracker(host) {
        return Verdict::Tracker;
    }
    if cfg.block_ads && is_ad(host) {
        return Verdict::Ad;
    }
    if cfg.block_scripts && is_script_path(path) && third_party(host, page_host) {
        return Verdict::Script;
    }
    Verdict::Allow
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ads() {
        assert!(is_ad("ad.mail.ru"));
        assert!(is_ad("x.pubmatic.com."));
        assert!(!is_ad("mail.ru"));
        assert!(!is_ad("notpubmatic.com"));
    }

    #[test]
    fn sites() {
        assert_eq!(site_of("www.example.com"), "example.com");
        assert_eq!(site_of("a.b.example.co.uk"), "example.co.uk");
        assert_eq!(site_of("example.com"), "example.com");
        assert_eq!(site_of("127.0.0.1"), "127.0.0.1");
        assert!(!third_party("cdn.example.com", Some("www.example.com")));
        assert!(third_party("cdn.other.com", Some("www.example.com")));
        assert!(!third_party("cdn.other.com", None));
    }

    #[test]
    fn classify_respects_config() {
        let mut c = Config::default();
        assert_eq!(
            classify("mc.yandex.ru", "/m.js", Some("a.com"), &c),
            Verdict::Tracker
        );
        assert_eq!(classify("ad.mail.ru", "/x", Some("a.com"), &c), Verdict::Ad);
        assert_eq!(
            classify("cdn.b.com", "/lib.js", Some("a.com"), &c),
            Verdict::Allow
        );
        c.block_scripts = true;
        assert_eq!(
            classify("cdn.b.com", "/lib.JS", Some("a.com"), &c),
            Verdict::Script
        );
        assert_eq!(
            classify("static.a.com", "/lib.js", Some("a.com"), &c),
            Verdict::Allow
        );
        assert_eq!(
            classify("cdn.b.com", "/pic.png", Some("a.com"), &c),
            Verdict::Allow
        );
        c.block_trackers = false;
        c.block_ads = false;
        assert_eq!(
            classify("mc.yandex.ru", "/x", Some("a.com"), &c),
            Verdict::Allow
        );
    }
}
