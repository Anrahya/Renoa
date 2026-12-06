//! Library split pane: filterable board index rail on the left, delegating the
//! open board detail pane to `detail.rs`.

mod detail;

use chrono::Local;
use gpui_kit::{
    AnyElement, AppContext as _, Context, Div, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
    assets::IconName,
    component::input::{Input, InputEvent, InputState},
    div,
    prelude::FluentBuilder as _,
};

use super::{
    Library,
    model::{BoardKind, LibrarySummary},
};
use crate::{
    glass, icons,
    sheets::{Loaded, pill},
    stamp,
    theme::{Palette, u},
};

const RAIL_WIDTH: f32 = 252.;
const DETAIL_MAX_WIDTH: f32 = 760.;

pub(super) fn render(
    lib: &mut Library,
    palette: Palette,
    window: &mut Window,
    cx: &mut Context<Library>,
) -> impl IntoElement {
    let filter_input = lib.ensure_filter_input(window, cx);
    let query = filter_input.read(cx).value().trim().to_ascii_lowercase();
    let rail = render_rail(lib, &filter_input, &query, palette, cx);
    let detail = detail::render_detail(lib, palette, window, cx);

    div()
        .id("library-view")
        .size_full()
        .flex()
        .min_h_0()
        .child(rail)
        .child(detail)
        .test_support()
}

fn render_rail(
    lib: &Library,
    filter_input: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
    query: &str,
    palette: Palette,
    cx: &mut Context<Library>,
) -> Div {
    let now = Local::now();
    let header = div()
        .px(u(14.))
        .pt(u(18.))
        .pb(u(10.))
        .flex()
        .items_center()
        .justify_between()
        .gap(u(8.))
        .child(
            div()
                .text_size(u(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text)
                .child("Library"),
        )
        .child(
            div()
                .id("library-refresh")
                .size(u(26.))
                .rounded(u(7.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|btn| btn.bg(palette.hover))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.read_list(cx);
                    if let Some(slug) = this.selected_slug.clone() {
                        this.fetch_board(slug, cx);
                    }
                }))
                .child(icons::svg(IconName::RefreshCw, 13., palette.secondary))
                .test_support(),
        );

    let search = div()
        .mx(u(10.))
        .mb(u(8.))
        .px(u(9.))
        .py(u(5.))
        .rounded(u(9.))
        .bg(palette.card)
        .border_1()
        .border_color(palette.outline)
        .flex()
        .items_center()
        .gap(u(7.))
        .child(icons::svg(IconName::Search, 13., palette.secondary))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(filter_input).appearance(false)),
        );

    let body: AnyElement = match &lib.list {
        Loaded::Waiting => div()
            .px(u(14.))
            .py(u(16.))
            .text_size(u(12.5))
            .text_color(palette.secondary)
            .child("Loading boards…")
            .into_any_element(),
        Loaded::Unread => div()
            .px(u(14.))
            .py(u(16.))
            .flex()
            .flex_col()
            .gap(u(10.))
            .child(
                div()
                    .text_size(u(12.5))
                    .text_color(palette.secondary)
                    .child("Couldn't reach Library right now."),
            )
            .child(
                pill("lib-retry", "Try again", false, palette)
                    .on_click(cx.listener(|this, _, _, cx| this.read_list(cx))),
            )
            .into_any_element(),
        Loaded::Ready(items) => {
            let matches = |b: &&LibrarySummary| {
                query.is_empty()
                    || b.title.to_ascii_lowercase().contains(query)
                    || b.subtitle.to_ascii_lowercase().contains(query)
                    || b.slug.contains(query)
            };
            let pinned: Vec<&LibrarySummary> = items
                .iter()
                .filter(|b| !b.archived && b.pinned && matches(b))
                .collect();
            let living: Vec<&LibrarySummary> = items
                .iter()
                .filter(|b| !b.archived && !b.pinned && b.kind == BoardKind::Living && matches(b))
                .collect();
            let briefs: Vec<&LibrarySummary> = items
                .iter()
                .filter(|b| !b.archived && !b.pinned && b.kind == BoardKind::Brief && matches(b))
                .collect();
            let archived: Vec<&LibrarySummary> =
                items.iter().filter(|b| b.archived && matches(b)).collect();

            let empty_filtered =
                pinned.is_empty() && living.is_empty() && briefs.is_empty() && archived.is_empty();

            div()
                .id("library-rail-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(u(8.))
                .pb(u(16.))
                .flex()
                .flex_col()
                .gap(u(12.))
                .when(empty_filtered, |col| {
                    col.child(
                        div()
                            .px(u(8.))
                            .py(u(12.))
                            .text_size(u(12.))
                            .text_color(palette.secondary)
                            .child(if query.is_empty() {
                                "No boards saved yet."
                            } else {
                                "No boards match that filter."
                            }),
                    )
                })
                .when(!pinned.is_empty(), |col| {
                    col.child(rail_group("PINNED", &pinned, lib, &now, palette, cx))
                })
                .when(!living.is_empty(), |col| {
                    col.child(rail_group("LIVING", &living, lib, &now, palette, cx))
                })
                .when(!briefs.is_empty(), |col| {
                    col.child(rail_group("BRIEFS", &briefs, lib, &now, palette, cx))
                })
                .when(!archived.is_empty(), |col| {
                    let count = archived.len();
                    let expanded = lib.show_archived || !query.is_empty();
                    col.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(u(2.))
                            .child(
                                div()
                                    .id("lib-archived-toggle")
                                    .px(u(8.))
                                    .py(u(4.))
                                    .rounded(u(6.))
                                    .flex()
                                    .items_center()
                                    .gap(u(5.))
                                    .cursor_pointer()
                                    .hover(|r| r.bg(palette.hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_archived_section(cx);
                                    }))
                                    .child(icons::svg(
                                        if expanded {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        },
                                        11.,
                                        palette.secondary,
                                    ))
                                    .child(
                                        div()
                                            .text_size(u(10.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(palette.secondary.opacity(0.8))
                                            .child(format!("ARCHIVED ({count})")),
                                    )
                                    .test_support(),
                            )
                            .when(expanded, |section| {
                                section.children(
                                    archived
                                        .iter()
                                        .map(|item| rail_row(item, lib, &now, palette, cx)),
                                )
                            }),
                    )
                })
                .when(lib.next_cursor.is_some(), |col| {
                    let loading = lib.loading_more;
                    col.child(
                        div()
                            .id("lib-load-more")
                            .mx(u(6.))
                            .py(u(6.))
                            .rounded(u(8.))
                            .bg(palette.card)
                            .border_1()
                            .border_color(palette.outline)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(u(12.))
                            .text_color(palette.secondary)
                            .when(!loading, |btn| {
                                btn.cursor_pointer()
                                    .hover(|b| b.bg(palette.hover).text_color(palette.text))
                                    .on_click(cx.listener(|this, _, _, cx| this.load_more(cx)))
                            })
                            .child(if loading { "Loading…" } else { "Load more" })
                            .test_support(),
                    )
                })
                .into_any_element()
        }
    };

    div()
        .w(u(RAIL_WIDTH))
        .h_full()
        .flex_none()
        .border_r_1()
        .border_color(palette.divider)
        .bg(palette.sidebar.opacity(0.45))
        .flex()
        .flex_col()
        .child(header)
        .child(search)
        .child(body)
}

