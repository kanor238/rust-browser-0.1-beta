//! Поисковые системы: встроенный список, проверка своих шаблонов и сборка адреса.
//! В шаблоне `%s` заменяется на закодированный запрос.

/// Поисковик по умолчанию.
pub const DEFAULT: &str = "DuckDuckGo";

/// Встроенные поисковики: (название, шаблон).
pub const BUILTIN: [(&str, &str); 4] = [
    ("Google", "https://www.google.com/search?q=%s"),
    ("Яндекс", "https://yandex.ru/search/?text=%s"),
    (DEFAULT, "https://duckduckgo.com/?q=%s"),
    ("Bing", "https://www.bing.com/search?q=%s"),
];

pub const MAX_CUSTOM: usize = 30;
const MAX_NAME: usize = 40;
const MAX_TEMPLATE: usize = 500;

/// Поисковик, добавленный пользователем.
#[derive(Clone, Debug, PartialEq)]
pub struct CustomEngine {
    pub name: String,
    pub template: String,
}

/// Названия сравниваются без учёта регистра, в том числе русские.
pub fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(format!("название: от 1 до {MAX_NAME} символов"));
    }
    // «|» разделяет название и шаблон в файле настроек.
    if name.contains('|') || name.chars().any(char::is_control) {
        return Err("название: нельзя «|» и управляющие символы".into());
    }
    Ok(())
}

pub fn validate_template(template: &str) -> Result<(), String> {
    if template.len() > MAX_TEMPLATE {
        return Err(format!("шаблон длиннее {MAX_TEMPLATE} байт"));
    }
    if template.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("шаблон: пробелы и управляющие символы запрещены".into());
    }
    let lower = template.to_ascii_lowercase();
    let Some(scheme) = ["https://", "http://"]
        .into_iter()
        .find(|s| lower.starts_with(s))
    else {
        return Err("шаблон должен начинаться с https:// или http://".into());
    };
    let rest = &template[scheme.len()..];
    let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if authority.is_empty() || authority.starts_with(':') || authority.contains('@') {
        return Err("шаблон: неверный адрес сайта".into());
    }
    // Иначе запрос пользователя мог бы менять сам сайт.
    if authority.contains("%s") {
        return Err("шаблон: %s нельзя ставить в имя сайта".into());
    }
    if !tail.contains("%s") {
        return Err("в шаблоне нет %s (место для запроса)".into());
    }
    Ok(())
}

fn encode(s: &str, space: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => space.to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Подставляет запрос во все `%s`. Пробел: `+` в параметрах, `%20` в пути и после `#`.
pub fn search_url(template: &str, query: &str) -> String {
    let mut parts = template.split("%s");
    let mut url = parts.next().unwrap_or("").to_string();
    for part in parts {
        let in_query = url.contains('?') && !url.contains('#');
        // Закодированный запрос не содержит «?» и «#», проверка выше остаётся верной.
        url.push_str(&encode(query, if in_query { "+" } else { "%20" }));
        url.push_str(part);
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_are_valid() {
        for (name, template) in BUILTIN {
            assert!(validate_name(name).is_ok(), "{name}");
            assert!(validate_template(template).is_ok(), "{template}");
        }
    }

    #[test]
    fn templates() {
        for ok in [
            "https://example.com/search?q=%s",
            "http://localhost:8080/%s",
            "HTTPS://a.test/#q=%s",
        ] {
            assert!(validate_template(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "example.com/?q=%s",
            "javascript:alert('%s')",
            "file:///%s",
            "https://example.com/",
            "https://%s",
            "https://%s.example.com/?q=%s",
            "https:///?q=%s",
            "https://user@evil.test/?q=%s",
            "https://a.test/?q= %s",
            "https://a.test/\n?q=%s",
        ] {
            assert!(validate_template(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn urls() {
        assert_eq!(
            search_url("https://a.test/?q=%s&x=1", "a b&c#d%s"),
            "https://a.test/?q=a+b%26c%23d%25s&x=1"
        );
        assert_eq!(
            search_url("https://a.test/wiki/%s?again=%s", "a b"),
            "https://a.test/wiki/a%20b?again=a+b"
        );
        assert_eq!(
            search_url("https://a.test/?x#find/%s", "a b"),
            "https://a.test/?x#find/a%20b"
        );
    }
}
