//! Start with Windows: the `Clipper` value of the per-user Run key. It always names the
//! recorder next to the running program (never the window), quoted. Both the tray menu and
//! the window use this, so they cannot disagree.
//!
//! Every function that touches the registry takes the key path, so tests can use a throwaway
//! key instead of the real one.

use std::path::{Path, PathBuf};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
            REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW,
            RegQueryValueExW, RegSetValueExW,
        },
    },
    core::{HSTRING, PCWSTR},
};

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const VALUE: &str = "Clipper";
const RECORDER: &str = "clipper-recorder.exe";

/// The recorder that sits beside the running program.
pub fn sibling_recorder() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join(RECORDER))
}

/// Is autostart on for this copy? Needs the real Run key.
pub fn enabled() -> bool {
    sibling_recorder().is_some_and(|exe| enabled_in(RUN_KEY, &exe))
}

pub fn set(on: bool) -> anyhow::Result<()> {
    let exe =
        sibling_recorder().ok_or_else(|| anyhow::anyhow!("cannot find the program folder"))?;
    set_in(RUN_KEY, &exe, on)
}

/// On means the value names `exe` and `exe` exists: a leftover from a deleted or moved copy
/// counts as off, so the switch never claims something that cannot happen.
pub fn enabled_in(key: &str, exe: &Path) -> bool {
    read(key).is_some_and(|v| points_at(&v, exe)) && exe.is_file()
}

pub fn set_in(key: &str, exe: &Path, on: bool) -> anyhow::Result<()> {
    if on {
        write(key, &format!("\"{}\"", exe.display()))
    } else {
        delete(key)
    }
}

/// Does the command line `value` run `exe`? Quotes optional, case ignored like Windows paths.
fn points_at(value: &str, exe: &Path) -> bool {
    let v = value.trim();
    let target = match v.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(""),
        None => v,
    };
    let norm = |s: &str| s.replace('/', "\\").to_lowercase();
    !target.is_empty() && norm(target) == norm(&exe.to_string_lossy())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read(key: &str) -> Option<String> {
    // SAFETY: the key handle is closed on every path; the buffer outlives the query.
    unsafe {
        let mut k = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            None,
            KEY_READ,
            &mut k,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        let name = wide(VALUE);
        let (mut ty, mut len) = (REG_VALUE_TYPE(0), 0u32);
        let probe = RegQueryValueExW(
            k,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut ty),
            None,
            Some(&mut len),
        );
        let mut out = None;
        if probe == ERROR_SUCCESS && ty == REG_SZ && (2..64 * 1024).contains(&len) {
            let mut buf = vec![0u16; (len as usize).div_ceil(2)];
            let mut got = len;
            let r = RegQueryValueExW(
                k,
                PCWSTR(name.as_ptr()),
                None,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut got),
            );
            if r == ERROR_SUCCESS {
                let n = (got as usize / 2).min(buf.len());
                let end = buf[..n].iter().position(|&c| c == 0).unwrap_or(n);
                out = Some(String::from_utf16_lossy(&buf[..end]));
            }
        }
        let _ = RegCloseKey(k);
        out
    }
}

fn write(key: &str, value: &str) -> anyhow::Result<()> {
    // SAFETY: the value buffer outlives the call; the handle is closed.
    unsafe {
        let mut k = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut k,
            None,
        )
        .ok()
        .map_err(|e| anyhow::anyhow!("open the Run key: {e}"))?;
        let v = wide(value);
        let bytes = std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), v.len() * 2);
        let r = RegSetValueExW(k, PCWSTR(wide(VALUE).as_ptr()), None, REG_SZ, Some(bytes)).ok();
        let _ = RegCloseKey(k);
        r.map_err(|e| anyhow::anyhow!("write the Run value: {e}"))
    }
}

