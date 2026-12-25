//! Turning text into searchable terms and chunks.

use std::borrow::Cow;

use unicode_normalization::UnicodeNormalization;

/// Words of a text: lowercase, compatibility-normalised, apostrophes inside words dropped
/// (`м'яч` = `м’яч`), English possessives removed (`cat's` = `cat`).
pub fn words(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut word = String::new();
    let characters: Vec<char> = text.nfkc().flat_map(char::to_lowercase).collect();
    for (index, &character) in characters.iter().enumerate() {
        // First, because Unicode counts one of the apostrophes as a letter.
        if is_apostrophe(character) {
            if word.is_empty() {
                continue;
            }
            let mut rest = characters[index + 1..].iter();
            let possessive =
                rest.next() == Some(&'s') && rest.next().is_none_or(|next| !next.is_alphanumeric());
            if possessive
                || !characters
                    .get(index + 1)
                    .is_some_and(|c| c.is_alphanumeric())
            {
                result.push(std::mem::take(&mut word));
            }
        } else if character.is_alphanumeric() {
            word.push(character);
        } else if !is_combining(character) && !word.is_empty() {
            result.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        result.push(word);
    }
    // The "s" left over from a possessive carries no meaning.
    result.retain(|word| word != "s");
    result
}

fn is_apostrophe(character: char) -> bool {
    matches!(character, '\'' | '’' | 'ʼ' | '‘' | '`' | '′')
}

/// Stress marks and similar.
fn is_combining(character: char) -> bool {
    ('\u{300}'..='\u{36f}').contains(&character)
}

/// Word fragments: three-letter pieces, the first one marked as the beginning of the word.
/// They let different forms of a word match each other.
pub fn fragments(word: &str) -> Vec<String> {
    let characters: Vec<char> = std::iter::once('^').chain(word.chars()).collect();
    if characters.len() < 4 {
        return Vec::new();
    }
    let mut pieces: Vec<String> = characters.windows(3).map(|w| w.iter().collect()).collect();
    pieces.sort_unstable();
    pieces.dedup();
    pieces
}

/// Words that say nothing about the topic of a question, in English and Ukrainian.
pub fn is_common(word: &str) -> bool {
    const COMMON: &str = " a an the and or but if so of to in on at by for from with about into as is are was were be been being am do does did doing done have has had having i me my mine we us our ours you your yours he him his she her hers it its they them their this that these those there here what which who whom whose when where why how can could should would will shall may might must not no any some all just also than then too very please tell show find give need want let know let get got \
і й та або чи але якщо то що щоб як який яка яке які якого якої яку яким якою яких де коли чому навіщо скільки хто кого кому чий чия чиє у в на до з із зі від для про при по за під над між без через є був була було були бути буде будуть ми ви ти я він вона воно вони мене мені мною нас нам нами вас вам тебе тобі його її їх їм йому їй наш наша наше наші нашу нашого нашої нашому нашій мій моя моє мої мою мого моєї твій твоя це цей ця ці цього цієї цьому цю той та те ті того тієї тому не ні так вже ще лише тільки треба потрібно можна може можу маємо має мають чого чим ось ж же б би";
    COMMON.split_ascii_whitespace().any(|common| common == word)
}

/// Written mostly in Cyrillic letters.
pub fn is_cyrillic(text: &str) -> bool {
    let (mut cyrillic, mut letters) = (0usize, 0usize);
    for character in text.chars().filter(|character| character.is_alphabetic()) {
        letters += 1;
        cyrillic += usize::from(('\u{400}'..='\u{52f}').contains(&character));
    }
    cyrillic * 2 > letters
}

/// 32-bit FNV-1a: stable across versions and platforms.
pub fn term(text: &str) -> u32 {
    text.bytes().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

/// Markdown without the contents of embedded files (`data:image/png;base64,...`), which are not
/// text anyone wrote. Alt texts, titles and everything around them stay.
pub fn without_embedded_files(text: &str) -> Cow<'_, str> {
    /// Shorter ones are examples in prose or code, not files.
    const SHORTEST: usize = 40;
    let lower = text.to_ascii_lowercase();
    let mut result = String::new();
    let mut kept = 0;
    let mut position = 0;
    while let Some(found) = lower[position..].find("data:") {
        let start = position + found;
        position = start + "data:".len();
        let before = text[..start].chars().next_back();
        if before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '_')) {
            continue;
        }
        // Media type and parameters, up to the comma.
        let head = lower[position..]
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || b"/+.-_;=".contains(b))
            .count();
        let media = &lower[position..position + head];
        let base64 = media.ends_with(";base64");
        if !(media.contains('/') || base64) || !lower[position + head..].starts_with(',') {
            continue;
        }
        let payload = position + head + 1;
        let length = payload_length(&text[payload..], before, base64);
        let line = text[..start].rfind('\n').map_or(0, |newline| newline + 1);
        let label = text[line..start].trim_end_matches('<').trim_end();
        let definition =
            label.ends_with("]:") && label.trim_start_matches([' ', '\t', '>']).starts_with('[');
        if length == 0 || (length < SHORTEST && !definition) {
            continue;
        }
        let end = payload + length;
        position = end;
        if definition {
            result.push_str(&text[kept..line.max(kept)]);
            kept = end + usize::from(before == Some('<') && text[end..].starts_with('>'));
        } else {
            // In running text, "data:image/png;base64," still says what was there.
            let cut = match before {
                Some('(' | '<' | '"' | '\'') => start,
                _ => payload,
            };
            result.push_str(&text[kept..cut]);
            kept = end;
        }
    }
    if kept == 0 {
        return Cow::Borrowed(text);
    }
    result.push_str(&text[kept..]);
    Cow::Owned(result)
}

