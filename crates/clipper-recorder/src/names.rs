//! Picks the display name of a detected game. Pure apart from reading small launcher files,
//! and every read failure just falls through to the next source.

use std::path::{Path, PathBuf};

/// Executables that many different games share, so only the window title tells them apart.
const SHARED_HOSTS: &[&str] = &[
    "hl2.exe",
    "cod.exe",
    "javaw.exe",
    "java.exe",
    "dosbox.exe",
    "retroarch.exe",
    "scummvm.exe",
    "ppsspp.exe",
    "mame.exe",
];
const MAX_TITLE: usize = 60;
/// Launcher manifests are tiny; anything bigger is not one.
const MAX_FILE: u64 = 1 << 20;
const MAX_FILES: usize = 4000;

pub struct Probe<'a> {
    /// Lowercase file name.
    pub exe: &'a str,
    pub path: &'a Path,
    pub title: &'a str,
    /// `%ProgramData%`, where Epic keeps its manifests.
    pub program_data: Option<PathBuf>,
}

/// Best name first: window title for shared hosts, Steam, Epic, the exe's own product name,
/// then the file name without `.exe`. `product` is only called when needed (it reads the exe).
pub fn resolve(p: &Probe, product: impl FnOnce() -> Option<String>) -> String {
    let stem = p
        .path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    shared_host_title(p.exe, p.title, &stem)
        .or_else(|| steam_name(p.path))
        .or_else(|| p.program_data.as_deref().and_then(|d| epic_name(d, p.path)))
        .or_else(|| {
            product()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(stem)
}

fn shared_host_title(exe: &str, title: &str, stem: &str) -> Option<String> {
    if !SHARED_HOSTS.contains(&exe) {
        return None;
    }
    let name = title.split(" - ").next()?.trim();
    let sane = !name.is_empty()
        && name.chars().count() <= MAX_TITLE
        && !name.eq_ignore_ascii_case(stem)
        && !name.eq_ignore_ascii_case(exe);
    sane.then(|| name.to_string())
}

fn files(dir: &Path, ext: &str, prefix: &str) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            n.starts_with(prefix) && n.ends_with(ext)
        })
        .map(|e| e.path())
        .take(MAX_FILES)
        .collect()
}

fn read_small(p: &Path) -> Option<String> {
    if std::fs::metadata(p).ok()?.len() > MAX_FILE {
        return None;
    }
    Some(String::from_utf8_lossy(&std::fs::read(p).ok()?).into_owned())
}

/// `...\steamapps\common\<dir>\...` -> `name` of the appmanifest whose `installdir` is `<dir>`.
fn steam_name(path: &Path) -> Option<String> {
    let comps: Vec<_> = path.components().collect();
    let at = comps.windows(3).position(|w| {
        let s = |i: usize| w[i].as_os_str().to_string_lossy().to_lowercase();
        s(0) == "steamapps" && s(1) == "common"
    })?;
    let dir = comps
        .get(at + 2)?
        .as_os_str()
        .to_string_lossy()
        .into_owned();
    // The exe itself may sit directly in `common`.
    if comps.len() == at + 3 {
        return None;
    }
    let steamapps: PathBuf = comps[..=at].iter().collect();
    files(&steamapps, ".acf", "appmanifest_")
        .iter()
        .filter_map(|f| read_small(f))
        .find_map(|text| {
            let kv = acf_values(&text);
            let get = |k: &str| kv.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
            let install = get("installdir")?;
            let name = get("name")?;
            (install.eq_ignore_ascii_case(&dir) && !name.trim().is_empty())
                .then(|| name.trim().to_string())
        })
}

/// The `"key" "value"` lines of a Valve text file. Keys are lowercased; sections and
/// anything odd are skipped.
fn acf_values(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut q = quoted(line).into_iter();
            Some((q.next()?.to_lowercase(), q.next()?))
        })
        .collect()
}

/// The quoted strings of one line, with `\"` and `\\` unescaped.
fn quoted(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (&mut cur, c) {
            (None, '"') => cur = Some(String::new()),
            (Some(s), '\\') => match chars.next() {
                Some('n') => s.push('\n'),
                Some(o) => s.push(o),
                None => break,
            },
            (Some(_), '"') => out.extend(cur.take()),
            (Some(s), c) => s.push(c),
            _ => {}
        }
    }
    out
}

