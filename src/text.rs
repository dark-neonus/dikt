//! Turning text into searchable terms and chunks.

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
