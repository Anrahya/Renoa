use gpui_kit::rgb;

use super::{
    charts::{format_chart_number, tight_y_domain},
    diagram::compile_diagram,
    parse::{Segment, VisualSpec, split_reply},
    spec::SeriesSpec,
};
use crate::theme::Palette;

fn test_palette(dark: bool) -> Palette {
    if dark {
        Palette {
            background: rgb(0x111312).into(),
            sidebar: rgb(0x0c0e0d).into(),
            selected: rgb(0x212523).into(),
            hover: rgb(0x1c201e).into(),
            text: rgb(0xeceee9).into(),
            text_soft: rgb(0xd0d4ce).into(),
            secondary: rgb(0x8e948d).into(),
            chat_agent: rgb(0x212523).into(),
            chat_user: rgb(0x1d211f).into(),
            composer: rgb(0x181b19).into(),
            outline: rgb(0x2a2f2c).into(),
            outline_strong: rgb(0x3a403c).into(),
            frosted: rgb(0x181b19).into(),
            attention: rgb(0xe3a94d).into(),
            attention_wash: rgb(0x2a2419).into(),
            attention_border: rgb(0x4d3f24).into(),
            danger: rgb(0xec8379).into(),
            clay: rgb(0xe27b63).into(),
            cobalt: rgb(0x7298de).into(),
            ochre: rgb(0xd9a24b).into(),
            scrim: rgb(0x000000).into(),
            card: rgb(0x181b19).into(),
            surface_raised: rgb(0x252927).into(),
            group: rgb(0x191d1b).into(),
            divider: rgb(0x242825).into(),
            selection: rgb(0x32466a).into(),
        }
    } else {
        Palette {
            background: rgb(0xf5f6f3).into(),
            sidebar: rgb(0xeceee9).into(),
            selected: rgb(0xe1e4dd).into(),
            hover: rgb(0xebede8).into(),
            text: rgb(0x14161a).into(),
            text_soft: rgb(0x343940).into(),
            secondary: rgb(0x63686e).into(),
            chat_agent: rgb(0xe8ebe5).into(),
            chat_user: rgb(0xe9ece6).into(),
            composer: rgb(0xffffff).into(),
            outline: rgb(0xd9dcd6).into(),
            outline_strong: rgb(0xbcc0b8).into(),
            frosted: rgb(0xf5f6f3).into(),
            attention: rgb(0x9e6814).into(),
            attention_wash: rgb(0xf5efe3).into(),
            attention_border: rgb(0xd9c39b).into(),
            danger: rgb(0xb3321e).into(),
            clay: rgb(0xc4553f).into(),
            cobalt: rgb(0x3b61ac).into(),
            ochre: rgb(0xb37b22).into(),
            scrim: rgb(0x14161a).into(),
            card: rgb(0xffffff).into(),
            surface_raised: rgb(0xffffff).into(),
            group: rgb(0xf0f1ee).into(),
            divider: rgb(0xe2e4de).into(),
            selection: rgb(0xd6e1f2).into(),
        }
    }
}

#[test]
fn splits_interleaved_markdown_visuals_and_pele_diagrams() {
    let reply = "Before prose.\n\n```renoa-visual\n{\"kind\":\"metrics\",\"title\":\"Stats\",\"items\":[{\"label\":\"Credits\",\"value\":\"$3,254\",\"delta\":\"-1.4%\",\"spark\":[10,9,8]}]}\n```\n\nMiddle note.\n\n```diagram\nflowchart LR\n  A[Mic] --> B[Host] --> C[Vertex]\n```\n\nAfter prose.";
    let segments = split_reply(reply, false);
    assert_eq!(segments.len(), 5);
    assert_eq!(segments[0], Segment::Markdown("Before prose.".to_owned()));
    assert!(matches!(
        &segments[1],
        Segment::Visual(block) if matches!(block.spec, VisualSpec::Metrics(_))
    ));
    assert_eq!(segments[2], Segment::Markdown("Middle note.".to_owned()));
    assert!(matches!(
        &segments[3],
        Segment::Visual(block) if matches!(block.spec, VisualSpec::Diagram(_))
    ));
    assert_eq!(segments[4], Segment::Markdown("After prose.".to_owned()));
}

#[test]
fn streaming_unclosed_visual_shows_placeholder_and_malformed_falls_back_to_markdown() {
    let streaming = "Working on it:\n\n```renoa-visual\n{\"kind\":\"area\",\"x\":[\"Mon\"";
    let segments = split_reply(streaming, true);
    assert_eq!(segments.len(), 2);
    assert_eq!(
        segments[1],
        Segment::Streaming {
            label: "Rendering visual…"
        }
    );

    let malformed =
        "Bad visual:\n\n```renoa-visual\n{\"kind\":\"area\",\"x\":[\"Mon\"],\"series\":[]}\n```";
    let settled = split_reply(malformed, false);
    assert_eq!(settled.len(), 1);
    assert!(matches!(&settled[0], Segment::Markdown(md) if md.contains("```renoa-visual")));
}

