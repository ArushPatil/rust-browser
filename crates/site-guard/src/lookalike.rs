//! Addresses made to look like a site people trust: `hdfcbnak.com`, `kotak-login.net`,
//! `kotak.com.verify-now.in`, or a name spelt with Cyrillic letters that look Latin.

use crate::{BANK_SITES, host_matches};

/// Sites people are most often tricked into signing in to a copy of. Banks come from
/// [`BANK_SITES`] too.
pub const PROTECTED_SITES: &[&str] = &[
    "google.com",
    "gmail.com",
    "youtube.com",
    "microsoft.com",
    "microsoftonline.com",
    "live.com",
    "outlook.com",
    "office.com",
    "apple.com",
    "icloud.com",
    "amazon.in",
    "amazon.com",
    "flipkart.com",
    "facebook.com",
    "instagram.com",
    "whatsapp.com",
    "linkedin.com",
    "github.com",
    "netflix.com",
    "dropbox.com",
    "zerodha.com",
    "groww.in",
    "upstox.com",
    "uidai.gov.in",
];

/// Words that, next to a brand name in someone else's domain, point to a fake sign-in
/// page (`kotak-netbanking.com`, `secure-hdfcbank.in`).
const BAIT_WORDS: &[&str] = &[
    "login",
    "signin",
    "secure",
    "security",
    "verify",
    "verification",
    "update",
    "kyc",
    "netbanking",
    "banking",
    "online",
    "support",
    "account",
    "accounts",
    "auth",
    "reward",
    "rewards",
    "refund",
    "alert",
    "help",
    "service",
    "customer",
    "care",
    "unlock",
    "otp",
];

/// What makes an address look like another site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookalike {
    /// Mixes letters from different alphabets in one name, such as Latin with Cyrillic.
    MixedAlphabets,
    /// Reads as `domain` but is a different site.
    Imitates { domain: String, how: Imitation },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Imitation {
    /// Letters from another alphabet that look the same (`аpple.com` with a Cyrillic а).
    LookalikeLetters,
    /// Digits or letter pairs standing in for letters (`paypa1.com`, `rnicrosoft.com`).
    LookalikeSpelling,
    /// One letter added, dropped, swapped or changed (`hdfcbnak.com`).
    Typo,
    /// The brand with a bait word in someone else's domain (`kotak-login.net`).
    BrandWithBait,
    /// The real domain at the front of someone else's (`kotak.com.verify-now.in`).
    InsideAnotherSite,
}

impl Lookalike {
    /// A sentence for the notice that stops the page.
    pub fn describe(&self, host: &str) -> String {
        match self {
            Lookalike::MixedAlphabets => {
                format!("{host} mixes letters from different alphabets, a trick used by fake sites")
            }
            Lookalike::Imitates { domain, how } => {
                let site = registrable_domain(host);
                match how {
                    Imitation::InsideAnotherSite => format!(
                        "This address starts with {domain} but the site is {site}, which may be fake"
                    ),
                    _ => format!("{site} looks like {domain} but isn't it, so it may be fake"),
                }
            }
        }
    }
}

/// The part of a host its owner registered: the last two labels, or three for names like
/// `example.co.in`. A close guess without the public suffix list.
pub fn registrable_domain(host: &str) -> String {
    let labels: Vec<&str> = host.split('.').filter(|l| !l.is_empty()).collect();
    let keep = match labels.as_slice() {
        [.., second, last]
            if last.len() == 2
                && labels.len() > 2
                && matches!(
                    *second,
                    "co" | "com" | "org" | "net" | "gov" | "ac" | "edu" | "bank" | "nic" | "res"
                ) =>
        {
            3
        }
        _ => 2,
    };
    labels[labels.len().saturating_sub(keep)..].join(".")
}

/// The name part of a registrable domain: `hdfcbank` for `hdfcbank.com`.
fn brand_of(domain: &str) -> &str {
    domain.split('.').next().unwrap_or(domain)
}

/// Every protected site, banks included, with the brand name to compare against.
fn protected() -> impl Iterator<Item = (&'static str, &'static str)> {
    PROTECTED_SITES
        .iter()
        .chain(BANK_SITES.iter())
        .copied()
        // A bare suffix (`bank.in`, `sbi`) has no brand of its own to imitate.
        .filter(|domain| domain.contains('.') && *domain != "bank.in")
        .map(|domain| (domain, brand_of(domain)))
        .filter(|(_, brand)| brand.len() >= 4)
}

/// Whether `host` is one of the protected sites or a subdomain of one.
pub fn is_protected(host: &str) -> bool {
    PROTECTED_SITES
        .iter()
        .chain(BANK_SITES.iter())
        .any(|domain| host_matches(host, domain))
}