/// Bytes of the data at the start of `text`, given the character in front of the `data:` address.
fn payload_length(text: &str, before: Option<char>, base64: bool) -> usize {
    if text.starts_with(char::is_whitespace) {
        return 0;
    }
    let close = match before {
        Some('<') => Some('>'),
        Some(quote @ ('"' | '\'')) => Some(quote),
        _ => None,
    };
    let closed = close
        .and_then(|close| text.find(close))
        .filter(|end| !text[..*end].contains("\n\n"));
    if base64 {
        let data = |c: char| c.is_ascii_alphanumeric() || "+/=-_%".contains(c);
        // Between quotes, long data may be wrapped over several lines.
        return match closed {
            Some(end)
                if text[..end]
                    .chars()
                    .all(|c| data(c) || c.is_ascii_whitespace()) =>
            {
                end
            }
            _ => text.find(|c| !data(c)).unwrap_or(text.len()),
        };
    }
    if let Some(end) = closed {
        return end;
    }
    // Unquoted: up to a space, or the bracket that closes a Markdown image or a CSS url().
    let word = text.find(char::is_whitespace).unwrap_or(text.len());
    let mut open = 0;
    for (index, character) in text[..word].char_indices() {
        match character {
            '(' => open += 1,
            ')' if open == 0 => return index,
            ')' => open -= 1,
            _ => {}
        }
    }
    word
}

/// Longest text of one chunk, in characters. Leaves the model (512 tokens) room to read
/// all of it, in Ukrainian too.
pub const CHUNK: usize = 1200;

