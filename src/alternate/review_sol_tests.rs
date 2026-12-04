use super::{
    Candidate, TrackQuery, Verdict, assess_match, bulk_suggestion, confirms_catalog_track,
    playlist_match, playlist_match_title,
};

fn query(title: &str, artists: &[&str], duration_ms: Option<u32>) -> TrackQuery {
    TrackQuery {
        title: title.into(),
        artists: artists.iter().map(|&artist| artist.into()).collect(),
        duration_ms,
    }
}

fn upload(id: &str, title: &str, uploader: &str, duration_ms: Option<u32>) -> Candidate {
    Candidate {
        id: id.into(),
        title: title.into(),
        uploader: uploader.into(),
        duration_ms,
    }
}

#[track_caller]
fn assert_review(
    query: &TrackQuery,
    candidates: &[Candidate],
    verdict: Verdict,
    selected: Option<&str>,
    ranked: &[&str],
) {
    let review = assess_match(query, candidates.to_vec());
    assert_eq!(review.verdict, verdict);
    assert_eq!(
        review.selected.as_ref().map(|row| row.id.as_str()),
        selected
    );
    let ids: Vec<_> = review
        .candidates
        .iter()
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(ids.as_slice(), ranked);
    assert_eq!(
        bulk_suggestion(query, candidates).map(|row| row.id.as_str()),
        selected,
        "bulk suggestion"
    );
    assert_eq!(
        playlist_match(query, candidates).map(|row| row.id.as_str()),
        selected,
        "playlist match"
    );
}

#[test]
fn ranking() {
    let length = Some(183_000);
    let track = query("Copper Hours", &["Velvet Aster"], length);
    let candidates = [
        upload("a-repost", "Copper Hours", "Borrowed Needle", length),
        upload(
            "b-unrelated",
            "Copper Hours",
            "Porch Static - Topic",
            length,
        ),
        upload(
            "z-catalog",
            "Velvet Aster — Copper Hours [Official Audio]",
            "VelvetAsterVEVO",
            length,
        ),
    ];
    assert_review(
        &track,
        &candidates,
        Verdict::Found,
        Some("z-catalog"),
        &["z-catalog", "a-repost"],
    );
}

#[test]
fn another_song_by_the_same_artist_is_not_found() {
    let length = Some(161_000);
    let track = query("Silt Compass", &["Mica Semaphore"], length);
    let candidates = [
        upload(
            "lantern",
            "Mica Semaphore — Silt Lantern",
            "Mica Semaphore",
            length,
        ),
        upload("reprise", "Silt Compass Reprise", "Mica Semaphore", length),
    ];
    assert_review(&track, &candidates, Verdict::NotFound, None, &[]);
}

#[test]
fn other_scripts_and_ampersands() {
    let length = Some(201_000);
    let track = query("星屑＆余白", &["Лунь ＆ Иней"], length);
    let candidates = [upload(
        "margin",
        "Лунь and Иней — 星屑 and 余白 ［HD］",
        "ЛУНЬ & ИНЕЙ - Topic",
        length,
    )];
    assert_review(
        &track,
        &candidates,
        Verdict::Found,
        Some("margin"),
        &["margin"],
    );
}

#[test]
fn ranking_with_lengths() {
    let title = "Wicker Meridian";
    let artist = "Ivory Pulley";
    let track = query(title, &[artist], Some(212_000));
    let closest = upload("z-close", title, artist, Some(212_600));
    let unmeasured = upload("a-unmeasured", title, artist, None);
    let candidates = [
        unmeasured.clone(),
        upload("b-longer", title, artist, Some(229_000)),
        upload("c-overlong", title, artist, Some(300_000)),
        closest.clone(),
    ];
    assert_review(
        &track,
        &candidates,
        Verdict::Found,
        Some("z-close"),
        &["z-close", "b-longer", "a-unmeasured"],
    );
    assert!(confirms_catalog_track(&track, &closest));
    assert!(!confirms_catalog_track(&track, &unmeasured));
    assert_review(
        &track,
        &[upload("a-near", title, artist, Some(211_100)), closest],
        Verdict::NeedsCheck,
        None,
        &["z-close", "a-near"],
    );
}