#[test]
fn inner_code_fence_inside_markdown_block_is_not_misparsed_as_visual() {
    let example = "Example:\n\n````markdown\n```renoa-visual\n{\"kind\":\"metrics\",\"items\":[{\"label\":\"A\",\"value\":\"1\"}]}\n```\n````";
    let segments = split_reply(example, false);
    assert_eq!(segments.len(), 1);
    assert!(matches!(&segments[0], Segment::Markdown(_)));
}

#[test]
fn pele_compiles_flowchart_in_graphite_and_paper_palettes_and_rejects_garbage() {
    let src = "flowchart LR\n  A[Desktop] --> B[Host]\n  B --> C[Vertex AI]";
    let dark = compile_diagram(src, test_palette(true)).expect("compile dark pele diagram");
    let light = compile_diagram(src, test_palette(false)).expect("compile light pele diagram");
    assert_eq!(dark.kind_label(), "flowchart");
    assert_eq!(light.kind_label(), "flowchart");
    assert!(
        compile_diagram("definitely not a diagram", test_palette(true)).is_none(),
        "unsupported diagram text must return None so caller falls back to markdown"
    );
}

#[test]
fn rejects_cyclic_sankey_and_invalid_radar_values() {
    let cyclic_sankey = "```renoa-visual\n{\"kind\":\"sankey\",\"flows\":[{\"from\":\"A\",\"to\":\"B\",\"value\":10},{\"from\":\"B\",\"to\":\"A\",\"value\":5}]}\n```";
    let segments = split_reply(cyclic_sankey, false);
    assert_eq!(segments.len(), 1);
    assert!(
        matches!(&segments[0], Segment::Markdown(_)),
        "cyclic sankey must fall back to markdown instead of rendering empty"
    );

    let negative_radar = "```renoa-visual\n{\"kind\":\"radar\",\"axes\":[\"A\",\"B\",\"C\"],\"series\":[{\"name\":\"S\",\"values\":[-1,2,3]}]}\n```";
    let segments = split_reply(negative_radar, false);
    assert_eq!(segments.len(), 1);
    assert!(matches!(&segments[0], Segment::Markdown(_)));

    let zero_radar = "```renoa-visual\n{\"kind\":\"radar\",\"axes\":[\"A\",\"B\",\"C\"],\"series\":[{\"name\":\"S\",\"values\":[0,0,0]}]}\n```";
    let segments = split_reply(zero_radar, false);
    assert_eq!(segments.len(), 1);
    assert!(matches!(&segments[0], Segment::Markdown(_)));
}

#[test]
fn rejects_multi_series_and_duplicate_label_bars_and_preserves_indented_code_and_list_fences() {
    let multi_bar = "```renoa-visual\n{\"kind\":\"bar\",\"x\":[\"A\",\"B\"],\"series\":[{\"name\":\"S1\",\"values\":[1,2]},{\"name\":\"S2\",\"values\":[3,4]}]}\n```";
    assert!(matches!(
        split_reply(multi_bar, false).as_slice(),
        [Segment::Markdown(_)]
    ));

    let dup_bar = "```renoa-visual\n{\"kind\":\"bar\",\"items\":[{\"label\":\"A\",\"value\":1},{\"label\":\"A\",\"value\":2}]}\n```";
    assert!(matches!(
        split_reply(dup_bar, false).as_slice(),
        [Segment::Markdown(_)]
    ));

    let after_visual = "```renoa-visual\n{\"kind\":\"metrics\",\"items\":[{\"label\":\"X\",\"value\":\"1\"}]}\n```\n\n    let indented = 1;\n";
    let segments = split_reply(after_visual, false);
    assert_eq!(segments.len(), 2);
    assert_eq!(
        segments[1],
        Segment::Markdown("    let indented = 1;".to_owned())
    );

    let list_example = "- ````markdown\n  ```renoa-visual\n  {\"kind\":\"metrics\",\"items\":[{\"label\":\"A\",\"value\":\"1\"}]}\n  ```\n  ````\n";
    assert!(matches!(
        split_reply(list_example, false).as_slice(),
        [Segment::Markdown(_)]
    ));
}

