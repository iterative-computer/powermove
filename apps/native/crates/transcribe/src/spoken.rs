//! Words as they are spoken. A speech model writes what it hears in written
//! form ("150,000", "6", "1st", "50%", "$20"), but the word aligner hears
//! letters and the ears hear sounds: a written token has to be read out
//! before it can be timed on the audio or compared with what another
//! recogniser heard. Before this, a token with no letters had no letters to
//! fit, so the aligner left it squeezed between its neighbours and every
//! check built on those times inherited the error (w257).

const ONES: [&str; 20] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
    "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
];
const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
const SCALES: [&str; 5] = ["", "thousand", "million", "billion", "trillion"];

/// Under a thousand, read out.
fn hundreds(n: u64, out: &mut Vec<String>) {
    let (h, rest) = (n / 100, n % 100);
    if h > 0 {
        out.push(ONES[h as usize].into());
        out.push("hundred".into());
    }
    if rest >= 20 {
        out.push(TENS[(rest / 10) as usize].into());
        if rest % 10 > 0 {
            out.push(ONES[(rest % 10) as usize].into());
        }
    } else if rest > 0 || h == 0 {
        out.push(ONES[rest as usize].into());
    }
}
/// A whole number read out ("150000" → one hundred fifty thousand).
fn cardinal(n: u64) -> Vec<String> {
    if n == 0 {
        return vec!["zero".into()];
    }
    let mut groups = vec![];
    let mut rest = n;
    while rest > 0 {
        groups.push(rest % 1000);
        rest /= 1000;
    }
    let mut out = vec![];
    for (scale, &g) in groups.iter().enumerate().rev() {
        if g == 0 {
            continue;
        }
        hundreds(g, &mut out);
        if let Some(s) = SCALES.get(scale).filter(|s| !s.is_empty()) {
            out.push((*s).into());
        }
    }
    out
}
/// A year said in pairs ("1994" → nineteen ninety four, "2024" → twenty
/// twenty four); the round thousands and the 2000s' first decade are said
/// as numbers.
fn year(n: u64) -> Vec<String> {
    let (hi, lo) = (n / 100, n % 100);
    if n % 1000 < 10 || (2000..2010).contains(&n) {
        return cardinal(n);
    }
    let mut out = cardinal(hi);
    if lo == 0 {
        out.push("hundred".into());
    } else if lo < 10 {
        out.push("oh".into());
        out.extend(cardinal(lo));
    } else {
        out.extend(cardinal(lo));
    }
    out
}
/// The ordinal of a number's last word ("twenty two" → twenty second).
fn ordinal(mut words: Vec<String>) -> Vec<String> {
    if let Some(last) = words.pop() {
        let spoken = match last.as_str() {
            "one" => "first".into(),
            "two" => "second".into(),
            "three" => "third".into(),
            "five" => "fifth".into(),
            "eight" => "eighth".into(),
            "nine" => "ninth".into(),
            "twelve" => "twelfth".into(),
            w if w.ends_with('y') => format!("{}ieth", &w[..w.len() - 1]),
            w => format!("{w}th"),
        };
        words.push(spoken);
    }
    words
}
/// Digits read one by one ("0.25" → zero point two five).
fn digits(s: &str) -> Vec<String> {
    s.chars().filter_map(|c| c.to_digit(10)).map(|d| ONES[d as usize].to_string()).collect()
}
/// A run of digits with its thousands commas and decimal point, read out.
fn number(s: &str) -> Option<Vec<String>> {
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (s, None),
    };
    let grouped = whole.contains(',');
    if grouped {
        // "150,000": groups of three after the first.
        let mut parts = whole.split(',');
        let first = parts.next()?;
        if first.is_empty() || first.len() > 3 || !parts.clone().all(|p| p.len() == 3) {
            return None;
        }
    }
    let plain: String = whole.chars().filter(|c| *c != ',').collect();
    if plain.is_empty() && frac.is_none() {
        return None;
    }
    if !plain.chars().all(|c| c.is_ascii_digit()) || frac.is_some_and(|f| f.is_empty() || !f.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let mut out = if plain.is_empty() {
        vec![]
    } else if plain.len() > 15 {
        digits(&plain)
    } else {
        let n: u64 = plain.parse().ok()?;
        if !grouped && frac.is_none() && plain.len() == 4 && (1100..=2099).contains(&n) {
            year(n)
        } else if plain.len() > 1 && plain.starts_with('0') {
            digits(&plain)
        } else {
            cardinal(n)
        }
    };
    if let Some(f) = frac {
        out.push("point".into());
        out.extend(digits(f));
    }
    Some(out)
}
/// What a symbol is called when it is read out.
fn symbol(c: char) -> Option<&'static str> {
    Some(match c {
        '%' => "percent",
        '&' => "and",
        '+' => "plus",
        '@' => "at",
        '=' => "equals",
        '#' => "number",
        '°' => "degrees",
        _ => return None,
    })
}
/// A currency sign and the unit it is read as after the amount.
fn currency(c: char) -> Option<(&'static str, &'static str)> {
    Some(match c {
        '$' => ("dollar", "dollars"),
        '£' => ("pound", "pounds"),
        '€' => ("euro", "euros"),
        '¥' => ("yen", "yen"),
        _ => return None,
    })
}
/// One written word as the words a speaker says for it, lower case, letters
/// and apostrophes only ("150,000" → ["one", "hundred", "fifty",
/// "thousand"], "$20" → ["twenty", "dollars"], "21st" → ["twenty",
/// "first"], "it's" → ["it's"]). A word with nothing to say is empty.
pub fn spoken(word: &str) -> Vec<String> {
    let word = word.trim();
    let mut out: Vec<String> = vec![];
    // Leading currency, then the rest of the token in runs of digits
    // (with their separators), letters and symbols.
    let mut chars: Vec<char> = word.chars().collect();
    let money = chars.first().copied().and_then(currency);
    if money.is_some() {
        chars.remove(0);
    }
    let mut i = 0;
    let mut amount: Option<u64> = None;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit) && !chars.get(i.wrapping_sub(1)).is_some_and(|p| p.is_alphabetic())) {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_digit()
                    || ((chars[i] == ',' || chars[i] == '.') && chars.get(i + 1).is_some_and(char::is_ascii_digit)))
            {
                i += 1;
            }
            let run: String = chars[start..i].iter().collect();
            let said = number(&run).unwrap_or_else(|| digits(&run));
            amount = run.chars().filter(|c| *c != ',').collect::<String>().parse().ok();
            // An ordinal suffix ("1st", "22nd", "3rd", "4th").
            let rest: String = chars[i..].iter().take(2).collect::<String>().to_lowercase();
            if ["st", "nd", "rd", "th"].contains(&rest.as_str()) && !chars.get(i + 2).is_some_and(|c| c.is_alphabetic()) {
                out.extend(ordinal(said));
                i += 2;
            } else {
                out.extend(said);
            }
            continue;
        }
        if c.is_alphabetic() || c == '\'' || c == '’' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphabetic() || chars[i] == '\'' || chars[i] == '’') {
                i += 1;
            }
            let run: String = chars[start..i]
                .iter()
                .map(|c| if *c == '’' { '\'' } else { *c })
                .flat_map(|c| c.to_lowercase())
                .collect();
            let run = run.trim_matches('\'').to_owned();
            if !run.is_empty() {
                out.push(run);
            }
            continue;
        }
        if let Some(name) = symbol(c) {
            out.push(name.into());
        }
        i += 1;
    }
    if let Some((one, many)) = money {
        out.push(if amount == Some(1) { one } else { many }.into());
    }
    out
}
/// A run of text as spoken words, in order.
#[cfg(test)]
fn spoken_text(text: &str) -> Vec<String> {
    text.split_whitespace().flat_map(spoken).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn s(w: &str) -> String {
        spoken(w).join(" ")
    }
    #[test]
    fn numbers_are_read_out() {
        assert_eq!(s("150,000"), "one hundred fifty thousand");
        assert_eq!(s("6"), "six");
        assert_eq!(s("60,000"), "sixty thousand");
        assert_eq!(s("1,000,005"), "one million five");
        assert_eq!(s("12"), "twelve");
        assert_eq!(s("101"), "one hundred one");
        assert_eq!(s("3.5"), "three point five");
        assert_eq!(s("0.25"), "zero point two five");
        assert_eq!(s("007"), "zero zero seven");
        assert_eq!(s("1994"), "nineteen ninety four");
        assert_eq!(s("2024"), "twenty twenty four");
        assert_eq!(s("2005"), "two thousand five");
        assert_eq!(s("1900"), "nineteen hundred");
        assert_eq!(s("1905"), "nineteen oh five");
        assert_eq!(s("3000"), "three thousand");
    }
    #[test]
    fn signs_suffixes_and_punctuation() {
        assert_eq!(s("150,000."), "one hundred fifty thousand");
        assert_eq!(s("views,"), "views");
        assert_eq!(s("It's"), "it's");
        assert_eq!(s("bro’s"), "bro's");
        assert_eq!(s("50%"), "fifty percent");
        assert_eq!(s("$20"), "twenty dollars");
        assert_eq!(s("$1"), "one dollar");
        assert_eq!(s("21st"), "twenty first");
        assert_eq!(s("3rd"), "third");
        assert_eq!(s("40th"), "fortieth");
        assert_eq!(s("12th"), "twelfth");
        assert_eq!(s("10k"), "ten k");
        assert_eq!(s("R&D"), "r and d");
        assert_eq!(s("—"), "");
        assert_eq!(s("..."), "");
        assert_eq!(spoken_text("1 million views, 6 million"), ["one", "million", "views", "six", "million"]);
    }
}
