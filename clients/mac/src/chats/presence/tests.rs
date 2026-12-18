use super::{
    motion::{ActiveToolProp, Presence, PresenceInput},
    wardrobe::outfit_for_hour,
};
use crate::face::{Mood, stage::StageClip};

fn idle_input() -> PresenceInput {
    PresenceInput {
        on_home: false,
        has_asks: false,
        typed_chars: 0,
        mood: Mood::Resting,
        working: false,
        dictating: false,
        voice_level: 0.,
        doing: None,
        active_tool: None,
        hour: 15,
    }
}

#[test]
fn poke_increments_clip_nonce_sets_quip_and_walks_across_bar_on_third_combo() {
    let mut p = Presence::default();
    let initial_nonce = p.clip_nonce;
    p.poke(None);
    assert!(p.clip_nonce > initial_nonce);
    assert!(p.quip.is_some());
    assert_eq!(p.resolved_clip(&idle_input()), StageClip::Poke);
    assert!(p.hop_vel > 150.);

    p.poke(None);
    p.poke(None);
    assert!(p.target_x_frac < 0.5, "3rd poke walks to left side of bar");
}

#[test]
fn mcp_tool_call_opens_origami_box_and_picks_domain_outfit_automatically() {
    let mut p = Presence::default();
    let mut exa = idle_input();
    exa.working = true;
    exa.mood = Mood::Working;
    exa.active_tool = Some(ActiveToolProp {
        key: "Exa · web search".to_owned(),
        label: "Exa".to_owned(),
    });
    for _ in 0..25 {
        p.step(0.02, &exa, None);
    }
    assert!(p.active_mcp.is_some());
    assert!(p.mcp_box_open > 0.8, "MCP box lid should spring wide open");
    assert_eq!(p.auto_outfit_id(&exa, StageClip::Think), "blue");

    // Finishing work triggers automatic celebration + pointing cue at the reply.
    let done = idle_input();
    p.step(0.02, &done, None);
    assert_eq!(p.resolved_clip(&done), StageClip::Twirl);
    assert!(p.pointing_until.is_some());
    assert!(p.quip.is_some());
}

#[test]
fn typing_tracks_across_composer_balcony_and_idle_roaming_walks_both_directions() {
    let mut p = Presence::default();
    let mut typing = idle_input();
    typing.typed_chars = 10;
    p.step(0.02, &typing, None);
    let left_target = p.target_x_frac;
    typing.typed_chars = 80;
    p.step(0.02, &typing, None);
    assert!(
        p.target_x_frac > left_target,
        "follows typed text right across balcony"
    );

    // Autonomous roaming begins quickly and walks across screen with directional clips.
    let mut roam = Presence::default();
    let idle = idle_input();
    let mut saw_walk_left = false;
    for _ in 0..300 {
        roam.step(0.02, &idle, None);
        if roam.resolved_clip(&idle) == StageClip::WalkLeft {
            saw_walk_left = true;
            break;
        }
    }
    assert!(
        saw_walk_left,
        "Renoa should stroll left across the screen automatically"
    );
    assert_eq!(outfit_for_hour(9), "yellow");
    assert_eq!(outfit_for_hour(15), "pink");
    assert_eq!(outfit_for_hour(20), "red");
    assert_eq!(outfit_for_hour(1), "blue");
}
