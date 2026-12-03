use super::matching::{Candidate, TrackQuery};

const MAX_CANDIDATES: usize = 8;
const SAME_LENGTH_MS: u32 = 3_000;
const CLOSE_LENGTH_MS: u32 = 10_000;
const LONGEST_DIFFERENT_RECORDING_MS: u32 = 30_000;
const MIN_SIMILAR_LEN: usize = 6;
const EDIT_RATIO: usize = 7;

const VARIANTS: &[&str] = &[
    "remix",
    "edit",
    "mix",
    "live",
    "karaoke",
    "instrumental",
    "cover",
    "sped up",
    "slowed",
    "nightcore",
    "acoustic",
    "version",
    "made famous",
    "originally performed",
    "in the style of",
    "tribute",
    "tv size",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Found,
    NeedsCheck,
    NotFound,
}

#[derive(Debug, PartialEq)]
pub struct Assessment {
    pub verdict: Verdict,
    pub selected: Option<Candidate>,
    pub candidates: Vec<Candidate>,
}

struct Scored {
    title: i32,
    score: i32,
    candidate: Candidate,
}

pub fn assess_match(query: &TrackQuery, candidates: Vec<Candidate>) -> Assessment {
    let mut scored: Vec<Scored> = candidates
        .into_iter()
        .map(|candidate| {
            let title = title_score(&candidate.title, &base_title(&query.title));
            let score = score(title, query, &candidate);
            Scored {
                title,
                score,
                candidate,
            }
        })
        .collect();
    scored.sort_by_key(|scored| std::cmp::Reverse(scored.score));
    let selected = scored
        .first()
        .filter(|best| is_the_song(query, &best.candidate, best.title))
        .map(|best| best.candidate.clone());
    let candidates: Vec<Candidate> = scored
        .iter()
        .filter(|scored| scored.title > 0)
        .take(MAX_CANDIDATES)
        .map(|scored| scored.candidate.clone())
        .collect();
    let verdict = if selected.is_some() {
        Verdict::Found
    } else if candidates.is_empty() {
        Verdict::NotFound
    } else {
        Verdict::NeedsCheck
    };
    Assessment {
        verdict,
        selected,
        candidates,
    }
}

fn is_the_song(query: &TrackQuery, candidate: &Candidate, title: i32) -> bool {
    if title <= 0 || too_long_or_short(candidate, query) {
        return false;
    }
    let wanted = wanted_text(query);
    if VARIANTS.iter().any(|variant| {
        has_phrase(&candidate_text(candidate), variant) && !has_phrase(&wanted, variant)
    }) {
        return false;
    }
    let same_length = gap(candidate, query).is_some_and(|gap| gap <= SAME_LENGTH_MS);
    (query
        .artists
        .iter()
        .any(|artist| same_artist(candidate, artist)))
        || (same_length && other_script(candidate, query))
}

fn score(title: i32, query: &TrackQuery, candidate: &Candidate) -> i32 {
    let mut score = title;
    for (index, artist) in query.artists.iter().enumerate() {
        if same_artist(candidate, artist) {
            score += if index == 0 { 3 } else { 1 };
        }
    }
    score += match gap(candidate, query) {
        Some(gap) if gap <= SAME_LENGTH_MS && title > 0 => 3,
        Some(gap) if gap <= CLOSE_LENGTH_MS && title > 0 => 1,
        _ if too_long_or_short(candidate, query) => -3,
        _ => 0,
    };
    let text = candidate_text(candidate);
    let wanted = wanted_text(query);
    for variant in VARIANTS {
        score += match (has_phrase(&text, variant), has_phrase(&wanted, variant)) {
            (true, false) => -1,
            (true, true) => 1,
            _ => 0,
        };
    }
    score
}