fn rail_group(
    heading: &'static str,
    items: &[&LibrarySummary],
    lib: &Library,
    now: &chrono::DateTime<Local>,
    palette: Palette,
    cx: &mut Context<Library>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(u(2.))
        .child(
            div()
                .px(u(8.))
                .pb(u(2.))
                .text_size(u(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.secondary.opacity(0.8))
                .child(heading),
        )
        .children(
            items
                .iter()
                .map(|item| rail_row(item, lib, now, palette, cx)),
        )
}

fn rail_row(
    item: &LibrarySummary,
    lib: &Library,
    now: &chrono::DateTime<Local>,
    palette: Palette,
    cx: &mut Context<Library>,
) -> AnyElement {
    let selected = lib.selected_slug.as_deref() == Some(item.slug.as_str());
    let slug = item.slug.clone();
    let stamp = stamp::short(item.updated_at_ms, now);
    let sub = if !item.subtitle.trim().is_empty() {
        item.subtitle.clone()
    } else {
        item.updated_by.label().to_owned()
    };

    div()
        .id(SharedString::from(format!("lib-row-{}", item.slug)))
        .px(u(9.))
        .py(u(8.))
        .rounded(u(9.))
        .cursor_pointer()
        .flex()
        .flex_col()
        .gap(u(2.))
        .when(selected, |row| {
            row.bg(glass::surface_fill(palette))
                .border_1()
                .border_color(glass::rim_strong(palette))
                .shadow_2xs()
        })
        .when(!selected, |row| row.hover(|r| r.bg(palette.hover)))
        .on_click(cx.listener(move |this, _, _, cx| this.open_board(slug.clone(), cx)))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(u(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(u(13.))
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if item.archived {
                            palette.secondary
                        } else if selected {
                            palette.text
                        } else {
                            palette.text_soft
                        })
                        .child(SharedString::from(item.title.clone())),
                )
                .when(item.pinned, |row| {
                    row.child(icons::svg(IconName::Pin, 11., palette.secondary))
                }),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(u(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(u(11.))
                        .text_color(palette.secondary)
                        .child(SharedString::from(sub)),
                )
                .when(!stamp.is_empty(), |row| {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(u(10.5))
                            .text_color(palette.secondary.opacity(0.8))
                            .child(stamp),
                    )
                }),
        )
        .test_support()
        .into_any_element()
}

impl Library {
    /// Lazily ensures the sidebar search filter input exists once a Window is available.
    pub(super) fn ensure_filter_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(input) = &self.filter_input {
            return input.clone();
        }
        let state = cx.new(|cx| InputState::new(window, cx).placeholder("Filter boards…"));
        cx.subscribe_in(&state, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        self.filter_input = Some(state.clone());
        state
    }

    /// Lazily ensures a quick-add `InputState` exists for checklist `block_id`.
    pub(super) fn ensure_add_input(
        &mut self,
        block_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if self.add_inputs_slug != self.selected_slug {
            self.add_inputs.clear();
            self.restore_drafts.clear();
            self.add_inputs_slug = self.selected_slug.clone();
        }
        let state = if let Some(existing) = self.add_inputs.get(block_id) {
            existing.clone()
        } else {
            let state = cx.new(|cx| InputState::new(window, cx).placeholder("Add item…"));
            let bid = block_id.to_owned();
            cx.subscribe_in(
                &state,
                window,
                move |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        this.submit_add_input(bid.clone(), window, cx);
                    }
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            )
            .detach();
            self.add_inputs.insert(block_id.to_owned(), state.clone());
            state
        };
        if let Some(draft) = self.restore_drafts.remove(block_id)
            && state.read(cx).value().trim().is_empty()
        {
            state.update(cx, |s, cx| s.set_value(draft, window, cx));
        }
        state
    }
}