/// Split long text at paragraph, line, sentence or word boundaries.
pub fn split(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut rest = text.trim();
    while rest.chars().count() > CHUNK {
        let limit = rest.char_indices().nth(CHUNK).map_or(rest.len(), |x| x.0);
        let window = &rest[..limit];
        let earliest = limit / 3;
        let cut = ["\n\n", "\n", ". ", "! ", "? ", "… ", " "]
            .iter()
            .find_map(|boundary| {
                window
                    .rfind(boundary)
                    .map(|position| position + boundary.len())
                    .filter(|position| *position > earliest)
            })
            .unwrap_or(limit);
        result.push(rest[..cut].trim().to_string());
        rest = rest[cut..].trim();
    }
    if !rest.is_empty() {
        result.push(rest.to_string());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_handle_both_languages() {
        assert_eq!(
            words("The Cat's bowl, v2.0"),
            ["the", "cat", "bowl", "v2", "0"]
        );
        assert_eq!(words("М'яч і м’яч — зʼїв!"), ["мяч", "і", "мяч", "зїв"]);
        assert_eq!(words("the dogs' toys"), ["the", "dogs", "toys"]);
        assert_eq!(words("замо\u{301}к ＡＢＣ"), ["замок", "abc"]);
        assert_eq!(words("їжак Йогурт"), ["їжак", "йогурт"]);
    }

    #[test]
    fn word_forms_share_fragments() {
        let shared = |a: &str, b: &str| {
            let other = fragments(b);
            fragments(a).iter().filter(|x| other.contains(x)).count()
        };
        assert_eq!(fragments("миску"), ["^ми", "иск", "мис", "ску"]);
        assert_eq!(shared("миску", "миска"), 3);
        assert_eq!(shared("миску", "кухня"), 0);
        assert!(fragments("no").is_empty());
    }

    #[test]
    fn embedded_files_are_removed_and_the_text_around_them_stays() {
        let data = "iVBORw0KGgo+/AAA".repeat(20) + "==";
        let check = |markdown: String, expected: &str| {
            let markdown = markdown.replace("DATA", &data);
            assert_eq!(
                without_embedded_files(&markdown),
                expected,
                "{markdown:.90}"
            );
        };
        let same = |markdown: &str| check(markdown.into(), markdown);
        for kind in [
            "image/png",
            "image/jpeg",
            "image/svg+xml",
            "IMAGE/PNG",
            "font/woff2;charset=x",
        ] {
            check(
                format!("a\n\n[image1]: <data:{kind};base64,DATA>\n\nb"),
                "a\n\n\n\nb",
            );
            check(format!("a\n[image1]: data:{kind};base64,DATA\nb"), "a\n\nb");
            check(
                format!("See ![the plot](data:{kind};base64,DATA) here"),
                "See ![the plot]() here",
            );
            check(
                format!("<img alt=\"plot\" src=\"data:{kind};base64,DATA\" width=5>"),
                "<img alt=\"plot\" src=\"\" width=5>",
            );
        }
        check(
            "![x](<data:image/png;base64,DATA> \"Title\")".into(),
            "![x](<> \"Title\")",
        );
        check(
            "> [a]: <data:image/gif;base64,DATA> \"Title\"\nb".into(),
            " \"Title\"\nb",
        );
        check("[a]: data:image/gif;base64,R0lGOD\nb".into(), "\nb");
        check(
            "[a]: <data:image/png;base64,DATA>\n[b]: <data:image/png;base64,DATA>\nc".into(),
            "\n\nc",
        );
        check(
            "![x](data:image/png;base64,DATA)![y](data:image/png;base64,DATA)".into(),
            "![x]()![y]()",
        );
        check(
            "<img src='data:image/png;base64,DATA\n  DATA'>".into(),
            "<img src=''>",
        );
        check(
            "cut off data:image/png;base64,DATA".into(),
            "cut off data:image/png;base64,",
        );
        let svg = "%3Csvg xmlns='http://www.w3.org/2000/svg' width='9'%3E%3C/svg%3E";
        check(
            format!("<img src=\"data:image/svg+xml,{svg}\"> кіт"),
            "<img src=\"\"> кіт",
        );
        let svg = svg.replace(' ', "%20");
        check(
            format!("![x](data:image/svg+xml;utf8,{svg}(1)) кіт"),
            "![x]() кіт",
        );

        same("");
        same(
            "The data: 5, 6 and 7. Metadata:image/png;base64, is a prefix; so is data:image/png;base64, and more.",
        );
        same(
            "Use `data:image/png;base64,...` or \"data:text/plain,hello world\" to embed. Базові дані base64.",
        );
        same(
            "[data]: https://example.com/data:image\n[1]: see data:, or data:text/html, then a very long explanation follows here",
        );
        same(&"data:".repeat(50));
    }

    #[test]
    fn splitting_keeps_every_word_and_respects_the_limit() {
        let text = "Перше речення про кота. Second sentence here.\n\n".repeat(120);
        let parts = split(&text);
        assert!(parts.len() > 3);
        assert!(parts.iter().all(|part| part.chars().count() <= CHUNK));
        assert_eq!(words(&parts.join(" ")), words(&text));
        assert_eq!(split(&"x".repeat(CHUNK * 2 + 1)).len(), 3);
        assert!(split("  \n ").is_empty());
    }
}