#[test]
fn unclosed_list_fence_stops_on_dedent_so_later_visual_renders() {
    let reply = "- ```sh\n  echo hi\n\n```renoa-visual\n{\"kind\":\"metrics\",\"items\":[{\"label\":\"Latency\",\"value\":\"42 ms\"}]}\n```\n";
    let segments = split_reply(reply, false);
    assert_eq!(segments.len(), 2);
    assert!(matches!(&segments[0], Segment::Markdown(md) if md.contains("echo hi")));
    assert!(matches!(
        &segments[1],
        Segment::Visual(block) if matches!(&block.spec, VisualSpec::Metrics(_))
    ));

    // A lazily dedented closing fence on a list-item code block should close it
    // cleanly rather than opening a fresh top-level fence that swallows later cards.
    let lazy_close = "- ```sh\n  echo hi\n```\n\n```renoa-visual\n{\"kind\":\"metrics\",\"items\":[{\"label\":\"Uptime\",\"value\":\"99.9%\"}]}\n```\n";
    let segments = split_reply(lazy_close, false);
    assert_eq!(segments.len(), 2);
    assert!(matches!(
        &segments[1],
        Segment::Visual(block) if matches!(&block.spec, VisualSpec::Metrics(_))
    ));
}

#[test]
fn tight_y_domain_pins_narrow_positive_bands_and_preserves_zero_baseline() {
    let narrow = vec![SeriesSpec {
        name: "Price".into(),
        color: None,
        values: vec![304.0, 312.0, 321.0, 318.0],
    }];
    let (lo, hi) = tight_y_domain(&narrow).expect("narrow high-altitude band gets a tight domain");
    assert!(lo > 290.0 && lo < 304.0, "expected padded floor, got {lo}");
    assert!(
        hi > 321.0 && hi < 330.0,
        "expected padded ceiling, got {hi}"
    );

    let low_origin = vec![SeriesSpec {
        name: "Requests".into(),
        color: None,
        values: vec![10.0, 50.0, 100.0],
    }];
    assert_eq!(tight_y_domain(&low_origin), None);

    let signed = vec![SeriesSpec {
        name: "Delta".into(),
        color: None,
        values: vec![-5.0, 2.0, 9.0],
    }];
    assert_eq!(tight_y_domain(&signed), None);

    let flat = vec![SeriesSpec {
        name: "Flat".into(),
        color: None,
        values: vec![42.0, 42.0, 42.0],
    }];
    assert_eq!(tight_y_domain(&flat), None);
}

#[test]
fn format_chart_number_formats_integers_decimals_and_magnitudes() {
    assert_eq!(format_chart_number(1250.0).as_ref(), "1,250");
    assert_eq!(format_chart_number(-4200.0).as_ref(), "-4,200");
    assert_eq!(format_chart_number(321.50).as_ref(), "321.5");
    assert_eq!(format_chart_number(12.34).as_ref(), "12.34");
    assert_eq!(format_chart_number(2_500_000.0).as_ref(), "2.50M");
    assert_eq!(format_chart_number(1_250_000_000.0).as_ref(), "1.25B");
    assert_eq!(format_chart_number(f64::NAN).as_ref(), "—");
}

#[test]
fn candlestick_validates_ohlc_bounds_and_unique_labels() {
    let valid = "```renoa-visual\n{\"kind\":\"candlestick\",\"title\":\"Ather\",\"candles\":[{\"label\":\"D1\",\"open\":304,\"high\":318,\"low\":301,\"close\":315},{\"label\":\"D2\",\"open\":315,\"high\":325,\"low\":310,\"close\":312}]}\n```";
    let parsed = split_reply(valid, false);
    assert_eq!(parsed.len(), 1);
    assert!(matches!(
        &parsed[0],
        Segment::Visual(block) if matches!(&block.spec, VisualSpec::Candlestick(_))
    ));

    // Low above open violates OHLC bounds and must fall back to Markdown.
    let bad_low = "```renoa-visual\n{\"kind\":\"candlestick\",\"candles\":[{\"label\":\"D1\",\"open\":304,\"high\":318,\"low\":310,\"close\":315}]}\n```";
    assert!(matches!(
        split_reply(bad_low, false).as_slice(),
        [Segment::Markdown(_)]
    ));

    // Duplicate candle labels would collide on ScaleBand and must fall back.
    let dup_label = "```renoa-visual\n{\"kind\":\"candlestick\",\"candles\":[{\"label\":\"D1\",\"open\":10,\"high\":12,\"low\":9,\"close\":11},{\"label\":\"D1\",\"open\":11,\"high\":13,\"low\":10,\"close\":12}]}\n```";
    assert!(matches!(
        split_reply(dup_label, false).as_slice(),
        [Segment::Markdown(_)]
    ));
}
