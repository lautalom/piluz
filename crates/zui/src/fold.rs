//! Folding names for search, so `ivan` finds `Iván`, and ranking them, so `ivna` finds him too.

use std::borrow::Cow;

/// `s` lowercased, with accents removed from Latin letters. Combining marks that Latin and Greek
/// share are dropped, so decomposed text folds like precomposed text. Arabic vowel signs, Hebrew
/// points, and the letters of other scripts stay.
pub(crate) fn fold_for_search(s: &str) -> String {
    let lower = s.to_lowercase();
    match fold_lowercase(&lower) {
        Cow::Borrowed(_) => lower,
        Cow::Owned(folded) => folded,
    }
}

/// [`fold_for_search`] for text that is lowercase already.
fn fold_lowercase(lower: &str) -> Cow<'_, str> {
    if lower.is_ascii() {
        return Cow::Borrowed(lower);
    }
    let mut out = String::with_capacity(lower.len());
    for c in lower.chars() {
        match base_letters(c) {
            Some(base) => out.push_str(base),
            None if is_combining_mark(c) => {}
            None => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// The longest search word, or whole search, in characters, that is compared for typos. Zulip
/// allows names of 100 characters, but nobody types one to find somebody.
const MAX_TYPO_CHARS: usize = 32;

/// From this many characters on, a search word with a typo also finds words that it only starts.
/// Shorter ones would find most names: `ann` is one edit from the start of `Andrew`.
const MIN_TYPO_PREFIX_CHARS: usize = 4;

/// How many typos a search of `chars` characters may have.
fn typos_allowed(chars: usize) -> u8 {
    match chars {
        0..=2 => 0,
        3..=5 => 1,
        _ => 2,
    }
}

/// The words of a name or a search, without the punctuation between them.
fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| {
        c.is_whitespace()
            || c.is_ascii_punctuation()
            || matches!(c, '،' | '、' | '，' | '’' | '‐'..='―' | '·' | '・')
    })
    .filter(|word| !word.is_empty())
}

/// How well a name matches a search, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NameMatch {
    /// The name contains the search, as [`SearchQuery::prefix_or_contains`] ranks it.
    Contains { not_prefix: bool, folded_only: bool },
    /// Every word of the search starts another word of the name, in any order.
    Words,
    /// The same, or the search is the name or its start, after this many typos.
    Typos(u8),
}

impl NameMatch {
    /// Whether the name only resembles the search.
    pub(crate) fn has_typos(self) -> bool {
        matches!(self, Self::Typos(_))
    }
}

/// A word of a search, or all of it, folded.
struct Typed {
    text: String,
    chars: Vec<char>,
    /// By [`typos_allowed`], but none with a digit, Hangul, Han, or kana in it: `Team 12` is no typo
    /// of `Team 13`, nor `김민수` of `김민지`.
    typos_allowed: u8,
}

impl Typed {
    fn new(text: &str) -> Self {
        let chars: Vec<char> = text.chars().collect();
        let exact = chars
            .iter()
            .any(|c| c.is_numeric() || is_hangul_han_or_kana(*c));
        Self {
            text: text.to_owned(),
            typos_allowed: if exact { 0 } else { typos_allowed(chars.len()) },
            chars,
        }
    }

    /// The fewest typos, at most `max` and what the length allows, that turn this into `text` or
    /// into the start of it. A typo is a character too many, missing, or wrong, or two neighbours
    /// swapped. Allocates nothing.
    fn typos_in(&self, text: &str, max: u8) -> Option<u8> {
        let (typed, n) = (&self.chars, self.chars.len());
        let max = max.min(self.typos_allowed);
        // `text` has at most as many characters as bytes.
        if max == 0 || n > MAX_TYPO_CHARS || text.len() + usize::from(max) < n {
            return None;
        }
        // `row[i]` is the distance from the first `i` characters typed to those of `text` so far.
        let mut row: [u8; MAX_TYPO_CHARS + 1] = std::array::from_fn(|i| i as u8);
        let mut row_before = row;
        let mut c_before = None;
        let mut low_before = 0;
        let mut best = u8::MAX;
        for (at, c) in (1_u8..).zip(text.chars()) {
            let mut next = [at; MAX_TYPO_CHARS + 1];
            let mut low = at;
            let mut ends_swapped = false;
            for i in 1..=n {
                let mut typos = (row[i - 1] + u8::from(typed[i - 1] != c))
                    .min(row[i] + 1)
                    .min(next[i - 1] + 1);
                ends_swapped = i > 1 && typed[i - 2] == c && c_before == Some(typed[i - 1]);
                if ends_swapped {
                    typos = typos.min(row_before[i - 2] + 1);
                }
                next[i] = typos;
                low = low.min(typos);
            }
            // The start of `text` has to end as typed, or every wrong last letter would be a typo.
            if n >= MIN_TYPO_PREFIX_CHARS && (ends_swapped || typed.last() == Some(&c)) {
                best = best.min(next[n]);
            }
            // A swap reaches back two rows.
            if low > max && low_before > max {
                return (best <= max).then_some(best);
            }
            (row_before, row, c_before, low_before) = (row, next, Some(c), low);
        }
        let typos = best.min(row[n]);
        (typos <= max).then_some(typos)
    }
}

