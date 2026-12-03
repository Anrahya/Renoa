use super::{DictationToken, append_committed, compose_text, encode_setup_message};

#[test]
fn setup_message_uses_verbatim_mode_and_vocabulary() {
    let token = DictationToken {
        access_token: "ya29.test".to_owned(),
        project_id: "renoa-vertex".to_owned(),
        location: "global".to_owned(),
        model: "gemini-3.5-transcribe-live".to_owned(),
        ws_url: "wss://aiplatform.googleapis.com/ws/test".to_owned(),
        vocabulary: vec!["Renoa".to_owned(), "Elita".to_owned()],
    };
    let raw = encode_setup_message(&token).expect("encode setup message");
    let setup: serde_json::Value = serde_json::from_str(&raw).expect("parse setup JSON");
    assert_eq!(
        setup["setup"]["inputAudioTranscription"]["mode"],
        serde_json::json!("VERBATIM")
    );
    assert_eq!(
        setup["setup"]["model"],
        serde_json::json!(
            "projects/renoa-vertex/locations/global/publishers/google/models/gemini-3.5-transcribe-live"
        )
    );
    assert_eq!(
        setup["setup"]["inputAudioTranscription"]["customVocabulary"],
        serde_json::json!(["Renoa", "Elita"])
    );
}

#[test]
fn append_committed_accumulates_verbatim_deltas() {
    let mut committed = String::new();
    append_committed(&mut committed, "   ");
    assert_eq!(committed, "");
    append_committed(&mut committed, "First sentence");
    append_committed(&mut committed, ", still talking.");
    append_committed(&mut committed, " Second sentence.");
    assert_eq!(committed, "First sentence, still talking. Second sentence.");

    let mut cjk = String::new();
    append_committed(&mut cjk, "今日");
    append_committed(&mut cjk, "は");
    assert_eq!(cjk, "今日は");
}

#[test]
fn compose_text_combines_prefix_committed_and_interim_cleanly() {
    assert_eq!(compose_text("", "", ""), "");
    assert_eq!(compose_text("Hey", "", ""), "Hey");
    assert_eq!(compose_text("", "", "hello world"), "hello world");
    assert_eq!(
        compose_text("Note:", "", "hello world"),
        "Note: hello world"
    );
    assert_eq!(
        compose_text("Line one\n", "", "line two"),
        "Line one\nline two"
    );
    assert_eq!(
        compose_text("Note:", "First sentence.", "Second bit"),
        "Note: First sentence. Second bit"
    );
    assert_eq!(
        compose_text("", "First sentence.", "First sentence. Second bit"),
        "First sentence. Second bit"
    );
    // Word-boundary check: "yes" + "yesterday" must NOT drop "yes".
    assert_eq!(compose_text("", "yes", "yesterday"), "yes yesterday");
}
