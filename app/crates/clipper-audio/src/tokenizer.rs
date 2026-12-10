//! Turns phrases into the BPE pieces of a keyword-spotting model.
//!
//! sherpa-onnx wants keywords already split into pieces that exist in the model's
//! `tokens.txt`, and its Rust wrapper does not expose the tool that does that. The model's
//! real tokenizer is a unigram LM we do not load, so this picks the segmentation with the
//! fewest pieces (ties go to longer pieces). That is what a unigram LM prefers in nearly
//! every case, and a different split still decodes: the spotter only matches the token
//! sequence, so an unusual split just scores slightly worse.

use std::collections::HashSet;

const WORD_MARK: char = '\u{2581}'; // '▁'

#[derive(Debug, Clone)]
pub struct Vocab {
    pieces: HashSet<String>,
    lowercase: bool,
}

impl Vocab {
    /// Parses `tokens.txt` (`<piece> <id>` per line). Special pieces like `<blk>` are skipped.
    pub fn parse(tokens_txt: &str) -> Self {
        let mut pieces = HashSet::new();
        let (mut upper, mut lower) = (0usize, 0usize);
        for line in tokens_txt.lines() {
            let line = line.trim_end_matches(['\r', '\n']);
            // The id is the last field; the piece itself could in theory contain spaces.
            let Some((piece, id)) = line.rsplit_once(' ') else {
                continue;
            };
            if id.parse::<u32>().is_err() || piece.is_empty() {
                continue;
            }
            if (piece.starts_with('<') && piece.ends_with('>') && piece.len() > 2)
                || piece.starts_with('#')
            {
                continue;
            }
            if piece.chars().any(|c| c.is_uppercase()) {
                upper += 1;
            } else if piece.chars().any(|c| c.is_lowercase()) {
                lower += 1;
            }
            pieces.insert(piece.to_string());
        }
        Self {
            pieces,
            lowercase: lower > upper,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    pub fn len(&self) -> usize {
        self.pieces.len()
    }

    /// Pieces for `phrase`, or `None` if any word cannot be built from the vocabulary.
    pub fn tokenize(&self, phrase: &str) -> Option<Vec<String>> {
        let words = normalize(phrase, self.lowercase);
        if words.is_empty() {
            return None;
        }
        let mut out = Vec::new();
        for w in words {
            out.extend(self.segment(&w)?);
        }
        Some(out)
    }

    fn segment(&self, word: &str) -> Option<Vec<String>> {
        let chars: Vec<char> = std::iter::once(WORD_MARK).chain(word.chars()).collect();
        let n = chars.len();
        // best[i] = (piece count, sum of squared lengths) for the prefix of i chars.
        let mut best: Vec<Option<(usize, usize, usize)>> = vec![None; n + 1];
        best[0] = Some((0, 0, 0));
        for end in 1..=n {
            let mut cand: Option<(usize, usize, usize)> = None;
            for start in 0..end {
                let Some((cnt, sq, _)) = best[start] else {
                    continue;
                };
                let piece: String = chars[start..end].iter().collect();
                if !self.pieces.contains(&piece) {
                    continue;
                }
                let len = end - start;
                let score = (cnt + 1, sq + len * len, start);
                let better = match cand {
                    None => true,
                    Some(c) => score.0 < c.0 || (score.0 == c.0 && score.1 > c.1),
                };
                if better {
                    cand = Some(score);
                }
            }
            best[end] = cand;
        }
        best[n]?;
        let mut cuts = Vec::new();
        let mut i = n;
        while i > 0 {
            let (_, _, start) = best[i]?;
            cuts.push(chars[start..i].iter().collect::<String>());
            i = start;
        }
        cuts.reverse();
        Some(cuts)
    }
}

/// Words made of letters, digits and apostrophes; everything else separates words.
fn normalize(phrase: &str, lowercase: bool) -> Vec<String> {
    let mapped: String = phrase
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '\'' {
                c
            } else {
                ' '
            }
        })
        .collect();
    mapped
        .split_whitespace()
        .map(|w| {
            if lowercase {
                w.to_lowercase()
            } else {
                w.to_uppercase()
            }
        })
        .collect()
}

/// One keyword line for sherpa-onnx: pieces, then `@label`.
pub fn keyword_line(pieces: &[String], label: &str) -> String {
    format!("{} @{}", pieces.join(" "), label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab() -> Vocab {
        let toks = [
            "<blk>",
            "<sos/eos>",
            "<unk>",
            "\u{2581}",
            "\u{2581}CLIP",
            "\u{2581}THAT",
            "\u{2581}T",
            "HAT",
            "C",
            "L",
            "I",
            "P",
            "\u{2581}THEY",
            "'",
            "RE",
            "\u{2581}CALLING",
            "\u{2581}IT",
            "\u{2581}C",
            "ALLING",
            "\u{2581}MOST",
            "\u{2581}CL",
            "UTCH",
        ];
        let text: String = toks
            .iter()
            .enumerate()
            .map(|(i, t)| format!("{t} {i}\n"))
            .collect();
        Vocab::parse(&text)
    }

    #[test]
    fn prefers_fewest_pieces() {
        let v = vocab();
        assert_eq!(
            v.tokenize("clip that").unwrap(),
            vec!["\u{2581}CLIP", "\u{2581}THAT"]
        );
    }

    #[test]
    fn falls_back_to_smaller_pieces() {
        let v = vocab();
        // No whole-word piece for "CLUTCH" here: "▁CL" + "UTCH".
        assert_eq!(v.tokenize("Clutch").unwrap(), vec!["\u{2581}CL", "UTCH"]);
    }

    #[test]
    fn handles_apostrophes_and_punctuation() {
        let v = vocab();
        assert_eq!(
            v.tokenize("they're calling it!").unwrap(),
            vec!["\u{2581}THEY", "'", "RE", "\u{2581}CALLING", "\u{2581}IT"]
        );
    }

    #[test]
    fn untokenizable_phrases_are_skipped() {
        let v = vocab();
        assert!(v.tokenize("zebra").is_none());
        assert!(v.tokenize("   !!! ").is_none());
        assert!(v.tokenize("").is_none());
    }

    #[test]
    fn special_pieces_are_not_usable() {
        let v = vocab();
        assert!(v.tokenize("blk").is_none());
    }

    #[test]
    fn lowercase_vocab_is_detected() {
        let v = Vocab::parse("<blk> 0\n\u{2581}hello 1\n\u{2581}wor 2\nld 3\n");
        assert_eq!(
            v.tokenize("Hello World").unwrap(),
            vec!["\u{2581}hello", "\u{2581}wor", "ld"]
        );
    }

    #[test]
    fn keyword_line_format() {
        let line = keyword_line(&["\u{2581}A".into(), "B".into()], "k0");
        assert_eq!(line, "\u{2581}A B @k0");
    }

    #[test]
    fn parse_ignores_garbage_lines() {
        let v = Vocab::parse("nonsense\n\n\u{2581}A 1\r\n");
        assert!(!v.is_empty());
        assert_eq!(v.tokenize("a").unwrap(), vec!["\u{2581}A"]);
    }
}