/// A search as typed, lowercased, and the same with accents removed. It has no `Debug`, so that no
/// log quotes a search.
pub(crate) struct SearchQuery {
    plain: String,
    folded: Typed,
    /// The words of `folded`, longest first.
    words: Vec<Typed>,
}

impl SearchQuery {
    pub(crate) fn new(query: &str) -> Self {
        let folded = fold_for_search(query);
        let mut words: Vec<Typed> = words(&folded).map(Typed::new).collect();
        words.sort_by_key(|word| std::cmp::Reverse(word.chars.len()));
        Self {
            plain: query.to_lowercase(),
            folded: Typed::new(&folded),
            words,
        }
    }

    /// How well `name` matches, lowest first, or `None` when it does not. `tier` compares a
    /// lowercase name with a lowercase query. The flag is set when that tier needs accents to be
    /// ignored, so `iván` finds `Iván` before `Ivan`, and `ivan` the other way round.
    pub(crate) fn rank<T: Ord>(
        &self,
        name: &str,
        tier: impl Fn(&str, &str) -> Option<T>,
    ) -> Option<(T, bool)> {
        let lower = name.to_lowercase();
        self.rank_folded(&lower, &fold_lowercase(&lower), tier)
    }

    /// [`SearchQuery::rank`] for a name in lowercase, and the same with accents removed.
    fn rank_folded<T: Ord>(
        &self,
        lower: &str,
        folded: &str,
        tier: impl Fn(&str, &str) -> Option<T>,
    ) -> Option<(T, bool)> {
        let plain = tier(lower, &self.plain).map(|t| (t, false));
        let folded = tier(folded, &self.folded.text).map(|t| (t, true));
        plain.into_iter().chain(folded).min()
    }

    /// Whether `text` contains the query, ignoring case and accents.
    pub(crate) fn contains(&self, text: &str) -> bool {
        self.rank(text, |hay, needle| hay.contains(needle).then_some(()))
            .is_some()
    }

    /// How well `text` matches: `(not_prefix, folded_only)`, lowest first.
    pub(crate) fn prefix_or_contains(&self, text: &str) -> Option<(bool, bool)> {
        self.rank(text, prefix_or_contains)
    }

    /// How well the name of somebody matches: as [`SearchQuery::prefix_or_contains`] says, or else
    /// by its words in any order, or with up to [`typos_allowed`] typos.
    pub(crate) fn match_name(&self, name: &str) -> Option<NameMatch> {
        let lower = name.to_lowercase();
        let folded = fold_lowercase(&lower);
        match self.rank_folded(&lower, &folded, prefix_or_contains) {
            Some((not_prefix, folded_only)) => Some(NameMatch::Contains {
                not_prefix,
                folded_only,
            }),
            None => self.match_loosely(&folded),
        }
    }

    /// [`SearchQuery::match_name`] for a folded name that does not contain the search.
    fn match_loosely(&self, name: &str) -> Option<NameMatch> {
        let allowed = typos_allowed(self.folded.chars.len());
        let by_words = self.typos_by_words(name, allowed);
        if by_words == Some(0) {
            return Some(NameMatch::Words);
        }
        // Finds a space too many or missing.
        let whole = self.folded.typos_in(name, by_words.unwrap_or(allowed));
        by_words
            .into_iter()
            .chain(whole)
            .min()
            .map(NameMatch::Typos)
    }

