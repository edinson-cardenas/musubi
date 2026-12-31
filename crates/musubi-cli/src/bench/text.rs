//! Comparación de una lectura con su referencia (§9 «OCR», `docs/anotacion.md`).

use musubi_pipeline::SourceLanguage;
use unicode_normalization::UnicodeNormalization;

/// Texto tal como se compara: en NFC, sin símbolos y con una sola forma de cada signo.
/// En japonés, sin espacios; en los demás idiomas, con uno entre palabras.
pub(super) fn comparable(text: &str, language: SourceLanguage) -> Vec<char> {
    let mut signs = String::with_capacity(text.len());
    for sign in text.nfc().filter(|sign| !is_symbol(*sign)) {
        match plain(sign) {
            Plain::Text(text) => signs.push_str(text),
            Plain::Same(sign) => signs.push(sign),
        }
    }
    let separator = if language == SourceLanguage::Japanese {
        ""
    } else {
        " "
    };
    let words: Vec<&str> = signs.split_whitespace().collect();
    words.join(separator).chars().collect()
}

/// La referencia o la lectura llevan algún símbolo, que no se compara.
pub(super) fn has_symbols(text: &str) -> bool {
    // Un signo de puntuación puede llevar un selector.
    text.chars()
        .any(|sign| is_symbol(sign) && !matches!(sign, '\u{FE0E}' | '\u{FE0F}'))
}

/// `♥`, `♪`, `★` y los emojis (decisión del usuario del 2026-12-31). Las figuras
/// geométricas no lo son: `○` sustituye letras en un texto censurado.
fn is_symbol(sign: char) -> bool {
    // `❗`, `❓` y las comillas dibujadas están entre los símbolos, pero son puntuación.
    !matches!(sign, '\u{2753}'..='\u{2755}' | '\u{2757}' | '\u{275B}'..='\u{275E}')
        && matches!(sign,
        '\u{2600}'..='\u{27BF}'     // Símbolos varios y Dingbats
        | '\u{2B50}' | '\u{2B55}'
        | '\u{FE0E}' | '\u{FE0F}'   // Eligen entre el dibujo y el carácter
        | '\u{1F000}'..='\u{1FAFF}')
}

enum Plain {
    Text(&'static str),
    Same(char),
}

/// Forma con la que se compara un signo. Las variantes de ancho y de dibujo son
/// iguales en los dos idiomas (decisiones del usuario del 2026-12-31).
fn plain(sign: char) -> Plain {
    Plain::Text(match sign {
        '…' | '⋯' => "...",
        '‥' => "..",
        '‼' => "!!",
        '⁇' => "??",
        '⁈' => "?!",
        '⁉' => "!?",
        '❗' | '❕' => "!",
        '❓' | '❔' => "?",
        '“' | '”' | '„' | '‟' | '❝' | '❞' => "\"",
        '‘' | '’' | '‚' | '‛' | '❛' | '❜' => "'",
        '–' | '—' | '―' => "-",
        '〜' => "~",
        // Signos, cifras y letras de ancho completo.
        '\u{FF01}'..='\u{FF5E}' => {
            let narrow = u32::from(sign) - 0xFEE0;
            return Plain::Same(char::from_u32(narrow).unwrap_or(sign));
        }
        _ => return Plain::Same(sign),
    })
}

/// Caracteres que hay que cambiar, quitar o añadir para pasar de un texto al otro.
pub(super) fn distance(reference: &[char], read: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=read.len()).collect();
    for (line, expected) in reference.iter().enumerate() {
        let mut diagonal = line;
        row[0] = line + 1;
        for (column, found) in read.iter().enumerate() {
            let changed = diagonal + usize::from(expected != found);
            diagonal = row[column + 1];
            row[column + 1] = changed.min(diagonal + 1).min(row[column] + 1);
        }
    }
    row[read.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use SourceLanguage::{English, Japanese};

    fn errors(language: SourceLanguage, reference: &str, read: &str) -> usize {
        distance(
            &comparable(reference, language),
            &comparable(read, language),
        )
    }

    #[test]
    fn the_shape_of_a_sign_is_not_an_error() {
        for (reference, read) in [
            ("えっ！？", "えっ!?"),
            ("そう…", "そう..."),
            ("そう‥", "そう.."),
            ("なに⁉", "なに!?"),
            ("‼⁇⁈⋯", "!!???!..."),
            ("えっ❗❓❕❔", "えっ!?!?"),
            ("❝あ❞❛い❜", "\"あ\"'い'"),
            ("ＡＢＣ１２", "ABC12"),
            ("あ～", "あ〜"),
            ("“あ”", "\"あ\""),
            // Una letra con su marca aparte (NFC).
            ("か\u{3099}", "が"),
            ("あ　い\nう", "あいう"),
        ] {
            assert_eq!(errors(Japanese, reference, read), 0, "{reference}");
        }
        for (reference, read) in [
            ("WAIT… “NO”", "WAIT... \"NO\""),
            ("DON’T—", "DON'T-"),
            ("‘A’–B―C", "'A'-B-C"),
            ("CAFE\u{301}", "CAFÉ"),
            (" SO\t\nWHAT ", "SO WHAT"),
        ] {
            assert_eq!(errors(English, reference, read), 0, "{reference}");
        }
    }

    #[test]
    fn a_missing_or_different_sign_is_an_error() {
        for (language, reference, read, expected) in [
            (Japanese, "えっ！？", "えっ!", 1),
            (Japanese, "そう…", "そう", 3),
            (Japanese, "ドー", "ド-", 1),
            (Japanese, "はい。", "はい.", 1),
            (Japanese, "○○さん", "さん", 2),
            (English, "WHO ARE", "WHOARE", 1),
            (English, "Who", "WHO", 2),
            (English, "NO!", "NO?", 1),
        ] {
            assert_eq!(errors(language, reference, read), expected, "{reference}");
        }
    }

    #[test]
    fn symbols_are_not_compared() {
        assert_eq!(errors(Japanese, "すき♥", "すき"), 0);
        assert_eq!(errors(Japanese, "ラ♪", "ラ★☆"), 0);
        assert_eq!(errors(English, "I ♡ YOU", "I YOU"), 0);
        assert_eq!(errors(English, "OK\u{2764}\u{FE0F}", "OK😀"), 0);
        assert!(comparable("♥ ♪", English).is_empty());
        assert!(has_symbols("すき❤") && !has_symbols("すき!○"));
        // El selector de un signo no es un símbolo.
        assert!(!has_symbols("なに⁉\u{FE0F}❗"));
    }

    #[test]
    fn the_distance_is_the_fewest_changes() {
        let count = |a: &str, b: &str| {
            let [a, b] = [a, b].map(|text| text.chars().collect::<Vec<_>>());
            assert_eq!(distance(&a, &b), distance(&b, &a));
            distance(&a, &b)
        };
        assert_eq!(count("", ""), 0);
        assert_eq!(count("abc", ""), 3);
        assert_eq!(count("kitten", "sitting"), 3);
        assert_eq!(count("abcdef", "bcdefa"), 2);
        assert_eq!(count("あいう", "あう"), 1);
    }
}
