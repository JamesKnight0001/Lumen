//! Characters that cannot stand in source text outside a string or a comment:
//! what they are called and what to type instead. Most of them come from a web
//! page, a chat or a word processor and look like the character that belongs
//! there.

/// What to do about a character that is not part of the language.
enum Fix {
    /// Type this ASCII text instead.
    Type(&'static str),
    /// Type an ordinary space.
    Space,
    /// The character has no width and does not belong there.
    Delete,
    /// End the line.
    NewLine,
    /// Write this expression or operator.
    Write(&'static str),
}

use Fix::{Delete, NewLine, Space, Type, Write};

const KNOWN: &[(u32, &str, Fix)] = &[
    (0x0000, "NULL", Delete),
    (0x0007, "BELL", Delete),
    (0x0008, "BACKSPACE", Delete),
    (0x000B, "LINE TABULATION", NewLine),
    (0x001A, "SUBSTITUTE", Delete),
    (0x001B, "ESCAPE", Delete),
    (0x007F, "DELETE", Delete),
    (0x0085, "NEXT LINE", NewLine),
    (0x00A0, "NO-BREAK SPACE", Space),
    (0x00AB, "LEFT-POINTING DOUBLE ANGLE QUOTATION MARK", Type("\"")),
    (0x00AC, "NOT SIGN", Write("not")),
    (0x00AD, "SOFT HYPHEN", Delete),
    (0x00B2, "SUPERSCRIPT TWO", Write("** 2")),
    (0x00B3, "SUPERSCRIPT THREE", Write("** 3")),
    (0x00B4, "ACUTE ACCENT", Type("'")),
    (0x00B7, "MIDDLE DOT", Type("*")),
    (0x00BB, "RIGHT-POINTING DOUBLE ANGLE QUOTATION MARK", Type("\"")),
    (0x00D7, "MULTIPLICATION SIGN", Type("*")),
    (0x00F7, "DIVISION SIGN", Type("/")),
    (0x0131, "LATIN SMALL LETTER DOTLESS I", Type("i")),
    (0x01C3, "LATIN LETTER RETROFLEX CLICK", Type("!")),
    (0x02B9, "MODIFIER LETTER PRIME", Type("'")),
    (0x02BC, "MODIFIER LETTER APOSTROPHE", Type("'")),
    (0x02D0, "MODIFIER LETTER TRIANGULAR COLON", Type(":")),
    (0x034F, "COMBINING GRAPHEME JOINER", Delete),
    (0x037E, "GREEK QUESTION MARK", Type(";")),
    (0x0391, "GREEK CAPITAL LETTER ALPHA", Type("A")),
    (0x0392, "GREEK CAPITAL LETTER BETA", Type("B")),
    (0x0395, "GREEK CAPITAL LETTER EPSILON", Type("E")),
    (0x0396, "GREEK CAPITAL LETTER ZETA", Type("Z")),
    (0x0397, "GREEK CAPITAL LETTER ETA", Type("H")),
    (0x0399, "GREEK CAPITAL LETTER IOTA", Type("I")),
    (0x039A, "GREEK CAPITAL LETTER KAPPA", Type("K")),
    (0x039C, "GREEK CAPITAL LETTER MU", Type("M")),
    (0x039D, "GREEK CAPITAL LETTER NU", Type("N")),
    (0x039F, "GREEK CAPITAL LETTER OMICRON", Type("O")),
    (0x03A1, "GREEK CAPITAL LETTER RHO", Type("P")),
    (0x03A4, "GREEK CAPITAL LETTER TAU", Type("T")),
    (0x03A5, "GREEK CAPITAL LETTER UPSILON", Type("Y")),
    (0x03A7, "GREEK CAPITAL LETTER CHI", Type("X")),
    (0x03BB, "GREEK SMALL LETTER LAMDA", Write("fn(x) = x + 1")),
    (0x03BD, "GREEK SMALL LETTER NU", Type("v")),
    (0x03BF, "GREEK SMALL LETTER OMICRON", Type("o")),
    (0x03C0, "GREEK SMALL LETTER PI", Write("math.pi")),
    (0x0405, "CYRILLIC CAPITAL LETTER DZE", Type("S")),
    (0x0406, "CYRILLIC CAPITAL LETTER BYELORUSSIAN-UKRAINIAN I", Type("I")),
    (0x0408, "CYRILLIC CAPITAL LETTER JE", Type("J")),
    (0x0410, "CYRILLIC CAPITAL LETTER A", Type("A")),
    (0x0412, "CYRILLIC CAPITAL LETTER VE", Type("B")),
    (0x0415, "CYRILLIC CAPITAL LETTER IE", Type("E")),
    (0x041A, "CYRILLIC CAPITAL LETTER KA", Type("K")),
    (0x041C, "CYRILLIC CAPITAL LETTER EM", Type("M")),
    (0x041D, "CYRILLIC CAPITAL LETTER EN", Type("H")),
    (0x041E, "CYRILLIC CAPITAL LETTER O", Type("O")),
    (0x0420, "CYRILLIC CAPITAL LETTER ER", Type("P")),
    (0x0421, "CYRILLIC CAPITAL LETTER ES", Type("C")),
    (0x0422, "CYRILLIC CAPITAL LETTER TE", Type("T")),
    (0x0425, "CYRILLIC CAPITAL LETTER HA", Type("X")),
    (0x0430, "CYRILLIC SMALL LETTER A", Type("a")),
    (0x0435, "CYRILLIC SMALL LETTER IE", Type("e")),
    (0x043E, "CYRILLIC SMALL LETTER O", Type("o")),
    (0x0440, "CYRILLIC SMALL LETTER ER", Type("p")),
    (0x0441, "CYRILLIC SMALL LETTER ES", Type("c")),
    (0x0443, "CYRILLIC SMALL LETTER U", Type("y")),
    (0x0445, "CYRILLIC SMALL LETTER HA", Type("x")),
    (0x0455, "CYRILLIC SMALL LETTER DZE", Type("s")),
    (0x0456, "CYRILLIC SMALL LETTER BYELORUSSIAN-UKRAINIAN I", Type("i")),
    (0x0458, "CYRILLIC SMALL LETTER JE", Type("j")),
    (0x05F3, "HEBREW PUNCTUATION GERESH", Type("'")),
    (0x060C, "ARABIC COMMA", Type(",")),
    (0x061B, "ARABIC SEMICOLON", Type(";")),
    (0x1680, "OGHAM SPACE MARK", Space),
    (0x180E, "MONGOLIAN VOWEL SEPARATOR", Delete),
    (0x2000, "EN QUAD", Space),
    (0x2001, "EM QUAD", Space),
    (0x2002, "EN SPACE", Space),
    (0x2003, "EM SPACE", Space),
    (0x2004, "THREE-PER-EM SPACE", Space),
    (0x2005, "FOUR-PER-EM SPACE", Space),
    (0x2006, "SIX-PER-EM SPACE", Space),
    (0x2007, "FIGURE SPACE", Space),
    (0x2008, "PUNCTUATION SPACE", Space),
    (0x2009, "THIN SPACE", Space),
    (0x200A, "HAIR SPACE", Space),
    (0x200B, "ZERO WIDTH SPACE", Delete),
    (0x200C, "ZERO WIDTH NON-JOINER", Delete),
    (0x200D, "ZERO WIDTH JOINER", Delete),
    (0x200E, "LEFT-TO-RIGHT MARK", Delete),
    (0x200F, "RIGHT-TO-LEFT MARK", Delete),
    (0x2010, "HYPHEN", Type("-")),
    (0x2011, "NON-BREAKING HYPHEN", Type("-")),
    (0x2012, "FIGURE DASH", Type("-")),
    (0x2013, "EN DASH", Type("-")),
    (0x2014, "EM DASH", Type("-")),
    (0x2015, "HORIZONTAL BAR", Type("-")),
    (0x2018, "LEFT SINGLE QUOTATION MARK", Type("'")),
    (0x2019, "RIGHT SINGLE QUOTATION MARK", Type("'")),
    (0x201A, "SINGLE LOW-9 QUOTATION MARK", Type("'")),
    (0x201B, "SINGLE HIGH-REVERSED-9 QUOTATION MARK", Type("'")),
    (0x201C, "LEFT DOUBLE QUOTATION MARK", Type("\"")),
    (0x201D, "RIGHT DOUBLE QUOTATION MARK", Type("\"")),
    (0x201E, "DOUBLE LOW-9 QUOTATION MARK", Type("\"")),
    (0x201F, "DOUBLE HIGH-REVERSED-9 QUOTATION MARK", Type("\"")),
    (0x2022, "BULLET", Type("*")),
    (0x2024, "ONE DOT LEADER", Type(".")),
    (0x2025, "TWO DOT LEADER", Type("..")),
    (0x2026, "HORIZONTAL ELLIPSIS", Type("...")),
    (0x2028, "LINE SEPARATOR", NewLine),
    (0x2029, "PARAGRAPH SEPARATOR", NewLine),
    (0x202A, "LEFT-TO-RIGHT EMBEDDING", Delete),
    (0x202B, "RIGHT-TO-LEFT EMBEDDING", Delete),
    (0x202C, "POP DIRECTIONAL FORMATTING", Delete),
    (0x202D, "LEFT-TO-RIGHT OVERRIDE", Delete),
    (0x202E, "RIGHT-TO-LEFT OVERRIDE", Delete),
    (0x202F, "NARROW NO-BREAK SPACE", Space),
    (0x2032, "PRIME", Type("'")),
    (0x2033, "DOUBLE PRIME", Type("\"")),
    (0x2039, "SINGLE LEFT-POINTING ANGLE QUOTATION MARK", Type("'")),
    (0x203A, "SINGLE RIGHT-POINTING ANGLE QUOTATION MARK", Type("'")),
    (0x2044, "FRACTION SLASH", Type("/")),
    (0x205F, "MEDIUM MATHEMATICAL SPACE", Space),
    (0x2060, "WORD JOINER", Delete),
    (0x2061, "FUNCTION APPLICATION", Delete),
    (0x2062, "INVISIBLE TIMES", Delete),
    (0x2063, "INVISIBLE SEPARATOR", Delete),
    (0x2064, "INVISIBLE PLUS", Delete),
    (0x2066, "LEFT-TO-RIGHT ISOLATE", Delete),
    (0x2067, "RIGHT-TO-LEFT ISOLATE", Delete),
    (0x2068, "FIRST STRONG ISOLATE", Delete),
    (0x2069, "POP DIRECTIONAL ISOLATE", Delete),
    (0x2190, "LEFTWARDS ARROW", Type("=")),
    (0x2192, "RIGHTWARDS ARROW", Type("->")),
    (0x21D2, "RIGHTWARDS DOUBLE ARROW", Type("->")),
    (0x2208, "ELEMENT OF", Write("in")),
    (0x2209, "NOT AN ELEMENT OF", Write("not in")),
    (0x2212, "MINUS SIGN", Type("-")),
    (0x2215, "DIVISION SLASH", Type("/")),
    (0x2216, "SET MINUS", Type("\\")),
    (0x2217, "ASTERISK OPERATOR", Type("*")),
    (0x2219, "BULLET OPERATOR", Type("*")),
    (0x221A, "SQUARE ROOT", Write("math.sqrt(x)")),
    (0x221E, "INFINITY", Write("math.inf")),
    (0x2223, "DIVIDES", Type("|")),
    (0x2227, "LOGICAL AND", Write("and")),
    (0x2228, "LOGICAL OR", Write("or")),
    (0x2236, "RATIO", Type(":")),
    (0x223C, "TILDE OPERATOR", Type("~")),
    (0x2248, "ALMOST EQUAL TO", Type("==")),
    (0x2260, "NOT EQUAL TO", Type("!=")),
    (0x2261, "IDENTICAL TO", Type("==")),
    (0x2264, "LESS-THAN OR EQUAL TO", Type("<=")),
    (0x2265, "GREATER-THAN OR EQUAL TO", Type(">=")),
    (0x22C5, "DOT OPERATOR", Type("*")),
    (0x2502, "BOX DRAWINGS LIGHT VERTICAL", Type("|")),
    (0x3000, "IDEOGRAPHIC SPACE", Space),
    (0x3001, "IDEOGRAPHIC COMMA", Type(",")),
    (0x3002, "IDEOGRAPHIC FULL STOP", Type(".")),
    (0x3008, "LEFT ANGLE BRACKET", Type("<")),
    (0x3009, "RIGHT ANGLE BRACKET", Type(">")),
    (0x300C, "LEFT CORNER BRACKET", Type("\"")),
    (0x300D, "RIGHT CORNER BRACKET", Type("\"")),
    (0x300E, "LEFT WHITE CORNER BRACKET", Type("\"")),
    (0x300F, "RIGHT WHITE CORNER BRACKET", Type("\"")),
    (0x3010, "LEFT BLACK LENTICULAR BRACKET", Type("[")),
    (0x3011, "RIGHT BLACK LENTICULAR BRACKET", Type("]")),
    (0x3014, "LEFT TORTOISE SHELL BRACKET", Type("[")),
    (0x3015, "RIGHT TORTOISE SHELL BRACKET", Type("]")),
    (0xA789, "MODIFIER LETTER COLON", Type(":")),
    (0xFEFF, "ZERO WIDTH NO-BREAK SPACE, the byte order mark", Delete),
    (0xFFE5, "FULLWIDTH YEN SIGN", Type("\\")),
    (0xFFFD, "REPLACEMENT CHARACTER", Delete),
];

/// The names of the ASCII punctuation, in the order of the code points.
const PUNCTUATION: &[(char, &str)] = &[
    ('!', "EXCLAMATION MARK"),
    ('"', "QUOTATION MARK"),
    ('#', "NUMBER SIGN"),
    ('$', "DOLLAR SIGN"),
    ('%', "PERCENT SIGN"),
    ('&', "AMPERSAND"),
    ('\'', "APOSTROPHE"),
    ('(', "LEFT PARENTHESIS"),
    (')', "RIGHT PARENTHESIS"),
    ('*', "ASTERISK"),
    ('+', "PLUS SIGN"),
    (',', "COMMA"),
    ('-', "HYPHEN-MINUS"),
    ('.', "FULL STOP"),
    ('/', "SOLIDUS"),
    (':', "COLON"),
    (';', "SEMICOLON"),
    ('<', "LESS-THAN SIGN"),
    ('=', "EQUALS SIGN"),
    ('>', "GREATER-THAN SIGN"),
    ('?', "QUESTION MARK"),
    ('@', "COMMERCIAL AT"),
    ('[', "LEFT SQUARE BRACKET"),
    ('\\', "REVERSE SOLIDUS"),
    (']', "RIGHT SQUARE BRACKET"),
    ('^', "CIRCUMFLEX ACCENT"),
    ('_', "LOW LINE"),
    ('`', "GRAVE ACCENT"),
    ('{', "LEFT CURLY BRACKET"),
    ('|', "VERTICAL LINE"),
    ('}', "RIGHT CURLY BRACKET"),
    ('~', "TILDE"),
];

const DIGITS: [&str; 10] = ["ZERO", "ONE", "TWO", "THREE", "FOUR", "FIVE", "SIX", "SEVEN", "EIGHT", "NINE"];

/// The name of a full-width form and the ASCII character it stands for.
fn full_width(c: char) -> Option<(String, char)> {
    let ascii = char::from_u32((c as u32).checked_sub(0xFEE0)?).filter(char::is_ascii_graphic)?;
    let name = match ascii {
        '0'..='9' => format!("DIGIT {}", DIGITS[ascii as usize - '0' as usize]),
        'A'..='Z' => format!("LATIN CAPITAL LETTER {ascii}"),
        'a'..='z' => format!("LATIN SMALL LETTER {}", ascii.to_ascii_uppercase()),
        _ => PUNCTUATION.iter().find(|(p, _)| *p == ascii)?.1.to_string(),
    };
    Some((format!("FULLWIDTH {name}"), ascii))
}

/// What is wrong with `c` in the source and what to do about it. `in_name` is
/// true if a name ends right before it.
pub(super) fn describe(c: char, in_name: bool) -> String {
    let code = format!("U+{:04X}", c as u32);
    if let Some((_, name, fix)) = KNOWN.iter().find(|(known, _, _)| *known == c as u32) {
        return match fix {
            Type(ascii) => format!("`{c}` is {name} ({code}); type `{ascii}` instead"),
            Write(form) => format!("`{c}` is {name} ({code}); write `{form}` instead"),
            Space => format!("this space is {name} ({code}); type an ordinary space instead"),
            Delete => format!("an invisible character stands here, {name} ({code}); delete it"),
            NewLine => format!("this line break is {name} ({code}); press Enter instead"),
        };
    }
    if let Some((name, ascii)) = full_width(c) {
        return format!("`{c}` is {name} ({code}); type `{ascii}` instead");
    }
    match c {
        '`' => return format!("`{c}` is GRAVE ACCENT ({code}); a string stands in `\"` or `'`, and text with values in f\"...\""),
        '$' => return format!("`{c}` is DOLLAR SIGN ({code}); a name has no `$` in front, and text with values is f\"{{x}}\""),
        '\\' => return "a `\\` continues a line and must be the last character on it; nothing can follow it, not even a comment".to_string(),
        _ => {}
    }
    if c.is_control() {
        return format!("an invisible character stands here, a control character ({code}); delete it");
    }
    if c.is_alphanumeric() || in_name {
        return format!("`{c}` ({code}) cannot stand in a name; a name has the letters a to z and A to Z, digits and `_`");
    }
    format!("`{c}` ({code}) can stand only in a string or a comment; delete it or put it in quotes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_has_no_character_twice() {
        for pair in KNOWN.windows(2) {
            assert!(pair[0].0 < pair[1].0, "{:04X} and {:04X}", pair[0].0, pair[1].0);
        }
    }

    #[test]
    fn a_character_is_named_with_its_code_point_and_its_replacement() {
        for (c, want) in [
            ('\u{a0}', "this space is NO-BREAK SPACE (U+00A0); type an ordinary space instead"),
            ('“', "`“` is LEFT DOUBLE QUOTATION MARK (U+201C); type `\"` instead"),
            ('\u{200b}', "an invisible character stands here, ZERO WIDTH SPACE (U+200B); delete it"),
            ('（', "`（` is FULLWIDTH LEFT PARENTHESIS (U+FF08); type `(` instead"),
            ('Ａ', "`Ａ` is FULLWIDTH LATIN CAPITAL LETTER A (U+FF21); type `A` instead"),
            ('≤', "`≤` is LESS-THAN OR EQUAL TO (U+2264); type `<=` instead"),
            ('é', "`é` (U+00E9) cannot stand in a name"),
            ('😀', "`😀` (U+1F600) can stand only in a string or a comment"),
        ] {
            let text = describe(c, false);
            assert!(text.contains(want), "{text}");
        }
    }
}