    /// The typos, at most `allowed`, with which each word of the search is or starts another word
    /// of `name`. The longest words of the search choose first.
    fn typos_by_words(&self, name: &str, allowed: u8) -> Option<u8> {
        if self.words.is_empty() {
            return None;
        }
        let mut taken = 0_u64;
        let mut total = 0;
        for word in &self.words {
            let mut best: Option<(u8, u64)> = None;
            for (bit, text) in (0..u64::BITS).map(|i| 1 << i).zip(words(name)) {
                if taken & bit != 0 {
                    continue;
                }
                if text.starts_with(&word.text) {
                    best = Some((0, bit));
                    break;
                }
                if let Some(typos) = word.typos_in(text, allowed - total)
                    && best.is_none_or(|(least, _)| typos < least)
                {
                    best = Some((typos, bit));
                }
            }
            let (typos, bit) = best?;
            total += typos;
            taken |= bit;
        }
        Some(total)
    }
}

/// `Some` if `text` contains `query`, with whether it starts elsewhere than `text` does.
fn prefix_or_contains(text: &str, query: &str) -> Option<bool> {
    text.contains(query).then(|| !text.starts_with(query))
}

fn is_hangul_han_or_kana(c: char) -> bool {
    matches!(
        c,
        '\u{1100}'..='\u{11ff}'
            | '\u{3005}'..='\u{3007}'
            | '\u{3040}'..='\u{30ff}'
            | '\u{3130}'..='\u{318f}'
            | '\u{31f0}'..='\u{31ff}'
            | '\u{3400}'..='\u{4dbf}'
            | '\u{4e00}'..='\u{9fff}'
            | '\u{a960}'..='\u{a97f}'
            | '\u{ac00}'..='\u{d7ff}'
            | '\u{f900}'..='\u{faff}'
            | '\u{ff66}'..='\u{ffdc}'
            | '\u{20000}'..='\u{3ffff}'
    )
}

fn is_combining_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036f}'
            | '\u{1ab0}'..='\u{1aff}'
            | '\u{1dc0}'..='\u{1dff}'
            | '\u{fe20}'..='\u{fe2f}'
    )
}

