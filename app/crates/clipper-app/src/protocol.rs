//! The `clip://` scheme (served as http://clip.localhost on Windows): thumbnails and video
//! with HTTP Range support, so the `<video>` element can seek without loading the file.

use clipper_core::{
    icons,
    library::{self, Clip},
};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};
use tauri::http::{Response, StatusCode, header};

/// WebView2 asks for `bytes=0-`; answering with a bounded slice keeps memory flat.
const MAX_CHUNK: u64 = 8 << 20;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Kind {
    Video,
    Thumb,
    /// One audio track of the clip, by index into `tracks::NAMES`.
    Track(usize),
}

#[derive(Debug, PartialEq, Eq)]
pub enum RangeSel {
    Full,
    Part(u64, u64),
    Unsatisfiable,
}

pub fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `/<game_id>/<id>.mp4|.jpg` -> (game_id, id, kind). Anything else is rejected.
pub fn parse_path(path: &str) -> Option<(String, String, Kind)> {
    let mut parts = path.trim_start_matches('/').split('/');
    let game = percent_decode(parts.next()?)?;
    let file = percent_decode(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    if let Some(id) = file.strip_suffix(".mp4") {
        return Some((game, id.to_string(), Kind::Video));
    }
    // `<id>.<track>.m4a`
    if let Some((id, name)) = file.strip_suffix(".m4a").and_then(|f| f.rsplit_once('.')) {
        let i = clipper_core::tracks::NAMES
            .iter()
            .position(|n| *n == name)?;
        return Some((game, id.to_string(), Kind::Track(i)));
    }
    let id = file.strip_suffix(".jpg")?;
    Some((game, id.to_string(), Kind::Thumb))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Icon {
    Game(String),
    App(String),
}

/// `/.icons/game/<game_id>.png` or `/.icons/app/<exe>.png`. The name is untrusted: it must be
/// a plain file name once decoded, or the route does not exist.
pub fn parse_icon(path: &str) -> Option<Icon> {
    let mut parts = path.trim_start_matches('/').split('/');
    if parts.next()? != ".icons" {
        return None;
    }
    let kind = parts.next()?;
    let file = percent_decode(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    let name = file.strip_suffix(".png")?;
    if !icons::valid_name(name) {
        return None;
    }
    match kind {
        "game" => Some(Icon::Game(name.to_string())),
        "app" => Some(Icon::App(name.to_string())),
        _ => None,
    }
}

/// Icons are a few KB; refuse anything absurd rather than read it whole.
const MAX_ICON: u64 = 1 << 20;

pub fn serve_icon(icon: &Icon) -> Response<Vec<u8>> {
    icon_response(match icon {
        Icon::Game(n) => icons::game_icon(n),
        Icon::App(n) => icons::app_icon(n),
    })
}

fn icon_response(path: Option<std::path::PathBuf>) -> Response<Vec<u8>> {
    let body = path
        .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_ICON))
        .and_then(|p| std::fs::read(p).ok());
    let Some(body) = body else {
        return empty(StatusCode::NOT_FOUND);
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/png")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::CACHE_CONTROL, "private, max-age=300")
        .body(body)
        .unwrap_or_default()
}

/// Single ranges only; multi-range requests fall back to the whole file.
pub fn parse_range(header: Option<&str>, len: u64) -> RangeSel {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return RangeSel::Full;
    };
    if spec.contains(',') || len == 0 {
        return RangeSel::Full;
    }
    let Some((a, b)) = spec.split_once('-') else {
        return RangeSel::Full;
    };
    let (start, end) = match (a.trim().parse::<u64>(), b.trim().parse::<u64>()) {
        (Ok(s), Ok(e)) => (s, e.min(len - 1)),
        (Ok(s), Err(_)) if b.trim().is_empty() => (s, len - 1),
        (Err(_), Ok(n)) if a.trim().is_empty() && n > 0 => (len.saturating_sub(n), len - 1),
        _ => return RangeSel::Full,
    };
    if start >= len || start > end {
        return RangeSel::Unsatisfiable;
    }
    RangeSel::Part(start, end.min(start + MAX_CHUNK - 1))
}

fn empty(status: StatusCode) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Vec::new())
        .unwrap_or_default()
}

