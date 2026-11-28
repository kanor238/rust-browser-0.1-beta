//! Темы оформления. Это единственное место в проекте, где заданы цвета:
//! стартовая страница и админ-панель берут отсюда CSS-переменные.
//!
//! Новая тема: добавить палитру в `PALETTES`. Новый цвет: добавить поле
//! через макрос `palette!`, затем использовать `var(--имя-поля)`.

macro_rules! palette {
    ($($field:ident => $css:literal),+ $(,)?) => {
        pub struct Palette {
            /// Значение для config.ini и атрибута data-theme.
            pub id: &'static str,
            pub name: &'static str,
            pub dark: bool,
            $(pub $field: &'static str,)+
        }

        impl Palette {
            fn css(&self) -> String {
                let mut s = format!(
                    "[data-theme=\"{}\"]{{color-scheme:{};",
                    self.id,
                    if self.dark { "dark" } else { "light" }
                );
                $(s.push_str(&format!("--{}:{};", $css, self.$field));)+
                s.push_str("}\n");
                s
            }
        }
    };
}

palette! {
    bg => "bg", panel => "panel", panel2 => "panel2", hover => "hover",
    line => "line", line_strong => "line-strong",
    text => "text", muted => "muted",
    accent => "accent", on_accent => "on-accent",
    ok => "ok", warn => "warn", err => "err", on_err => "on-err", special => "special",
    warn_bg => "warn-bg", console => "console",
    shadow => "shadow", ico_light => "ico-light", ico_text => "ico-text",
}

/// «Системная»: не палитра, а выбор между светлой и тёмной по теме ОС.
pub const SYSTEM: &str = "system";
pub const SYSTEM_NAME: &str = "Системная";

pub const PALETTES: [Palette; 6] = [
    Palette {
        id: "light", name: "Светлая", dark: false,
        bg: "#eef0f4", panel: "#f9fafb", panel2: "#e9ecf1", hover: "#dfe3ea",
        line: "#d8dde5", line_strong: "#b7bfcc",
        text: "#232833", muted: "#525b6b",
        accent: "#2c5cc5", on_accent: "#f9fafb",
        ok: "#17693f", warn: "#855100", err: "#b3261e", on_err: "#fdf7f6", special: "#7040a8",
        warn_bg: "#f7ecd4", console: "#f4f5f8",
        shadow: "0 1px 2px rgba(30,40,60,.06),0 4px 14px rgba(30,40,60,.07)",
        ico_light: "76%", ico_text: "#1b2130",
    },
    Palette {
        id: "dark", name: "Тёмная", dark: true,
        bg: "#181b21", panel: "#20242c", panel2: "#292e38", hover: "#323845",
        line: "#333a46", line_strong: "#4a5364",
        text: "#e3e6ec", muted: "#a3acbb",
        accent: "#7aa7f7", on_accent: "#111a2c",
        ok: "#6fd3a0", warn: "#e9b665", err: "#f28b85", on_err: "#2a1110", special: "#c4a1ee",
        warn_bg: "#362d1b", console: "#15181d",
        shadow: "0 1px 2px rgba(0,0,0,.28),0 6px 18px rgba(0,0,0,.24)",
        ico_light: "74%", ico_text: "#141922",
    },
    Palette {
        id: "sand", name: "Песочная", dark: false,
        bg: "#f1ebe0", panel: "#faf6ee", panel2: "#ece4d5", hover: "#e3d9c6",
        line: "#ddd2bd", line_strong: "#c0b196",
        text: "#33291d", muted: "#665843",
        accent: "#944a1c", on_accent: "#fdf8f0",
        ok: "#3f6212", warn: "#7c4a03", err: "#a8281c", on_err: "#fdf6f2", special: "#77408a",
        warn_bg: "#f4e4bf", console: "#f6f1e7",
        shadow: "0 1px 2px rgba(80,60,30,.07),0 4px 14px rgba(80,60,30,.08)",
        ico_light: "76%", ico_text: "#2b2115",
    },
    Palette {
        id: "mint", name: "Мятная", dark: false,
        bg: "#e6f0ec", panel: "#f5faf8", panel2: "#ddebe5", hover: "#d0e3db",
        line: "#cbded6", line_strong: "#a3c2b5",
        text: "#18302a", muted: "#456158",
        accent: "#0c6b58", on_accent: "#f2fbf8",
        ok: "#1d6b34", warn: "#7d5100", err: "#ab2a2f", on_err: "#fdf5f5", special: "#664599",
        warn_bg: "#f1ebcb", console: "#eef6f3",
        shadow: "0 1px 2px rgba(15,70,55,.07),0 4px 14px rgba(15,70,55,.08)",
        ico_light: "76%", ico_text: "#10261f",
    },
    Palette {
        id: "ocean", name: "Океан", dark: true,
        bg: "#0f1d2a", panel: "#162736", panel2: "#1e3244", hover: "#273e53",
        line: "#284055", line_strong: "#3d5b75",
        text: "#dce9f2", muted: "#9bb3c6",
        accent: "#5cc8d6", on_accent: "#08242b",
        ok: "#72d6a8", warn: "#eabd6c", err: "#f5918e", on_err: "#2b1012", special: "#bfa8f0",
        warn_bg: "#33301f", console: "#0c1823",
        shadow: "0 1px 2px rgba(0,8,16,.3),0 6px 18px rgba(0,8,16,.28)",
        ico_light: "74%", ico_text: "#0b1c28",
    },
    Palette {
        id: "plum", name: "Сливовая", dark: true,
        bg: "#1e1926", panel: "#282132", panel2: "#322a3e", hover: "#3d334c",
        line: "#3e344c", line_strong: "#594a6d",
        text: "#ebe4f2", muted: "#b6a8c6",
        accent: "#c3a0f5", on_accent: "#221338",
        ok: "#82d4a6", warn: "#eaba74", err: "#f59299", on_err: "#2d0f14", special: "#f0a0cf",
        warn_bg: "#3b2e25", console: "#19141f",
        shadow: "0 1px 2px rgba(8,2,16,.3),0 6px 18px rgba(8,2,16,.28)",
        ico_light: "76%", ico_text: "#1d1429",
    },
];

/// Все режимы для переключателя: (id, название).
pub fn modes() -> impl Iterator<Item = (&'static str, &'static str)> {
    std::iter::once((SYSTEM, SYSTEM_NAME)).chain(PALETTES.iter().map(|p| (p.id, p.name)))
}

pub fn palette(id: &str) -> Option<&'static Palette> {
    PALETTES.iter().find(|p| p.id == id)
}