fn delete(key: &str) -> anyhow::Result<()> {
    // SAFETY: the handle is closed on every path.
    unsafe {
        let mut k = HKEY::default();
        let open = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            None,
            KEY_WRITE,
            &mut k,
        );
        // No key means no value: already what was asked for.
        if open == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        open.ok()
            .map_err(|e| anyhow::anyhow!("open the Run key: {e}"))?;
        let r = RegDeleteValueW(k, PCWSTR(wide(VALUE).as_ptr()));
        let _ = RegCloseKey(k);
        if r == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        r.ok()
            .map_err(|e| anyhow::anyhow!("remove the Run value: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{RegDeleteKeyW, RegDeleteTreeW};

    /// A key under HKCU\Software\ClipperTest that is removed again, however the test ends.
    struct TestKey(String);
    impl TestKey {
        fn new(tag: &str) -> Self {
            Self(format!(
                r"Software\ClipperTest\{tag}-{}",
                std::process::id()
            ))
        }
    }
    impl Drop for TestKey {
        fn drop(&mut self) {
            // SAFETY: deletes only our own throwaway keys; the parent only if now empty.
            unsafe {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(self.0.as_str()));
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(self.0.as_str()));
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(r"Software\ClipperTest"));
            }
        }
    }

    fn fake_exe(dir: &Path) -> PathBuf {
        let p = dir.join("clipper-recorder.exe");
        std::fs::write(&p, b"x").unwrap();
        p
    }

    #[test]
    fn on_off_round_trip_stores_the_quoted_path() {
        let (k, d) = (TestKey::new("roundtrip"), tempfile::tempdir().unwrap());
        let exe = fake_exe(d.path());
        assert!(!enabled_in(&k.0, &exe));
        set_in(&k.0, &exe, true).unwrap();
        assert!(enabled_in(&k.0, &exe));
        assert_eq!(read(&k.0).unwrap(), format!("\"{}\"", exe.display()));
        set_in(&k.0, &exe, true).unwrap();
        set_in(&k.0, &exe, false).unwrap();
        assert!(!enabled_in(&k.0, &exe));
        assert_eq!(read(&k.0), None);
        // Turning off twice, or with no key at all, is fine.
        set_in(&k.0, &exe, false).unwrap();
        set_in(r"Software\ClipperTest\never-created", &exe, false).unwrap();
    }

    #[test]
    fn another_copy_or_a_missing_exe_is_off() {
        let (k, d) = (TestKey::new("copies"), tempfile::tempdir().unwrap());
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let (ea, eb) = (fake_exe(&a), fake_exe(&b));
        set_in(&k.0, &ea, true).unwrap();
        assert!(enabled_in(&k.0, &ea));
        assert!(!enabled_in(&k.0, &eb), "points at the other copy");
        // Switching on from this copy takes it over.
        set_in(&k.0, &eb, true).unwrap();
        assert!(enabled_in(&k.0, &eb) && !enabled_in(&k.0, &ea));
        std::fs::remove_file(&eb).unwrap();
        assert!(!enabled_in(&k.0, &eb), "the exe is gone");
    }

    #[test]
    fn value_parsing_tolerates_quotes_case_and_arguments() {
        let exe = Path::new(r"C:\Apps\Clipper\clipper-recorder.exe");
        assert!(points_at(r#""C:\Apps\Clipper\clipper-recorder.exe""#, exe));
        assert!(points_at(r"C:\Apps\Clipper\clipper-recorder.exe", exe));
        assert!(points_at(
            r#""c:\apps\clipper\CLIPPER-RECORDER.EXE" --x"#,
            exe
        ));
        assert!(points_at(
            r#"  "C:/Apps/Clipper/clipper-recorder.exe"  "#,
            exe
        ));
        assert!(!points_at(r#""C:\Apps\Clipper\clipper.exe""#, exe));
        assert!(!points_at(
            r#""C:\Apps\Clipper\clipper-recorder.exe.bak""#,
            exe
        ));
        assert!(!points_at("", exe));
        assert!(!points_at(r#""""#, exe));
    }
}