fn title_score(candidate_title: &str, want: &str) -> i32 {
    std::iter::once(candidate_title)
        .chain(candidate_title.split(" - "))
        .map(base_title)
        .map(|got| match () {
            _ if want.is_empty() || got.is_empty() => 0,
            _ if want == got => 4,
            _ if similar(want, &got) => 3,
            _ if want.contains(&got) || got.contains(want) => 2,
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

fn similar(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let longest = a.len().max(b.len());
    if a.len().min(b.len()) < MIN_SIMILAR_LEN || a.len().abs_diff(b.len()) * EDIT_RATIO > longest {
        return false;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (diag + usize::from(ca != cb))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            diag = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()] * EDIT_RATIO <= longest
}

fn same_artist(candidate: &Candidate, artist: &str) -> bool {
    let want = artist_name(artist);
    if want.is_empty() {
        return false;
    }
    let lines = [
        norm(&candidate.uploader),
        candidate
            .title
            .split_once(" - ")
            .map(|(head, _)| norm(head))
            .unwrap_or_default(),
    ];
    let members: Vec<String> = artist
        .split(" & ")
        .flat_map(|part| part.split(" and "))
        .flat_map(|part| part.split(", "))
        .map(artist_name)
        .collect();
    lines.iter().any(|line| {
        line.contains(&want)
            || (members.len() > 1 && members.contains(line))
            || members.iter().any(|member| similar(member, line))
    })
}

fn artist_name(artist: &str) -> String {
    let artist = artist.trim();
    let stripped = artist
        .get(..4)
        .filter(|head| head.eq_ignore_ascii_case("the "))
        .map_or(artist, |_| &artist[4..]);
    norm(stripped)
}

fn other_script(candidate: &Candidate, query: &TrackQuery) -> bool {
    let latin = |text: &str| text.chars().any(|ch| ch.is_ascii_alphabetic());
    let candidate = format!("{} {}", candidate.title, candidate.uploader);
    let wanted = format!("{} {}", query.title, query.artists.join(" "));
    latin(&candidate) != latin(&wanted)
}

fn gap(candidate: &Candidate, query: &TrackQuery) -> Option<u32> {
    Some(candidate.duration_ms?.abs_diff(query.duration_ms?))
}

fn too_long_or_short(candidate: &Candidate, query: &TrackQuery) -> bool {
    gap(candidate, query).is_some_and(|gap| {
        gap > LONGEST_DIFFERENT_RECORDING_MS.max(query.duration_ms.unwrap_or(0) / 5)
    })
}

fn candidate_text(candidate: &Candidate) -> Vec<String> {
    words(&format!("{} {}", candidate.title, candidate.uploader))
}

fn wanted_text(query: &TrackQuery) -> Vec<String> {
    words(&format!("{} {}", query.title, query.artists.join(" ")))
}

fn has_phrase(text: &[String], phrase: &str) -> bool {
    let phrase: Vec<String> = words(phrase);
    !phrase.is_empty()
        && text
            .windows(phrase.len())
            .any(|window| window == phrase.as_slice())
}

fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for ch in text.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            current.push(fold(ch));
        } else if !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn norm(text: &str) -> String {
    text.replace('&', "and")
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|ch| ch.is_alphanumeric())
        .map(fold)
        .collect()
}

fn fold(ch: char) -> char {
    match ch {
        'à'..='å' | 'ā' | 'ă' | 'ą' | 'æ' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ĳ' => 'i',
        'ĵ' => 'j',
        'ķ' | 'ĸ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' => 'n',
        'ò'..='ö' | 'ō' | 'ŏ' | 'ő' | 'ơ' | 'ø' | 'ǿ' | 'œ' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ß' => 's',
        'ţ' | 'ť' | 'ŧ' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ư' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        other => other,
    }
}

fn base_title(text: &str) -> String {
    let text = text.trim();
    let from = if text.starts_with(['(', '[']) {
        text.find([')', ']']).map_or(text.len(), |index| index + 1)
    } else {
        0
    };
    let rest = &text[from..];
    let cut = rest
        .find(['(', '['])
        .into_iter()
        .chain(rest.find(" - "))
        .min()
        .map_or(text.len(), |index| from + index);
    norm(&text[..cut])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(title: &str, artists: &[&str], seconds: Option<u32>) -> TrackQuery {
        TrackQuery {
            title: title.into(),
            artists: artists.iter().map(|name| (*name).to_string()).collect(),
            duration_ms: seconds.map(|seconds| seconds * 1000),
        }
    }

    fn hit(title: &str, uploader: &str, seconds: Option<u32>) -> Candidate {
        Candidate {
            id: title.into(),
            title: title.into(),
            uploader: uploader.into(),
            duration_ms: seconds.map(|seconds| seconds * 1000),
        }
    }

    fn pick(query: &TrackQuery, hits: Vec<Candidate>) -> Option<String> {
        assess_match(query, hits).selected.map(|hit| hit.id)
    }

    #[test]
    fn ranking() {
        let q = query("One Dance", &["Drake", "Wizkid", "Kyla"], None);
        assert_eq!(
            pick(
                &q,
                vec![
                    hit("Passionfruit", "Drake", None),
                    hit("One Dance", "Drake, Wizkid & Kyla", None),
                ]
            )
            .as_deref(),
            Some("One Dance")
        );
        let q = query("No Lie", &["Sean Paul", "Dua Lipa"], None);
        assert_eq!(
            pick(
                &q,
                vec![
                    hit("No Lie (Relax Edit)", "Release", None),
                    hit("No Lie", "Sean Paul & Dua Lipa", None),
                ]
            )
            .as_deref(),
            Some("No Lie")
        );
        let q = query("Numb", &["Linkin Park"], None);
        let (a, b) = (
            hit("Numb", "Linkin Park", None),
            hit("Numb", "Linkin Park", None),
        );
        assert_eq!(
            pick(&q, vec![a.clone(), b.clone()]).as_deref(),
            Some("Numb")
        );
        assert_eq!(pick(&q, vec![b, a]).as_deref(), Some("Numb"));
    }

    #[test]
    fn another_song_by_the_same_artist_is_not_found() {
        let q = query("Chimp", &["Juice WRLD"], None);
        let assessment = assess_match(&q, vec![hit("Lucid Dreams", "Juice WRLD", None)]);
        assert_eq!(assessment.verdict, Verdict::NotFound);
        assert!(assessment.candidates.is_empty());
        assert_eq!(
            pick(&q, vec![hit("Chimp", "Juice WRLD", None)]).as_deref(),
            Some("Chimp")
        );
    }

    #[test]
    fn other_scripts_and_ampersands() {
        let q = query("Shinunoga E-Wa", &["Fujii Kaze"], None);
        assert_eq!(
            pick(
                &q,
                vec![hit("死ぬのがいいわ - Shinunoga E-Wa", "Fujii Kaze", None)]
            )
            .as_deref(),
            Some("死ぬのがいいわ - Shinunoga E-Wa")
        );
        let q = query(
            "Silk & Cologne (EI8HT & Offset) - Spider-Verse Remix",
            &["EI8HT", "Offset"],
            None,
        );
        assert_eq!(
            pick(
                &q,
                vec![hit(
                    "Silk and Cologne (Spider-Verse Remix)",
                    "EI8HT & Offset",
                    None
                )]
            )
            .as_deref(),
            Some("Silk and Cologne (Spider-Verse Remix)")
        );
    }

    #[test]
    fn ranking_with_lengths() {
        let q = query("Respect", &["Aretha Franklin"], Some(147));
        let hits = vec![
            hit("Respect", "Aretha Franklin", Some(275)),
            hit("Respect", "Smooth Jazz All Stars", Some(180)),
            hit("Respect (Mono)", "Aretha Franklin", Some(146)),
        ];
        assert_eq!(pick(&q, hits).as_deref(), Some("Respect (Mono)"));
        let assessment = assess_match(&q, vec![hit("Respect", "Aretha Franklin", Some(275))]);
        assert_eq!(assessment.verdict, Verdict::NeedsCheck);
        assert!(assessment.selected.is_none());

        let q = query("Mas Que Nada", &["Sergio Mendes & Brasil '66"], Some(159));
        let hits = vec![
            hit("Mas Que Nada", "Styline, Raul Mendes", Some(275)),
            hit("Mais Que Nada", "Sergio Mendes & Brasil '66", Some(159)),
        ];
        assert_eq!(pick(&q, hits).as_deref(), Some("Mais Que Nada"));

        let q = query("Loneliness", &["RŮDE"], None);
        assert_eq!(
            pick(&q, vec![hit("Loneliness", "Rude.", None)]).as_deref(),
            Some("Loneliness")
        );

        let q = query("夜空のイヤリング", &["Junko Yagami"], Some(238));
        assert_eq!(
            pick(&q, vec![hit("夜空のイヤリング", "八神純子", Some(239))]).as_deref(),
            Some("夜空のイヤリング")
        );

        let q = query("Come To Me", &["ITSA THEIS"], Some(250));
        let assessment = assess_match(&q, vec![hit("Come To Me", "itsnottheis", Some(251))]);
        assert_eq!(assessment.verdict, Verdict::NeedsCheck);

        let q = query("Fleeting Lullaby", &["Ado"], Some(173));
        let hits = vec![
            hit(
                "Fleeting Lullaby (from \"One Piece Film: Red\")",
                "AmaLee",
                Some(173),
            ),
            hit("ウタカタララバイ - Fleeting Lullaby", "Ado", Some(174)),
        ];
        assert_eq!(
            pick(&q, hits).as_deref(),
            Some("ウタカタララバイ - Fleeting Lullaby")
        );

        let q = query(
            "You're My Angel - Hypnose Remix Edit",
            &["Styles & Breeze", "Hypnose"],
            Some(170),
        );
        let hits = vec![
            hit("You're My Angel", "Styles & Breeze", Some(315)),
            hit(
                "You're My Angel (Hypnose Remix Edit)",
                "Styles & Breeze",
                Some(171),
            ),
        ];
        assert_eq!(
            pick(&q, hits).as_deref(),
            Some("You're My Angel (Hypnose Remix Edit)")
        );
    }

    #[test]
    fn unrequested_recordings_need_a_check() {
        let q = query("Blinding Lights", &["The Weeknd"], Some(200));
        for upload in [
            hit(
                "Blinding Lights (Live at the Bowl)",
                "The Weeknd",
                Some(215),
            ),
            hit("Blinding Lights (Cover)", "Bedroom Covers", Some(205)),
            hit("Blinding Lights Karaoke Version", "Karaoke Hits", Some(200)),
            hit("Nightcore - Blinding Lights", "Nightcore World", Some(150)),
            hit("Blinding Lights (Remix)", "The Weeknd - Topic", Some(200)),
            hit("Blinding Lights (Slowed + Reverb)", "The Weeknd", Some(230)),
            hit(
                "Blinding Lights (Instrumental)",
                "The Weeknd - Topic",
                Some(200),
            ),
            hit(
                "Blinding Lights (Acoustic Version)",
                "The Weeknd",
                Some(190),
            ),
            hit(
                "Blinding Lights (Made Famous by The Weeknd)",
                "Studio Group",
                Some(200),
            ),
            hit("Blinding Lights (Tribute)", "The Weeknd Fans", Some(200)),
        ] {
            let assessment = assess_match(&q, vec![upload.clone()]);
            assert_eq!(assessment.verdict, Verdict::NeedsCheck, "{upload:?}");
            assert_eq!(assessment.candidates.len(), 1);
        }
        let assessment = assess_match(
            &q,
            vec![
                hit("Blinding Lights (Live)", "The Weeknd", Some(215)),
                hit(
                    "Blinding Lights (Official Audio)",
                    "The Weeknd - Topic",
                    Some(200),
                ),
            ],
        );
        assert_eq!(assessment.verdict, Verdict::Found);
        assert_eq!(
            assessment.selected.as_ref().map(|hit| hit.title.as_str()),
            Some("Blinding Lights (Official Audio)")
        );
        assert_eq!(assessment.candidates.len(), 2);
    }

    #[test]
    fn requested_variants_are_found() {
        let q = query("Blinding Lights (Live)", &["The Weeknd"], Some(215));
        assert_eq!(
            pick(
                &q,
                vec![hit("Blinding Lights (Live)", "The Weeknd", Some(215))]
            )
            .as_deref(),
            Some("Blinding Lights (Live)")
        );
    }

    #[test]
    fn official_upload_wins_ties_and_youtube_order_breaks_the_rest() {
        let q = query("Stay", &["The Kid LAROI", "Justin Bieber"], Some(141));
        let hits = vec![
            hit(
                "The Kid LAROI, Justin Bieber - Stay (Official Video)",
                "The Kid LAROI",
                Some(141),
            ),
            hit("Stay", "The Kid LAROI - Topic", Some(142)),
            hit("Stay", "Justin Bieber - Topic", Some(141)),
        ];
        assert_eq!(
            pick(&q, hits).as_deref(),
            Some("The Kid LAROI, Justin Bieber - Stay (Official Video)")
        );
        let q = query("Levitating", &["Dua Lipa"], Some(203));
        let hits = vec![
            hit(
                "Dua Lipa - Levitating (Official Music Video)",
                "Dua Lipa",
                Some(203),
            ),
            hit(
                "Dua Lipa - Levitating (Official Music Video)",
                "Dua Lipa Albania",
                Some(203),
            ),
        ];
        assert_eq!(
            pick(&q, hits.clone()).as_deref(),
            Some("Dua Lipa - Levitating (Official Music Video)")
        );
        assert_eq!(assess_match(&q, hits).candidates[0].uploader, "Dua Lipa");
    }

    #[test]
    fn no_candidates_is_not_found() {
        let q = query("Stay", &["The Kid LAROI"], Some(141));
        let assessment = assess_match(&q, Vec::new());
        assert_eq!(assessment.verdict, Verdict::NotFound);
        assert!(assessment.selected.is_none());
    }

    #[test]
    fn text_helpers() {
        assert_eq!(
            base_title("Blinding Lights (feat. Someone) [Remastered 2020] - Official Audio"),
            "blindinglights"
        );
        assert_eq!(
            base_title("(Sittin' On) the Dock of the Bay"),
            "sittinonthedockofthebay"
        );
        assert_eq!(
            base_title("Silk & Cologne (EI8HT & Offset) - Spider-Verse Remix"),
            "silkandcologne"
        );
        assert_eq!(norm("RŮDE"), "rude");
        assert_eq!(norm("Motörhead"), "motorhead");
        assert_eq!(norm("Beyoncé Knowles"), "beyonceknowles");
        assert_eq!(norm("The Weeknd - Topic"), "theweekndtopic");
        assert_eq!(norm("TheWeekndVEVO"), "theweekndvevo");
        assert_eq!(
            words("Credit, Mixtape Edit!"),
            ["credit", "mixtape", "edit"]
        );
        assert!(similar("masquenada", "maisquenada"));
        assert!(!similar("itsatheis", "itsnottheis"));
        assert!(!similar("abc", "abd"));
        assert!(has_phrase(
            &words("Blinding Lights (Slowed + Reverb)"),
            "slowed"
        ));
        assert!(!has_phrase(
            &words("Blinding Lights (Slowed + Reverb)"),
            "slow"
        ));
        assert!(has_phrase(
            &words("In the Style of Blinding Lights"),
            "in the style of"
        ));
        assert!(artist_name("The Beatles").contains("beatles"));
        assert_eq!(artist_name("The Beatles"), "beatles");
        assert_eq!(artist_name("Then"), "then");
    }
}