/// Какую палитру показывать при выбранном режиме и теме ОС.
/// Неизвестный режим ведёт себя как «системная».
pub fn resolve(mode: &str, system_dark: bool) -> &'static Palette {
    palette(mode).unwrap_or(&PALETTES[usize::from(system_dark)])
}

/// Следующий режим по кругу.
pub fn next_mode(current: &str) -> &'static str {
    let ids: Vec<&'static str> = modes().map(|(id, _)| id).collect();
    let i = ids.iter().position(|id| *id == current).unwrap_or(0);
    ids[(i + 1) % ids.len()]
}

/// CSS-переменные всех палитр. Светлая заодно служит значением по умолчанию.
pub fn css() -> String {
    let mut s: String = PALETTES.iter().map(Palette::css).collect();
    s = s.replacen("[data-theme=\"light\"]", ":root,[data-theme=\"light\"]", 1);
    s
}

/// Перекрашивает уже открытую стартовую страницу без перезагрузки.
pub fn apply_script(theme: &Palette) -> String {
    format!("document.documentElement.setAttribute('data-theme','{}')", theme.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(hex: &str) -> f64 {
        let n = u32::from_str_radix(&hex[1..], 16).unwrap();
        let channel = |shift: u32| {
            let c = f64::from((n >> shift) & 255) / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    fn ratio(a: &str, b: &str) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// WCAG: основной текст от 7:1, остальные надписи от 4.5:1.
    #[test]
    fn contrast() {
        let mut bad = Vec::new();
        for p in &PALETTES {
            let mut check = |what: &str, fg: &str, bg: &str, min: f64| {
                let r = ratio(fg, bg);
                if r < min {
                    bad.push(format!("{} {what} на {bg}: {r:.2} < {min}", p.id));
                }
            };
            for bg in [p.bg, p.panel, p.panel2, p.hover, p.console] {
                check("text", p.text, bg, 7.0);
            }
            for bg in [p.bg, p.panel, p.panel2, p.console] {
                check("muted", p.muted, bg, 4.5);
            }
            for (name, c) in [("accent", p.accent), ("ok", p.ok), ("warn", p.warn), ("err", p.err), ("special", p.special)] {
                for bg in [p.panel, p.console] {
                    check(name, c, bg, 4.5);
                }
            }
            check("err button", p.err, p.panel2, 4.5);
            check("banner", p.warn, p.warn_bg, 4.5);
            check("on-accent", p.on_accent, p.accent, 4.5);
            check("on-err", p.on_err, p.err, 4.5);
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn seven_modes() {
        assert_eq!(modes().count(), 7);
        assert_eq!(resolve(SYSTEM, false).id, "light");
        assert_eq!(resolve(SYSTEM, true).id, "dark");
        assert_eq!(resolve("mint", true).id, "mint");
        let mut m = SYSTEM;
        for _ in 0..7 {
            m = next_mode(m);
        }
        assert_eq!(m, SYSTEM);
    }
}
