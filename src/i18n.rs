//! The UI, tray and worker threads share one language preference.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{LazyLock, atomic::{AtomicBool, Ordering}},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Vi,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Auto,
    #[default]
    En,
    Vi,
}

static VI_ACTIVE: AtomicBool = AtomicBool::new(false);

fn from_locale(locale: &str) -> Lang {
    if locale.split('-').next().is_some_and(|s| s.eq_ignore_ascii_case("vi")) {
        Lang::Vi
    } else {
        Lang::En
    }
}

fn windows_language() -> Lang {
    let mut buf = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH, including the terminator.
    let n = unsafe {
        windows_sys::Win32::Globalization::GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32)
    };
    if n <= 1 { return Lang::En; }
    from_locale(&String::from_utf16_lossy(&buf[..n as usize - 1]))
}

pub fn activate(choice: Language) {
    let lang = match choice {
        Language::Auto => windows_language(),
        Language::En => Lang::En,
        Language::Vi => Lang::Vi,
    };
    VI_ACTIVE.store(lang == Lang::Vi, Ordering::Relaxed);
}

#[cfg(test)]
thread_local! { pub(crate) static TEST_VI: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

fn vietnamese() -> bool {
    #[cfg(test)]
    if TEST_VI.get() { return true; }
    VI_ACTIVE.load(Ordering::Relaxed)
}

type Catalog = BTreeMap<&'static str, String>;
static EN: LazyLock<Catalog> = LazyLock::new(|| serde_json::from_str(include_str!("../assets/i18n/en.json")).unwrap());
static VI: LazyLock<Catalog> = LazyLock::new(|| serde_json::from_str(include_str!("../assets/i18n/vi.json")).unwrap());

fn lookup<'a>(catalog: &'a Catalog, key: &'a str) -> &'a str {
    catalog.get(key).or_else(|| EN.get(key)).map_or(key, String::as_str)
}

pub fn t(key: &'static str) -> &'static str {
    lookup(if vietnamese() { &VI } else { &EN }, key)
}

pub fn matches(key: &str, value: &str) -> bool {
    [&*EN, &*VI].iter().any(|cat| cat.get(key).is_some_and(|s| s == value))
}

// Older caches contain rendered labels rather than message IDs.
pub fn relocalize(value: &str) -> String {
    let other = if vietnamese() { &EN } else { &VI };
    for (&key, template) in other.range("quota."..).take_while(|(key, _)| key.starts_with("quota.")) {
        if template == value { return t(key).into(); }
        // Codex window lengths and HTTP errors can contain a numeric argument.
        if let Some((prefix, rest)) = template.split_once('{')
            && let Some((name, suffix)) = rest.split_once('}')
            && let Some(n) = value.strip_prefix(prefix).and_then(|v| v.strip_suffix(suffix))
            && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) {
            return interpolate(t(key), &[(name, n.into())]);
        }
    }
    if matches("main.snapshot", value) { return t("main.snapshot").into(); }
    value.into()
}

pub fn profile_label(value: &str) -> String {
    if matches("providers.agy.unknown", value) { return t("providers.agy.unknown").into(); }
    for catalog in [&*EN, &*VI] {
        if let Some(prefix) = catalog["providers.key"].strip_suffix("{tail}")
            && let Some(tail) = value.strip_prefix(prefix) {
            return interpolate(t("providers.key"), &[("tail", tail.into())]);
        }
    }
    value.to_owned()
}

// Parse only the template: braces in user-supplied names are literal.
pub fn interpolate(mut template: &str, args: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(template.len());
    while let Some((prefix, rest)) = template.split_once('{') {
        let Some((key, tail)) = rest.split_once('}') else { break };
        out.push_str(prefix);
        if let Some((_, value)) = args.iter().find(|(name, _)| *name == key) {
            out.push_str(value);
        } else {
            out.push('{');
            out.push_str(key);
            out.push('}');
        }
        template = tail;
    }
    out.push_str(template);
    out
}

macro_rules! tr {
    ($key:expr $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::i18n::interpolate($crate::i18n::t($key), &[$((stringify!($name), ($value).to_string())),*])
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogs_have_matching_keys_and_parameters() {
        fn parameters(s: &str) -> Vec<&str> {
            let mut names: Vec<_> = s.split('{').skip(1).map(|part| part.split_once('}').unwrap().0).collect();
            assert_eq!(names.len(), s.matches('}').count());
            names.sort();
            names
        }
        assert_eq!(EN.keys().collect::<Vec<_>>(), VI.keys().collect::<Vec<_>>());
        for (&key, en) in EN.iter() {
            assert!(!en.trim().is_empty() && !VI[key].trim().is_empty(), "{key}");
            assert_eq!(parameters(en), parameters(&VI[key]), "{key}");
        }
    }

    #[test]
    fn fallback_and_literal_arguments() {
        assert_eq!(lookup(&Catalog::new(), "app.language"), "Language");
        assert_eq!(lookup(&VI, "missing.key"), "missing.key");
        assert_eq!(interpolate("{a}/{b}", &[("a","{b}".into()),("b","ok".into())]), "{b}/ok");
    }

    #[test]
    fn cached_labels_follow_the_selected_language() {
        let vi = interpolate(&VI["quota.codex.hours"], &[("hours", "12".into())]);
        assert_eq!(relocalize(&vi), "12 hours");
        assert_eq!(relocalize(&VI["quota.codex.week"]), "Weekly");
        assert_eq!(profile_label(&VI["providers.agy.unknown"]), EN["providers.agy.unknown"]);
        assert_eq!(profile_label("Example {name}"), "Example {name}");
    }

    #[test]
    fn english_default_and_windows_locale() {
        let old: crate::settings::AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.language, Language::En);
        assert_eq!(from_locale("vi-VN"), Lang::Vi);
        assert_eq!(from_locale("en-VN"), Lang::En);
        assert_eq!(from_locale(""), Lang::En);
    }

    fn visit_sources(check: &impl Fn(&std::path::Path, &str)) {
        fn visit(dir: &std::path::Path, check: &impl Fn(&std::path::Path, &str)) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(&path, check);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    check(&path, &std::fs::read_to_string(&path).unwrap());
                }
            }
        }
        visit(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), check);
    }

    #[test]
    fn all_literal_translation_keys_exist() {
        // A misspelled key can be missing from both catalogs.
        visit_sources(&|path, src| {
            let src = src.split("#[cfg(test)]").next().unwrap();
            for marker in ["t(", "translate(", "tr!(", "i18n::matches("] {
                for (pos, _) in src.match_indices(marker) {
                    if src[..pos].ends_with(|c: char| c.is_alphanumeric() || c == '_') { continue; }
                    let tail = src[pos + marker.len()..].trim_start();
                    if let Some((key, _)) = tail.strip_prefix('"').and_then(|s| s.split_once('"')) {
                        assert!(EN.contains_key(key), "{}: missing {key}", path.display());
                    }
                }
            }
        });
    }

    #[test]
    fn no_hardcoded_vietnamese_in_src() {
        visit_sources(&|path, src| {
            for (i, line) in src.lines().enumerate() {
                assert!(!line.chars().any(|c| matches!(c as u32,
                    0xc0..=0xd6 | 0xd8..=0xf6 | 0xf8..=0xff | 0x102..=0x103 |
                    0x110..=0x111 | 0x128..=0x129 | 0x168..=0x169 | 0x1a0..=0x1a1 |
                    0x1af..=0x1b0 | 0x300..=0x36f | 0x1ea0..=0x1ef9
                )), "{}:{}", path.display(), i + 1);
            }
        });
    }
}