/// Checks a host (as the address bar has it, lower case, `xn--` for non-ASCII names) for
/// the tricks fake sites use. `None` for the real sites and anything that doesn't look
/// like one.
pub fn find_lookalike(host: &str) -> Option<Lookalike> {
    if host.is_empty() || host.parse::<std::net::IpAddr>().is_ok() || is_protected(host) {
        return None;
    }
    let (unicode, _) = idna::domain_to_unicode(host);
    let unicode = unicode.to_lowercase();
    let registered = registrable_domain(&unicode);
    let label = brand_of(&registered);

    if unicode.split('.').any(mixes_alphabets) {
        return Some(Lookalike::MixedAlphabets);
    }

    let non_ascii = !label.is_ascii();
    // '1' and '|' pass for either 'i' or 'l', so try both readings.
    let skeletons = [skeleton(label), skeleton(&label.replace(['1', '|'], "l"))];
    for (domain, brand) in protected() {
        let imitates = |how| {
            Some(Lookalike::Imitates {
                domain: domain.to_owned(),
                how,
            })
        };
        if skeletons.iter().any(|s| s == brand) && label != brand {
            return imitates(if non_ascii {
                Imitation::LookalikeLetters
            } else {
                Imitation::LookalikeSpelling
            });
        }
        // Short names have too many real neighbours (kotak and kodak, apple and apply).
        if brand.len() >= 6 && label != brand && one_edit_apart(label, brand) {
            return imitates(Imitation::Typo);
        }
        let tokens: Vec<&str> = label
            .split(|c: char| c == '-' || c.is_ascii_digit())
            .filter(|t| !t.is_empty())
            .collect();
        if tokens.len() > 1
            && tokens.contains(&brand)
            && tokens.iter().any(|t| BAIT_WORDS.contains(t))
        {
            return imitates(Imitation::BrandWithBait);
        }
        // `kotak.com.verify-now.in`: the real domain, then more, on another site.
        let before = unicode
            .strip_suffix(registered.as_str())
            .unwrap_or_default()
            .trim_end_matches('.');
        if !before.is_empty()
            && (before == domain
                || before.ends_with(&format!(".{domain}"))
                || before.contains(&format!("{domain}."))
                || before
                    .split(['.', '-'])
                    .any(|part| part == brand && brand.len() >= 5))
        {
            return imitates(Imitation::InsideAnotherSite);
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Alphabet {
    Latin,
    Cyrillic,
    Greek,
    Armenian,
}

fn alphabet(c: char) -> Option<Alphabet> {
    match c as u32 {
        0x41..=0x5A | 0x61..=0x7A | 0xC0..=0x24F | 0x1E00..=0x1EFF => Some(Alphabet::Latin),
        0x370..=0x3FF | 0x1F00..=0x1FFF => Some(Alphabet::Greek),
        0x400..=0x52F => Some(Alphabet::Cyrillic),
        0x530..=0x58F => Some(Alphabet::Armenian),
        _ => None,
    }
}

/// A label that uses Latin together with Cyrillic, Greek or Armenian letters, or two of
/// those. Other scripts (Devanagari, Chinese) mixed with Latin are left alone.
fn mixes_alphabets(label: &str) -> bool {
    let mut seen: Option<Alphabet> = None;
    for alphabet in label.chars().filter_map(alphabet) {
        match seen {
            None => seen = Some(alphabet),
            Some(first) if first != alphabet => return true,
            _ => {}
        }
    }
    false
}

/// What a label reads as: lookalike letters, accents, digits and letter pairs turned into
/// the plain Latin letters they pass for.
fn skeleton(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    for c in label.chars() {
        let mapped = match c {
            'а' | 'α' | 'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ɑ' => 'a',
            'Ь' | 'ь' | 'Ꮟ' => 'b',
            'с' | 'ϲ' | 'ç' | 'ć' => 'c',
            'ԁ' | 'ɗ' => 'd',
            'е' | 'ε' | 'è' | 'é' | 'ê' | 'ë' | 'ё' => 'e',
            'ɡ' | 'ց' => 'g',
            'һ' | 'հ' => 'h',
            'і' | 'ι' | 'ì' | 'í' | 'î' | 'ï' | 'ı' | 'ɩ' | '1' | '!' | '|' => 'i',
            'ј' | 'ϳ' => 'j',
            'κ' | 'к' => 'k',
            'ӏ' | 'ł' | 'ⅼ' => 'l',
            'м' => 'm',
            'ո' | 'ñ' | 'ń' => 'n',
            'о' | 'ο' | 'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'օ' | '0' => 'o',
            'р' | 'ρ' => 'p',
            'ԛ' => 'q',
            'ѕ' | '5' | '$' => 's',
            'т' | 'τ' => 't',
            'υ' | 'ù' | 'ú' | 'û' | 'ü' | 'ս' => 'u',
            'ν' | 'ѵ' => 'v',
            'ԝ' | 'ѡ' => 'w',
            'х' | 'χ' => 'x',
            'у' | 'ү' | 'ý' | 'ÿ' => 'y',
            other => other,
        };
        out.push(mapped);
    }
    out.replace("rn", "m").replace("vv", "w")
}

/// Whether two names differ by one letter added, dropped, changed, or two neighbours
/// swapped.
fn one_edit_apart(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a == b {
        return false;
    }
    let (la, lb) = (a.len(), b.len());
    if la.abs_diff(lb) > 1 {
        return false;
    }
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (ra, rb) = (
        la - prefix - suffix.min(la - prefix),
        lb - prefix - suffix.min(lb - prefix),
    );
    match (ra, rb) {
        (1, 0) | (0, 1) | (1, 1) => true,
        (2, 2) => a[prefix] == b[prefix + 1] && a[prefix + 1] == b[prefix],
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn imitates(host: &str) -> Option<(String, Imitation)> {
        match find_lookalike(host)? {
            Lookalike::Imitates { domain, how } => Some((domain, how)),
            Lookalike::MixedAlphabets => None,
        }
    }

    #[test]
    fn real_sites_pass() {
        for host in [
            "netbanking.kotak.com",
            "www.hdfcbank.com",
            "accounts.google.com",
            "retail.onlinesbi.sbi",
            "kotak.bank.in",
            "docs.rs",
            "news.ycombinator.com",
            "kotaksecurities.com",
            "kodak.com",
            "apply.com",
            "192.168.1.1",
            "localhost",
            "हिन्दी.भारत",
        ] {
            let host = url::Url::parse(&format!("https://{host}/"))
                .unwrap()
                .host_str()
                .unwrap()
                .to_owned();
            assert_eq!(find_lookalike(&host), None, "{host}");
        }
    }

    #[test]
    fn typos_are_caught() {
        assert_eq!(
            imitates("hdfcbnak.com"),
            Some(("hdfcbank.com".into(), Imitation::Typo))
        );
        assert_eq!(
            imitates("www.icicibak.in").map(|(d, _)| d),
            Some("icicibank.com".into())
        );
        assert_eq!(
            imitates("paypa1.com"),
            Some(("paypal.com".into(), Imitation::LookalikeSpelling))
        );
        assert_eq!(
            imitates("rnicrosoft.com").map(|(d, _)| d),
            Some("microsoft.com".into())
        );
    }

    #[test]
    fn lookalike_letters_are_caught() {
        // "аpple.com" with a Cyrillic а is mixed; all-Cyrillic "аррӏе" reads as apple.
        let mixed = url::Url::parse("https://аpple.com/").unwrap();
        assert_eq!(
            find_lookalike(mixed.host_str().unwrap()),
            Some(Lookalike::MixedAlphabets)
        );
        let cyrillic = url::Url::parse("https://аррӏе.com/").unwrap();
        let host = cyrillic.host_str().unwrap();
        assert!(host.starts_with("xn--"));
        assert_eq!(
            imitates(host),
            Some(("apple.com".into(), Imitation::LookalikeLetters))
        );
    }

    #[test]
    fn brand_tricks_are_caught() {
        assert_eq!(
            imitates("kotak-netbanking.com"),
            Some(("kotak.com".into(), Imitation::BrandWithBait))
        );
        assert_eq!(
            imitates("kotak.com.verify-now.in"),
            Some(("kotak.com".into(), Imitation::InsideAnotherSite))
        );
        assert_eq!(
            imitates("hdfcbank.secure-pay.xyz"),
            Some(("hdfcbank.com".into(), Imitation::InsideAnotherSite))
        );
        let text = find_lookalike("kotak.com.verify-now.in")
            .unwrap()
            .describe("kotak.com.verify-now.in");
        assert!(text.contains("verify-now.in"));
    }

    #[test]
    fn registrable_domains() {
        assert_eq!(registrable_domain("a.b.example.com"), "example.com");
        assert_eq!(registrable_domain("www.hdfcbank.co.in"), "hdfcbank.co.in");
        assert_eq!(registrable_domain("kotak.bank.in"), "kotak.bank.in");
        assert_eq!(registrable_domain("x.com"), "x.com");
    }

    #[test]
    fn edits() {
        assert!(one_edit_apart("hdfcbank", "hdfcbnak"));
        assert!(one_edit_apart("kotak", "kotakk"));
        assert!(one_edit_apart("kotak", "kotk"));
        assert!(one_edit_apart("kotak", "kotek"));
        assert!(!one_edit_apart("kotak", "kotak"));
        assert!(!one_edit_apart("kotak", "kodek"));
    }
}