/// The unaccented spelling of a lowercase accented letter from Latin-1, Latin Extended-A and B,
/// or Latin Extended Additional, and of a few that Unicode does not decompose, such as `ø`, `ł`,
/// `ß`, and `æ`.
///
/// Latin Extended Additional alternates upper and lower case, so its ranges span both.
fn base_letters(c: char) -> Option<&'static str> {
    Some(match c {
        'à'..='å'
        | 'ā'
        | 'ă'
        | 'ą'
        | 'ǎ'
        | 'ǟ'
        | 'ǡ'
        | 'ǻ'
        | 'ȁ'
        | 'ȃ'
        | 'ȧ'
        | 'ḁ'
        | 'ẚ'
        | 'ạ'..='ặ' => "a",
        'ḃ'..='ḇ' => "b",
        'æ' | 'ǣ' | 'ǽ' => "ae",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' | 'ḉ' => "c",
        'ð' | 'ď' | 'đ' | 'ḋ'..='ḓ' => "d",
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ȅ' | 'ȇ' | 'ȩ' | 'ḕ'..='ḝ' | 'ẹ'..='ệ' => {
            "e"
        }
        'ḟ' => "f",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' | 'ǥ' | 'ǧ' | 'ǵ' | 'ḡ' => "g",
        'ĥ' | 'ħ' | 'ȟ' | 'ḣ'..='ḫ' | 'ẖ' => "h",
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ǐ' | 'ȉ' | 'ȋ' | 'ḭ'..='ḯ' | 'ỉ'..='ị' => {
            "i"
        }
        'ĳ' => "ij",
        'ĵ' | 'ǰ' => "j",
        'ķ' | 'ĸ' | 'ǩ' | 'ḱ'..='ḵ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' | 'ḷ'..='ḽ' => "l",
        'ḿ'..='ṃ' => "m",
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' | 'ŋ' | 'ǹ' | 'ṅ'..='ṋ' => "n",
        'ò'..='ö'
        | 'ø'
        | 'ō'
        | 'ŏ'
        | 'ő'
        | 'ơ'
        | 'ǒ'
        | 'ǫ'
        | 'ǭ'
        | 'ǿ'
        | 'ȍ'
        | 'ȏ'
        | 'ȫ'
        | 'ȭ'
        | 'ȯ'
        | 'ȱ'
        | 'ṍ'..='ṓ'
        | 'ọ'..='ợ' => "o",
        'œ' => "oe",
        'ṕ'..='ṗ' => "p",
        'ŕ' | 'ŗ' | 'ř' | 'ȑ' | 'ȓ' | 'ṙ'..='ṟ' => "r",
        'ß' => "ss",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' | 'ſ' | 'ṡ'..='ṩ' | 'ẛ' => "s",
        'ţ' | 'ť' | 'ŧ' | 'ț' | 'ṫ'..='ṱ' | 'ẗ' => "t",
        'þ' => "th",
        'ù'..='ü'
        | 'ũ'
        | 'ū'
        | 'ŭ'
        | 'ů'
        | 'ű'
        | 'ų'
        | 'ư'
        | 'ǔ'
        | 'ǖ'
        | 'ǘ'
        | 'ǚ'
        | 'ǜ'
        | 'ȕ'
        | 'ȗ'
        | 'ṳ'..='ṻ'
        | 'ụ'..='ự' => "u",
        'ṽ'..='ṿ' => "v",
        'ŵ' | 'ẁ'..='ẉ' | 'ẘ' => "w",
        'ẋ'..='ẍ' => "x",
        'ý' | 'ÿ' | 'ŷ' | 'ȳ' | 'ẏ' | 'ẙ' | 'ỳ'..='ỹ' => "y",
        'ź' | 'ż' | 'ž' | 'ẑ'..='ẕ' => "z",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latin_accents_fold_whether_precomposed_or_combining() {
        for (name, folded) in [
            ("Iván García", "ivan garcia"),
            ("Iva\u{301}n", "ivan"),
            ("Ñandú", "nandu"),
            ("N\u{303}andu\u{301}", "nandu"),
            ("Çağrı Güneş", "cagri gunes"),
            ("İstanbul", "istanbul"),
            ("Straße", "strasse"),
            ("Søren Kjærgård", "soren kjaergard"),
            ("Łukasz Żółć", "lukasz zolc"),
            ("Đặng Thị Phượng", "dang thi phuong"),
            ("Ștefan Țepeș", "stefan tepes"),
            ("Muḥammad Ṣāliḥ", "muhammad salih"),
            ("Muh\u{323}ammad", "muhammad"),
            ("Ẃyn Ẍ ẞ", "wyn x ss"),
        ] {
            assert_eq!(fold_for_search(name), folded, "{name}");
        }
    }

    #[test]
    fn ranges_hold_lowercase_forms_of_one_letter() {
        // `to_lowercase` ran first, so a range may span both cases but never another base letter.
        for (range, base) in [
            ('ḃ'..='ḇ', "b"),
            ('ḋ'..='ḓ', "d"),
            ('ḕ'..='ḝ', "e"),
            ('ḣ'..='ḫ', "h"),
            ('ḭ'..='ḯ', "i"),
            ('ḱ'..='ḵ', "k"),
            ('ḷ'..='ḽ', "l"),
            ('ḿ'..='ṃ', "m"),
            ('ṅ'..='ṋ', "n"),
            ('ṍ'..='ṓ', "o"),
            ('ṕ'..='ṗ', "p"),
            ('ṙ'..='ṟ', "r"),
            ('ṡ'..='ṩ', "s"),
            ('ṫ'..='ṱ', "t"),
            ('ṳ'..='ṻ', "u"),
            ('ṽ'..='ṿ', "v"),
            ('ẁ'..='ẉ', "w"),
            ('ẋ'..='ẍ', "x"),
            ('ẑ'..='ẕ', "z"),
            ('ạ'..='ặ', "a"),
            ('ẹ'..='ệ', "e"),
            ('ỉ'..='ị', "i"),
            ('ọ'..='ợ', "o"),
            ('ụ'..='ự', "u"),
            ('ỳ'..='ỹ', "y"),
        ] {
            for c in range {
                assert_eq!(fold_for_search(&c.to_string()), base, "{c}");
            }
        }
    }

    #[test]
    fn a_name_spelled_as_typed_ranks_before_one_that_needs_folding() {
        let prefix = |name: &str, query: &str| name.starts_with(query).then_some(());
        let rank = |query: &str, name: &str| SearchQuery::new(query).rank(name, prefix);
        assert_eq!(rank("IVÁN", "Iván García"), Some(((), false)));
        assert_eq!(rank("iván", "Ivan Petrov"), Some(((), true)));
        assert_eq!(rank("ivan", "Ivan Petrov"), Some(((), false)));
        assert_eq!(rank("ivan", "Iván García"), Some(((), true)));
        assert_eq!(rank("ivo", "Iván García"), None);
    }

    fn typos(n: u8) -> Option<NameMatch> {
        Some(NameMatch::Typos(n))
    }

    fn contains(not_prefix: bool, folded_only: bool) -> Option<NameMatch> {
        Some(NameMatch::Contains {
            not_prefix,
            folded_only,
        })
    }

    #[test]
    fn names_rank_from_typed_to_resembling() {
        let ranked = [
            ("Iván García", contains(false, false)),
            ("Ivan García", contains(false, true)),
            ("Don Iván García", contains(true, false)),
            ("Don Ivan Garcia", contains(true, true)),
            ("García, Iván", Some(NameMatch::Words)),
            ("Ivna García", typos(1)),
            ("Ivna Garzía", typos(2)),
        ];
        let query = SearchQuery::new("Iván García");
        for (name, rank) in ranked {
            assert_eq!(query.match_name(name), rank, "{name}");
        }
        assert!(ranked.is_sorted_by(|(_, a), (_, b)| a < b));
        assert_eq!(query.match_name("Ivonne Garza"), None);
    }

    #[test]
    fn typos_are_found_in_names_and_their_starts() {
        for (query, name, rank) in [
            // One edit of each kind.
            ("ivna", "Iván García", typos(1)),
            ("ivn", "Iván García", typos(1)),
            ("ivvan", "Iván García", typos(1)),
            ("iven", "Iván García", typos(1)),
            ("vian", "Iván García", typos(1)),
            ("gacria", "Iván García", typos(1)),
            ("GÁCRIA", "Iván García", typos(1)),
            // The start of a longer word.
            ("codr", "Cordelia Lear", typos(1)),
            ("kordel", "Cordelia Lear", typos(1)),
            // Two edits.
            ("crodleia", "Cordelia Lear", typos(2)),
            ("kordelya", "Cordelia Lear", typos(2)),
            ("cordlia laer", "Cordelia Lear", typos(2)),
            // Spaces, order, and words in between.
            ("cordelialear", "Cordelia Lear", typos(1)),
            ("cor delia", "Cordelia Lear", typos(1)),
            ("lear cord", "Cordelia Lear", Some(NameMatch::Words)),
            ("laer cordelia", "Cordelia Lear", typos(1)),
            ("ivan garcia", "Iván María García", Some(NameMatch::Words)),
            ("jean luc", "Jean-Luc Picard", Some(NameMatch::Words)),
            (
                "prince lear",
                "Cordelia Lear, Hamlet Prince",
                Some(NameMatch::Words),
            ),
            ("sam smiht 31", "Sam Smith 31", typos(1)),
            // Cyrillic, where nothing folds.
            ("юляи", "Юлия Иванова", typos(1)),
        ] {
            assert_eq!(SearchQuery::new(query).match_name(name), rank, "{query}");
        }
    }

    #[test]
    fn short_and_unlike_searches_find_nothing_close() {
        for (query, name) in [
            // Too short for a typo.
            ("i", "Oscar"),
            ("vi", "Iván García"),
            ("iz", "Iván García"),
            ("xy zq", "Iván García"),
            // Three characters are not compared with the start of a longer name.
            ("ann", "Andrew Smith"),
            ("ivx", "Ivanka Petrova"),
            // A start has to end as typed.
            ("mark", "Maria Lopez"),
            // One typo too many for the length.
            ("vina", "Iván García"),
            ("korde", "Gordon Bell"),
            ("kordelyx", "Cordelia Lear"),
            ("zzzzzz", "Cordelia Lear"),
            // Each word of the search needs its own.
            ("lear lear", "Cordelia Lear"),
            ("cordelia zz", "Cordelia Lear"),
            // Another number is no typo.
            ("room 13", "Room 12"),
            ("room13", "Room12"),
            ("sam smiht 31", "Sam Smith 32"),
            ("김민수", "김민지"),
            ("김민수", "김영수"),
            ("김민수", "박민수"),
            ("王小明", "王小红"),
            ("たなか", "たなべ"),
            ("ｱﾝﾅ", "ｱﾝﾇ"),
            ("サクラ", "サクヤ"),
            ("...", "Iván García"),
        ] {
            assert_eq!(SearchQuery::new(query).match_name(name), None, "{query}");
        }
        for name in ["김민수", "王小明", "たなか", "サクラ"] {
            let rank = SearchQuery::new(name).match_name(name);
            assert_eq!(rank, contains(false, false), "{name}");
        }
        assert_eq!(
            SearchQuery::new("小明 王").match_name("王 小明"),
            Some(NameMatch::Words)
        );
        // As far as a comparison goes, and past it.
        for n in [MAX_TYPO_CHARS, MAX_TYPO_CHARS + 1, 1_000] {
            let name = "a".repeat(n);
            let query = SearchQuery::new(&format!("{}b", "a".repeat(n - 1)));
            let rank = (n <= MAX_TYPO_CHARS).then_some(NameMatch::Typos(1));
            assert_eq!(query.match_name(&name), rank, "{n}");
        }
    }

    /// A plain, slow distance with the same edits, to check [`Typed::typos_in`] against.
    fn slow_typos(a: &[char], b: &[char]) -> usize {
        match (a, b) {
            ([], rest) | (rest, []) => rest.len(),
            ([a_start @ .., x], [b_start @ .., y]) => {
                let mut least = (slow_typos(a_start, b_start) + usize::from(x != y))
                    .min(slow_typos(a_start, b) + 1)
                    .min(slow_typos(a, b_start) + 1);
                if let ([a_rest @ .., w], [b_rest @ .., v]) = (a_start, b_start)
                    && (x, w) == (v, y)
                {
                    least = least.min(slow_typos(a_rest, b_rest) + 1);
                }
                least
            }
        }
    }

    #[test]
    fn typos_agree_with_the_plain_distance() {
        // Every pair of a search and a word, each of four to six letters out of `a`, `b`.
        let word = |n: u32, bits: u32| -> String {
            let letter = |i| if bits >> i & 1 == 0 { 'a' } else { 'b' };
            (0..n).map(letter).collect()
        };
        let words = || (4..=6).flat_map(|n| (0..1 << n).map(move |bits| (n, bits)));
        for query in words().map(|(n, bits)| word(n, bits)) {
            let typed = Typed::new(&query);
            for text in words().map(|(n, bits)| word(n, bits)) {
                let chars: Vec<char> = text.chars().collect();
                // The start has to end as typed, by itself or as a swapped pair.
                let q = &typed.chars;
                let n = q.len();
                let ends = |end: usize| {
                    let swapped =
                        end > 1 && (chars[end - 1], chars[end - 2]) == (q[n - 2], q[n - 1]);
                    end == chars.len() || chars[end - 1] == q[n - 1] || swapped
                };
                let least = (1..=chars.len())
                    .filter(|end| ends(*end))
                    .map(|end| slow_typos(q, &chars[..end]))
                    .min();
                for max in 1..=2 {
                    let allowed = usize::from(max.min(typed.typos_allowed));
                    let expected = least.filter(|typos| *typos <= allowed);
                    let found = typed.typos_in(&text, max).map(usize::from);
                    assert_eq!(found, expected, "{query} in {text}, at most {max}");
                }
            }
        }
    }

    /// Every key typed ranks everybody.
    #[test]
    fn ranking_five_thousand_people_is_quick() {
        const FIRST: [&str; 8] = [
            "Cordelia",
            "Iván",
            "Søren",
            "Prospero",
            "Beatrice",
            "Hamlet",
            "Zoe",
            "Anna-Lena",
        ];
        const LAST: [&str; 7] = [
            "García",
            "Lear",
            "Kjærgård",
            "Messina",
            "Quinn",
            "Montague",
            "Brabantio",
        ];
        let names: Vec<String> = (0..5_000)
            .map(|i| format!("{} {} {i}", FIRST[i % 8], LAST[i % 7]))
            .collect();
        for text in [
            "zo",
            "gacria",
            "cordelia lear",
            "beatrcie mesina",
            "nobodyatall",
        ] {
            let query = SearchQuery::new(text);
            let start = std::time::Instant::now();
            let old = names.iter().filter(|n| query.contains(n)).count();
            let without = start.elapsed();
            let start = std::time::Instant::now();
            let found = names.iter().filter_map(|n| query.match_name(n)).count();
            let took = start.elapsed();
            println!("{text}: {found} in {took:?}, {old} without typos in {without:?}");
            assert!(found >= old);
            // Far above what it takes, for a busy machine and an unoptimized build.
            assert!(took.as_secs() < 2, "{took:?}");
        }
    }

    #[test]
    fn other_scripts_are_only_lowercased() {
        for text in [
            "مُحَمَّد",
            "שָׁלוֹם",
            "αθήνα",
            "йогурт",
            "田中さん",
            "ガギグ",
            "한국어",
            "สวัสดี",
            "हिन्दी",
        ] {
            assert_eq!(fold_for_search(text), text);
        }
        assert_eq!(fold_for_search("ЮЛИЯ Αθήνα"), "юлия αθήνα");
    }
}
