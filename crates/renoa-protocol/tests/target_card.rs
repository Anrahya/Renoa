//! A node builds every card it advertises with `TargetCard::new`, because the
//! coordinator rejects a whole advertisement when one card is unclean.

use renoa_protocol::{TargetCard, TargetRef};

fn target() -> TargetRef {
    TargetRef::new("agent:research")
}

#[test]
fn a_clean_name_is_kept_and_surrounding_space_is_trimmed() {
    assert_eq!(TargetCard::new(target(), "Research").name, "Research");
    assert_eq!(TargetCard::new(target(), "  X Desk \t").name, "X Desk");
}

#[test]
fn a_control_character_becomes_a_space() {
    let card = TargetCard::new(target(), "two\nlines\u{7}here");
    assert_eq!(card.name, "two lines here");
    assert!(TargetCard::label_is_valid(&card.name));
}

#[test]
fn an_overlong_name_is_cut_at_a_character_boundary() {
    // 300 two-byte characters: the cut lands inside none of them.
    let card = TargetCard::new(target(), &"é".repeat(300));
    assert_eq!(card.name.len(), TargetCard::MAX_LABEL_BYTES);
    assert_eq!(card.name, "é".repeat(TargetCard::MAX_LABEL_BYTES / 2));

    // 255 bytes then a two-byte character: the character does not fit, so it
    // is dropped whole.
    let card = TargetCard::new(target(), &format!("{}é", "n".repeat(255)));
    assert_eq!(card.name, "n".repeat(255));
    assert!(TargetCard::label_is_valid(&card.name));
}

#[test]
fn a_blank_name_is_the_target_itself() {
    for name in ["", "   ", "\n\t", "\u{0}\u{1}"] {
        assert_eq!(
            TargetCard::new(target(), name).name,
            "agent:research",
            "{name:?}"
        );
    }
}

#[test]
fn every_card_the_constructor_makes_is_a_valid_label() {
    let long = "x".repeat(1_000);
    for name in ["", "  ", "Research", "a\nb", "é", long.as_str()] {
        let card = TargetCard::new(target(), name);
        assert!(TargetCard::label_is_valid(&card.name), "{name:?}");
        assert!(TargetCard::label_is_valid(card.target.as_str()), "{name:?}");
    }
}

#[test]
fn purpose_is_cleaned_truncated_and_dropped_when_blank() {
    let card = TargetCard::new(target(), "Media")
        .with_purpose(Some("  Tracks\nfilms\u{7}and shows.\t "))
        .with_primary(true);
    assert_eq!(card.purpose.as_deref(), Some("Tracks films and shows."));
    assert!(card.primary);
    assert!(TargetCard::purpose_is_valid(
        card.purpose.as_deref().expect("purpose")
    ));

    // Overlong multibyte purpose truncates at a character boundary within MAX_PURPOSE_BYTES.
    let overlong = format!("{}é", "p".repeat(TargetCard::MAX_PURPOSE_BYTES - 1));
    let cut = TargetCard::new(target(), "Media").with_purpose(Some(&overlong));
    assert_eq!(
        cut.purpose.as_deref(),
        Some("p".repeat(TargetCard::MAX_PURPOSE_BYTES - 1).as_str())
    );
    assert!(TargetCard::purpose_is_valid(
        cut.purpose.as_deref().expect("cut")
    ));

    for blank in [None, Some(""), Some("   "), Some("\n\t"), Some("\u{0}")] {
        let none = TargetCard::new(target(), "Media").with_purpose(blank);
        assert_eq!(none.purpose, None, "{blank:?}");
    }

    // Leading spaces do not consume the byte budget, and Unicode line/paragraph
    // separators are replaced with spaces.
    let padded = format!("{}Keep\u{2028}this\u{2029}line", " ".repeat(300));
    let sanitized = TargetCard::new(target(), "Media").with_purpose(Some(&padded));
    assert_eq!(sanitized.purpose.as_deref(), Some("Keep this line"));
    assert!(TargetCard::purpose_is_valid(
        sanitized.purpose.as_deref().expect("sanitized")
    ));

    assert!(!TargetCard::purpose_is_valid(""));
    assert!(!TargetCard::purpose_is_valid("   "));
    assert!(!TargetCard::purpose_is_valid("a\u{2028}b"));
    assert!(!TargetCard::purpose_is_valid("a\u{2029}b"));
}