#[test]
fn unrequested_recordings_need_a_check() {
    let title = "Salt Loom";
    let artist = "Brass Vellum";
    let length = Some(176_000);
    let track = query(title, &[artist], length);
    let variants = [
        ("live", "Live at Bent Pier"),
        ("acoustic", "Acoustic"),
        ("remix", "Remix"),
        ("cover", "Cover"),
        ("karaoke", "Karaoke"),
        ("unclear-cut", "Night Ferry Cut"),
    ];
    let candidates =
        variants.map(|(id, label)| upload(id, &format!("{title} ({label})"), artist, length));
    assert_review(
        &track,
        &candidates,
        Verdict::NeedsCheck,
        None,
        &["unclear-cut"],
    );
}

#[test]
fn requested_variants_are_found() {
    let title = "Pollen Trestle";
    let artist = "Fable Sextant";
    let length = Some(204_000);
    for (requested, other) in [
        ("Live at Cinder Dock", "Remix"),
        ("Acoustic", "Live at Cinder Dock"),
        ("Remix", "Acoustic"),
    ] {
        let requested_title = format!("{title} ({requested})");
        let track = query(&requested_title, &[artist], length);
        let candidates = [
            upload("studio", title, artist, length),
            upload("other", &format!("{title} ({other})"), artist, length),
            upload(
                "requested",
                &format!("{requested_title} [Official Video]"),
                artist,
                length,
            ),
        ];
        assert_review(
            &track,
            &candidates,
            Verdict::Found,
            Some("requested"),
            &["requested"],
        );
    }
}

#[test]
fn official_upload_wins_ties_and_youtube_order_breaks_the_rest() {
    let length = Some(194_000);
    let track = query("Wax Sundial", &[], length);
    let topic = upload("z-topic", "Wax Sundial", "Juniper Trawl - Topic", length);
    let peer = upload(
        "m-credit",
        "Juniper Trawl — Wax Sundial",
        "Juniper Trawl",
        length,
    );
    let mut corroborated = [peer.clone(), topic.clone()];
    for _ in 0..2 {
        assert_review(
            &track,
            &corroborated,
            Verdict::Found,
            Some("z-topic"),
            &["z-topic", "m-credit"],
        );
        corroborated.reverse();
    }

    let rival = Candidate {
        id: "a-topic".into(),
        ..topic.clone()
    };
    let mut tied = [peer.clone(), topic.clone(), rival];
    for _ in 0..2 {
        assert_review(
            &track,
            &tied,
            Verdict::NeedsCheck,
            None,
            &["a-topic", "z-topic", "m-credit"],
        );
        tied.reverse();
    }

    let conflicting_row = Candidate {
        title: "Wax Pendulum".into(),
        ..topic.clone()
    };
    assert_review(
        &track,
        &[topic, peer, conflicting_row],
        Verdict::NeedsCheck,
        None,
        &["z-topic", "m-credit"],
    );
}

#[test]
fn no_candidates_is_not_found() {
    let track = query("Marble Weather Vane", &["Filament Orchard"], Some(147_000));
    assert_review(&track, &[], Verdict::NotFound, None, &[]);
}

#[test]
fn text_helpers() {
    assert_eq!(
        playlist_match_title("  Brûme ＆ Détour [2016 Remaster] (Official Video HD)  "),
        [
            "brume and detour 2016 remaster official video hd",
            "brume and detour 2016 remaster",
            "brume and detour",
        ]
    );
    assert_eq!(
        playlist_match_title("Braise d’Étain (Acoustic) [4K]"),
        ["braise detain acoustic 4k", "braise detain acoustic"]
    );
}