/// `%ProgramData%\Epic\EpicGamesLauncher\Data\Manifests\*.item` whose `InstallLocation`
/// contains the exe.
fn epic_name(program_data: &Path, exe: &Path) -> Option<String> {
    let dir = program_data
        .join("Epic")
        .join("EpicGamesLauncher")
        .join("Data")
        .join("Manifests");
    let exe = norm(exe);
    files(&dir, ".item", "")
        .iter()
        .filter_map(|f| read_small(f))
        .filter_map(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .find_map(|v| {
            let loc = norm(Path::new(v.get("InstallLocation")?.as_str()?));
            let name = v.get("DisplayName")?.as_str()?.trim();
            // On a path-component boundary: `C:\Games\Foo` must not claim `C:\Games\FooBar`.
            let inside =
                !loc.is_empty() && exe.strip_prefix(&loc).is_some_and(|r| r.starts_with('\\'));
            (inside && !name.is_empty()).then(|| name.to_string())
        })
}

fn norm(p: &Path) -> String {
    p.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn probe<'a>(exe: &'a str, path: &'a Path, title: &'a str, pd: Option<&Path>) -> Probe<'a> {
        Probe {
            exe,
            path,
            title,
            program_data: pd.map(Path::to_path_buf),
        }
    }

    #[test]
    fn shared_hosts_use_the_title_up_to_the_first_dash() {
        let p = Path::new(r"C:\Games\hl2.exe");
        let n = |t| resolve(&probe("hl2.exe", p, t, None), || Some("Valve".into()));
        assert_eq!(n("Portal - Direct3D 9"), "Portal");
        assert_eq!(n("Half-Life 2"), "Half-Life 2");
        // Not sane: empty, the exe name, too long. Falls through to the product name.
        assert_eq!(n(""), "Valve");
        assert_eq!(n("hl2"), "Valve");
        assert_eq!(n(&"x".repeat(80)), "Valve");
        // An ordinary exe ignores its title.
        let q = Path::new(r"C:\Games\hades.exe");
        assert_eq!(
            resolve(&probe("hades.exe", q, "Hades - 1", None), || None),
            "hades"
        );
    }

    #[test]
    fn steam_manifest_gives_the_name() {
        let d = tempfile::tempdir().unwrap();
        let apps = d.path().join("SteamLibrary").join("steamapps");
        fs::create_dir_all(apps.join("common").join("Yakuza Kiwami 2")).unwrap();
        fs::write(
            apps.join("appmanifest_1.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"1\"\n\t\"name\"\t\t\"Other\"\n\t\"installdir\"\t\t\"Other Dir\"\n}\n",
        )
        .unwrap();
        fs::write(
            apps.join("appmanifest_2.acf"),
            "\"AppState\"\r\n{\r\n  \"name\"   \"Yakuza Kiwami 2\"\r\n  \"installdir\" \"yakuza kiwami 2\"\r\n}\r\n",
        )
        .unwrap();
        fs::write(apps.join("appmanifest_3.acf"), b"\xff\xfe junk \" \"").unwrap();
        let exe = apps
            .join("common")
            .join("Yakuza Kiwami 2")
            .join("bin")
            .join("k2.exe");
        assert_eq!(
            resolve(&probe("k2.exe", &exe, "", None), || None),
            "Yakuza Kiwami 2"
        );
        // No matching manifest: the product name.
        let other = apps.join("common").join("Nothing").join("n.exe");
        assert_eq!(
            resolve(&probe("n.exe", &other, "", None), || Some("N Game".into())),
            "N Game"
        );
        // Escapes and a missing folder never fail.
        assert_eq!(quoted(r#""a\"b" "c\\d""#), [r#"a"b"#, r"c\d"]);
        assert_eq!(
            steam_name(Path::new(r"Z:\nowhere\steamapps\common\X\x.exe")),
            None
        );
    }

    #[test]
    fn epic_manifest_matches_on_a_component_boundary() {
        let d = tempfile::tempdir().unwrap();
        let m = d.path().join("Epic/EpicGamesLauncher/Data/Manifests");
        fs::create_dir_all(&m).unwrap();
        fs::write(
            m.join("a.item"),
            r#"{"DisplayName":"Foo Game","InstallLocation":"C:\\Games\\Foo"}"#,
        )
        .unwrap();
        fs::write(m.join("b.item"), "not json").unwrap();
        let pd = Some(d.path());
        let inside = Path::new(r"c:\games\foo\bin\Win64\foo.exe");
        assert_eq!(
            resolve(&probe("foo.exe", inside, "", pd), || None),
            "Foo Game"
        );
        let sibling = Path::new(r"C:\Games\FooBar\foo.exe");
        assert_eq!(resolve(&probe("foo.exe", sibling, "", pd), || None), "foo");
        // No ProgramData at all.
        assert_eq!(resolve(&probe("foo.exe", inside, "", None), || None), "foo");
    }

    #[test]
    fn falls_back_to_product_then_stem() {
        let p = Path::new(r"C:\x\Game.exe");
        assert_eq!(
            resolve(&probe("game.exe", p, "", None), || Some(
                "  Pretty Name ".into()
            )),
            "Pretty Name"
        );
        assert_eq!(
            resolve(&probe("game.exe", p, "", None), || Some("  ".into())),
            "Game"
        );
    }
}
