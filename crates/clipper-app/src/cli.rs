//! Command-line arguments of the window. Only `--review <game_id>` exists.

pub fn review_game(args: &[String]) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--review" {
            return it.next().filter(|v| !v.starts_with("--")).cloned();
        }
        if let Some(v) = a.strip_prefix("--review=") {
            return (!v.is_empty()).then(|| v.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_both_forms() {
        assert_eq!(
            review_game(&a(&["x.exe", "--review", "valorant"])).as_deref(),
            Some("valorant")
        );
        assert_eq!(
            review_game(&a(&["x.exe", "--review=halo"])).as_deref(),
            Some("halo")
        );
        assert_eq!(review_game(&a(&["x.exe"])), None);
        assert_eq!(review_game(&a(&["x.exe", "--review"])), None);
        assert_eq!(review_game(&a(&["x.exe", "--review", "--other"])), None);
    }
}