fn jpeg(body: Option<Vec<u8>>) -> Response<Vec<u8>> {
    let Some(body) = body else {
        return empty(StatusCode::NOT_FOUND);
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/jpeg")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::CACHE_CONTROL, "private, max-age=300")
        .body(body)
        .unwrap_or_default()
}

/// The preview frame of a clip that is still being saved.
pub fn serve_pending(id: &str) -> Response<Vec<u8>> {
    jpeg(crate::clips::pending_thumbnail(id).and_then(|p| std::fs::read(p).ok()))
}

pub fn serve(clip: &Clip, kind: Kind, range: Option<&str>) -> Response<Vec<u8>> {
    if kind == Kind::Thumb {
        return jpeg(
            library::cover(&clip.video()).or_else(|| std::fs::read(clip.legacy_thumbnail()).ok()),
        );
    }
    let (path, mime) = match kind {
        Kind::Track(i) => {
            let found = clipper_core::tracks::ensure(clip, &crate::trim::ffmpeg())
                .map(|d| clipper_core::tracks::file(&d, clipper_core::tracks::NAMES[i]));
            match found {
                Ok(p) => (p, "audio/mp4"),
                Err(e) => {
                    tracing::warn!("no track for {}: {e:#}", clip.meta.id);
                    return empty(StatusCode::NOT_FOUND);
                }
            }
        }
        _ => (clip.video(), "video/mp4"),
    };
    let Ok(mut file) = File::open(&path) else {
        return empty(StatusCode::NOT_FOUND);
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return empty(StatusCode::NOT_FOUND);
    };
    let sel = parse_range(range, len);
    let (start, end, status) = match sel {
        RangeSel::Full => (0, len.saturating_sub(1), StatusCode::OK),
        RangeSel::Part(s, e) => (s, e, StatusCode::PARTIAL_CONTENT),
        RangeSel::Unsatisfiable => {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                .body(Vec::new())
                .unwrap_or_default();
        }
    };
    let want = if len == 0 { 0 } else { end - start + 1 };
    let mut body = Vec::with_capacity(want as usize);
    if file.seek(SeekFrom::Start(start)).is_err() || file.take(want).read_to_end(&mut body).is_err()
    {
        return empty(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let mut b = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::CONTENT_LENGTH, body.len());
    if status == StatusCode::PARTIAL_CONTENT {
        b = b.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"));
    }
    b.body(body).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clips::test_util::*;
    use clipper_core::library::Review;

    #[test]
    fn path_parsing_rejects_traversal_and_junk() {
        assert_eq!(
            parse_path("/halo/2026-1.mp4"),
            Some(("halo".into(), "2026-1".into(), Kind::Video))
        );
        assert_eq!(parse_path("/halo/x.jpg").map(|p| p.2), Some(Kind::Thumb));
        assert!(parse_path("/halo/x.json").is_none());
        assert_eq!(
            parse_path("/halo/2026-1.chat.m4a"),
            Some(("halo".into(), "2026-1".into(), Kind::Track(1)))
        );
        assert!(parse_path("/halo/2026-1.bogus.m4a").is_none());
        assert!(parse_path("/halo/2026-1.m4a").is_none());
        assert!(parse_path("/halo/a/b.mp4").is_none());
        assert!(parse_path("/halo").is_none());
        assert!(parse_path("/%zz/x.mp4").is_none());
        // Decoded traversal is still just an id that matches no scanned clip.
        assert_eq!(
            parse_path("/a/..%5Cx.mp4").map(|p| p.1),
            Some("..\\x".into())
        );
    }

    #[test]
    fn icon_routes_accept_plain_names_only() {
        assert_eq!(
            parse_icon("/.icons/game/Yakuza%20Kiwami%202.png"),
            Some(Icon::Game("Yakuza Kiwami 2".into()))
        );
        assert_eq!(
            parse_icon("/.icons/app/halo.exe.png"),
            Some(Icon::App("halo.exe".into()))
        );
        for bad in [
            "/.icons/game/..%2F..%2Fconfig.png",
            "/.icons/game/..%5Cx.png",
            "/.icons/game/%2E%2E.png",
            "/.icons/game/...png",
            "/.icons/game/.png",
            "/.icons/game/c%3Ax.png",
            "/.icons/game/a%00b.png",
            "/.icons/game/a%0Ab.png",
            "/.icons/game/CON.png",
            "/.icons/game/a/b.png",
            "/.icons/game/x.jpg",
            "/.icons/other/x.png",
            "/.icons/game",
            "/.icons/game/%zz.png",
            "/.icons/game/%ff.png",
            "/x/game/a.png",
            "/.icons/../game/a.png",
        ] {
            assert_eq!(parse_icon(bad), None, "{bad}");
        }
        // Never mistaken for a clip.
        assert!(parse_path("/.icons/game/a.png").is_none());
    }

    #[test]
    fn unknown_icons_are_404_and_known_ones_cacheable() {
        let r = serve_icon(&Icon::Game("zz no such game zz".into()));
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.png");
        std::fs::write(&p, b"png").unwrap();
        let r = icon_response(Some(p));
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(r.headers()[header::CACHE_CONTROL], "private, max-age=300");
        assert_eq!(
            icon_response(Some(d.path().to_path_buf())).status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            serve_icon(&Icon::App("..\\x.exe".into())).status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range(None, 100), RangeSel::Full);
        assert_eq!(parse_range(Some("bytes=0-9"), 100), RangeSel::Part(0, 9));
        assert_eq!(parse_range(Some("bytes=90-"), 100), RangeSel::Part(90, 99));
        assert_eq!(parse_range(Some("bytes=-10"), 100), RangeSel::Part(90, 99));
        assert_eq!(parse_range(Some("bytes=5-500"), 100), RangeSel::Part(5, 99));
        assert_eq!(
            parse_range(Some("bytes=100-"), 100),
            RangeSel::Unsatisfiable
        );
        assert_eq!(parse_range(Some("bytes=9-3"), 100), RangeSel::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=0-1,5-6"), 100), RangeSel::Full);
        let big = 100 << 20;
        assert_eq!(
            parse_range(Some("bytes=0-"), big),
            RangeSel::Part(0, MAX_CHUNK - 1)
        );
    }

    #[test]
    fn serves_partial_content() {
        let d = tempfile::tempdir().unwrap();
        write_clip(d.path(), &meta("g", "1", 1, Review::Unreviewed), 1000);
        let clip = crate::clips::find(d.path(), d.path(), "g", "1").unwrap();
        let r = serve(&clip, Kind::Video, Some("bytes=10-19"));
        assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(r.body().len(), 10);
        assert_eq!(r.headers()[header::CONTENT_RANGE], "bytes 10-19/1000");
        assert_eq!(serve(&clip, Kind::Video, None).body().len(), 1000);
        assert_eq!(
            serve(&clip, Kind::Thumb, None).status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            serve(&clip, Kind::Video, Some("bytes=5000-")).status(),
            StatusCode::RANGE_NOT_SATISFIABLE
        );
    }
}
