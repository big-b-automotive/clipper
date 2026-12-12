//! Checks that the page and the backend still agree, without a browser. The browser-driven
//! counterpart is `app/tests/ui/run.mjs`; both run in CI.

use clipper_core::config::Config;
use std::{collections::BTreeSet, path::PathBuf};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let p = crate_dir().join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn config_keys() -> BTreeSet<String> {
    let v = serde_json::to_value(Config::default()).unwrap();
    v.as_object().unwrap().keys().cloned().collect()
}

/// The quoted argument at `index` of every call to `func(` in `js`.
fn quoted_args(js: &str, func: &str, index: usize) -> Vec<String> {
    let mut found = Vec::new();
    for (at, _) in js.match_indices(&format!("{func}(")) {
        // Skip definitions, such as `function sw(`.
        if js[..at].ends_with("function ") {
            continue;
        }
        let args = &js[at + func.len() + 1..];
        let end = args.find(')').unwrap_or(args.len());
        let mut quoted = args[..end].split('\'').skip(1).step_by(2);
        if let Some(q) = quoted.nth(index) {
            found.push(q.to_string());
        }
    }
    found
}

/// Names written as `cfg().name` or `c.name` (the settings page's alias for the config).
fn property_uses(js: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for prefix in ["cfg().", "c."] {
        for (at, _) in js.match_indices(prefix) {
            let before = js[..at].chars().next_back();
            if prefix == "c." && before.is_some_and(|b| b.is_alphanumeric() || b == '_' || b == '.')
            {
                continue;
            }
            let name: String = js[at + prefix.len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if name.contains('_') || name == "phrases" || name == "sensitivity" {
                out.insert(name);
            }
        }
    }
    out
}

#[test]
fn every_setting_is_on_the_settings_page_and_nothing_else_is() {
    let js = read("ui/js/settings.js");
    let keys = config_keys();

    // A setting the backend has but the page never mentions cannot be changed by anyone.
    let missing: Vec<&String> = keys
        .iter()
        .filter(|k| !js.contains(&format!("'{k}'")) && !js.contains(&format!(".{k}")))
        .collect();
    assert!(
        missing.is_empty(),
        "settings with no control in ui/js/settings.js: {missing:?}"
    );

    // A control for a setting the backend lacks is silently dropped on save, so it turns
    // itself off again. Every name the page writes must be a real setting.
    let mut used = property_uses(&js);
    for (func, index) in [
        ("sw", 1),
        ("numberInput", 1),
        ("tagList", 0),
        ("hotkeyButton", 1),
    ] {
        used.extend(quoted_args(&js, func, index));
    }
    let unknown: Vec<&String> = used.iter().filter(|k| !keys.contains(*k)).collect();
    assert!(
        unknown.is_empty(),
        "ui/js/settings.js uses settings the backend does not have: {unknown:?}"
    );
}

#[test]
fn the_policy_allows_what_the_page_loads() {
    let conf: serde_json::Value = serde_json::from_str(&read("tauri.conf.json")).unwrap();
    let csp = conf["app"]["security"]["csp"].as_str().unwrap();
    let directive = |name: &str| -> Vec<&str> {
        csp.split(';')
            .map(str::trim)
            .find_map(|d| d.strip_prefix(name))
            .map(|rest| rest.split_whitespace().collect())
            .unwrap_or_default()
    };
    let clip = "http://clip.localhost";
    let mut uses_fetch = Vec::new();
    for entry in std::fs::read_dir(crate_dir().join("ui/js"))
        .unwrap()
        .flatten()
    {
        let js = std::fs::read_to_string(entry.path()).unwrap();
        if js.contains("fetch(") || js.contains("XMLHttpRequest") {
            uses_fetch.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    // fetch is governed by connect-src, not media-src or img-src, which is easy to forget.
    if !uses_fetch.is_empty() {
        assert!(
            directive("connect-src").contains(&clip),
            "{uses_fetch:?} call fetch, but connect-src does not allow {clip}"
        );
    }
    assert!(directive("media-src").contains(&clip));
    assert!(directive("img-src").contains(&clip));

    let html = read("ui/index.html");
    assert!(
        !html.contains("onclick=") && !html.contains("style="),
        "inline handlers and styles are blocked by the policy"
    );
    for tag in html.split("<script").skip(1) {
        let head = &tag[..tag.find('>').unwrap_or(tag.len())];
        assert!(
            head.contains("src="),
            "inline scripts are blocked by the policy"
        );
    }
}

/// `app/tests/ui/default-config.json` is what the browser test starts the page with, so it has
/// to be what the backend would really send. Run with `UPDATE_UI_FIXTURE=1` to rewrite it.
#[test]
fn the_browser_test_starts_from_the_real_default_config() {
    let path = crate_dir().join("../../tests/ui/default-config.json");
    let want = serde_json::to_string_pretty(&Config::default()).unwrap() + "\n";
    if std::env::var_os("UPDATE_UI_FIXTURE").is_some() {
        std::fs::write(&path, &want).unwrap();
    }
    let have = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        have.replace("\r\n", "\n") == want,
        "app/tests/ui/default-config.json is out of date; run the tests once with UPDATE_UI_FIXTURE=1"
    );
}
