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

fn is_combining_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036f}'
            | '\u{1ab0}'..='\u{1aff}'
            | '\u{1dc0}'..='\u{1dff}'
            | '\u{fe20}'..='\u{fe2f}'
    )
}

/// The unaccented spelling of a lowercase letter from Latin-1, Latin Extended-A and B, or the
/// Vietnamese part of Latin Extended Additional.
fn base_letters(c: char) -> Option<&'static str> {
    Some(match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ǟ' | 'ǡ' | 'ǻ' | 'ȁ' | 'ȃ' | 'ȧ' | 'ạ'..='ặ' => {
            "a"
        }
        'æ' | 'ǣ' | 'ǽ' => "ae",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'ð' | 'ď' | 'đ' => "d",
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ȅ' | 'ȇ' | 'ȩ' | 'ẹ'..='ệ' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' | 'ǥ' | 'ǧ' | 'ǵ' => "g",
        'ĥ' | 'ħ' | 'ȟ' => "h",
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ǐ' | 'ȉ' | 'ȋ' | 'ỉ'..='ị' => "i",
        'ĳ' => "ij",
        'ĵ' | 'ǰ' => "j",
        'ķ' | 'ĸ' | 'ǩ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' | 'ŋ' | 'ǹ' => "n",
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
        | 'ọ'..='ợ' => "o",
        'œ' => "oe",
        'ŕ' | 'ŗ' | 'ř' | 'ȑ' | 'ȓ' => "r",
        'ß' => "ss",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' | 'ſ' => "s",
        'ţ' | 'ť' | 'ŧ' | 'ț' => "t",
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
        | 'ụ'..='ự' => "u",
        'ŵ' => "w",
        'ý' | 'ÿ' | 'ŷ' | 'ȳ' | 'ỳ'..='ỹ' => "y",
        'ź' | 'ż' | 'ž' => "z",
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
        ] {
            assert_eq!(fold_for_search(name), folded, "{name}");
        }
    }

    #[test]
    fn ranges_hold_lowercase_forms_of_one_letter() {
        // Vietnamese letters alternate upper and lower case, and `to_lowercase` ran first, so a
        // range may span both cases but never another base letter.
        for (range, base) in [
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
