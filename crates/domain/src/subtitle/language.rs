use std::{fmt, str::FromStr};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown language `{0}`")]
pub struct UnknownLanguage(String);

/// A language Sublign knows how to ask for and to label.
///
/// It points into a fixed table, so a language that no player or source
/// understands cannot exist.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Language(&'static Entry);

#[derive(Debug, PartialEq, Eq, Hash)]
struct Entry {
    /// BCP 47 tag, the canonical name in configuration.
    tag: &'static str,
    /// ISO 639-2 code, in the bibliographic form subtitle players use.
    player: &'static str,
    name: &'static str,
    aliases: &'static [&'static str],
}

macro_rules! languages {
    ($($tag:literal $player:literal $name:literal [$($alias:literal),*];)*) => {
        static LANGUAGES: &[Entry] = &[$(Entry {
            tag: $tag, player: $player, name: $name, aliases: &[$($alias),*],
        }),*];
    };
}

languages! {
    "en" "eng" "English" [];
    // `pob` is not an ISO code, but Stremio and OpenSubtitles use it to tell
    // Brazilian Portuguese from European Portuguese.
    "pt-BR" "pob" "Portuguese (Brazil)" ["pb", "ptbr"];
    "pt-PT" "por" "Portuguese (Portugal)" ["pt"];
    "ar" "ara" "Arabic" [];
    "bg" "bul" "Bulgarian" [];
    "ca" "cat" "Catalan" [];
    "cs" "cze" "Czech" ["ces"];
    "da" "dan" "Danish" [];
    "de" "ger" "German" ["deu"];
    "el" "gre" "Greek" ["ell"];
    "es" "spa" "Spanish" [];
    "et" "est" "Estonian" [];
    "fa" "per" "Persian" ["fas"];
    "fi" "fin" "Finnish" [];
    "fr" "fre" "French" ["fra"];
    "he" "heb" "Hebrew" [];
    "hi" "hin" "Hindi" [];
    "hr" "hrv" "Croatian" [];
    "hu" "hun" "Hungarian" [];
    "id" "ind" "Indonesian" [];
    "it" "ita" "Italian" [];
    "ja" "jpn" "Japanese" [];
    "ko" "kor" "Korean" [];
    "lt" "lit" "Lithuanian" [];
    "lv" "lav" "Latvian" [];
    "ms" "may" "Malay" ["msa"];
    "nl" "dut" "Dutch" ["nld"];
    "no" "nor" "Norwegian" ["nb", "nob"];
    "pl" "pol" "Polish" [];
    "ro" "rum" "Romanian" ["ron"];
    "ru" "rus" "Russian" [];
    "sk" "slo" "Slovak" ["slk"];
    "sl" "slv" "Slovenian" [];
    "sr" "srp" "Serbian" [];
    "sv" "swe" "Swedish" [];
    "th" "tha" "Thai" [];
    "tr" "tur" "Turkish" [];
    "uk" "ukr" "Ukrainian" [];
    "vi" "vie" "Vietnamese" [];
    "zh" "chi" "Chinese" ["zho"];
}

impl Language {
    pub const ENGLISH: Self = Self(&LANGUAGES[0]);
    pub const PORTUGUESE_BRAZIL: Self = Self(&LANGUAGES[1]);

    pub const fn tag(self) -> &'static str {
        self.0.tag
    }

    /// The code to put in a Stremio response.
    pub const fn player_code(self) -> &'static str {
        self.0.player
    }

    pub const fn name(self) -> &'static str {
        self.0.name
    }
}

impl FromStr for Language {
    type Err = UnknownLanguage;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let wanted = input.trim().replace('_', "-");
        let find = |wanted: &str| {
            LANGUAGES.iter().find(|entry| {
                [entry.tag, entry.player]
                    .iter()
                    .chain(entry.aliases)
                    .any(|known| known.eq_ignore_ascii_case(wanted))
            })
        };
        find(&wanted)
            // `en-US` and `es-419` are still English and Spanish here.
            .or_else(|| find(wanted.split('-').next()?))
            .map(Self)
            .ok_or_else(|| UnknownLanguage(input.to_owned()))
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

impl fmt::Debug for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Language({})", self.tag())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brazilian_and_european_portuguese_stay_apart() {
        let brazil: Language = "pt-br".parse().unwrap();
        assert_eq!(brazil, Language::PORTUGUESE_BRAZIL);
        assert_eq!(brazil.player_code(), "pob");
        assert_eq!("pt".parse::<Language>().unwrap().player_code(), "por");
        assert_eq!("por".parse::<Language>().unwrap().tag(), "pt-PT");
    }

    #[test]
    fn regions_fall_back_to_the_base_language() {
        assert_eq!("en-US".parse::<Language>().unwrap(), Language::ENGLISH);
        assert_eq!("es_419".parse::<Language>().unwrap().tag(), "es");
        assert!("klingon".parse::<Language>().is_err());
        assert!("".parse::<Language>().is_err());
    }

    #[test]
    fn every_code_leads_back_to_its_own_language() {
        for entry in LANGUAGES {
            for code in [entry.tag, entry.player].iter().chain(entry.aliases) {
                assert_eq!(code.parse::<Language>().unwrap().tag(), entry.tag, "{code}");
            }
        }
    }
}
