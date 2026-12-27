//! Folding names for search, so `ivan` finds `Iván`.

/// `s` lowercased, with accents removed from Latin letters. Combining marks that Latin and Greek
/// share are dropped, so decomposed text folds like precomposed text. Arabic vowel signs, Hebrew
/// points, and the letters of other scripts stay.
pub(crate) fn fold_for_search(s: &str) -> String {
    let lower = s.to_lowercase();
    if lower.is_ascii() {
        return lower;
    }
    let mut out = String::with_capacity(lower.len());
    for c in lower.chars() {
        match base_letters(c) {
            Some(base) => out.push_str(base),
            None if is_combining_mark(c) => {}
            None => out.push(c),
        }
    }
    out
}

/// A search as typed, lowercased, and the same with accents removed.
pub(crate) struct SearchQuery {
    plain: String,
    folded: String,
}

impl SearchQuery {
    pub(crate) fn new(query: &str) -> Self {
        Self {
            plain: query.to_lowercase(),
            folded: fold_for_search(query),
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
        let plain = tier(&name.to_lowercase(), &self.plain).map(|t| (t, false));
        let folded = tier(&fold_for_search(name), &self.folded).map(|t| (t, true));
        plain.into_iter().chain(folded).min()
    }

    /// Whether `text` contains the query, ignoring case and accents.
    pub(crate) fn contains(&self, text: &str) -> bool {
        self.rank(text, |hay, needle| hay.contains(needle).then_some(()))
            .is_some()
    }

    /// How well `text` matches: `(not_prefix, folded_only)`, lowest first.
    pub(crate) fn prefix_or_contains(&self, text: &str) -> Option<(bool, bool)> {
        self.rank(text, |hay, needle| {
            hay.contains(needle).then(|| !hay.starts_with(needle))
        })
    }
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
