//! Library's place in the chats: its sidebar row below Home, the split Library
//! pane with docked "Ask Renoa" bar, and navigation from chat cards/links.

use gpui_kit::{
    AppContext as _, Context, Entity, Focusable as _, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
    assets::IconName,
    component::input::{InputEvent, Textarea, TextareaState},
    div,
    prelude::FluentBuilder as _,
};
use uuid::Uuid;

use super::{Chats, composer::send_arrow};
use crate::{
    chat::app_chat_task_id,
    face::Face,
    glass, icons,
    link::{Command, host_agent},
    theme::{Palette, u},
};

impl Chats {
    /// Creates and subscribes the docked "Ask Renoa" composer at the bottom of Library.
    pub(super) fn new_library_composer(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Ask Renoa to update this board…")
                .soft_wrap(true)
                .auto_grow(1, 4)
                .submit_on_enter(true)
        });
        cx.subscribe_in(
            &state,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => {
                    this.send_from_library(window, cx);
                }
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();
        state
    }

    pub(super) fn library_pane(
        &self,
        palette: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let selected = self.library.read(cx).selected_board().cloned();
        let target_idx =
            self.library_target_agent_index(selected.as_ref().and_then(|b| b.agent_id.as_deref()));
        let ask_bar = target_idx
            .and_then(|idx| self.agents.get(idx))
            .map(|agent| {
                let (look, is_primary) = self.face(agent);
                let name = agent.name.clone();
                let sendable =
                    self.linked && !self.library_composer.read(cx).value().trim().is_empty();
                let focused = self
                    .library_composer
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window);
                let (fill, arrow) = if sendable {
                    (palette.text, palette.background)
                } else {
                    (palette.chat_agent, palette.secondary.opacity(0.6))
                };
                let context_pill = selected
                    .as_ref()
                    .map(|b| SharedString::from(format!("About {}", b.title)));
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px(u(28.))
                    .pt(u(8.))
                    .pb(u(18.))
                    .border_t_1()
                    .border_color(palette.divider)
                    .child(
                        div()
                            .w_full()
                            .max_w(u(760.))
                            .flex()
                            .flex_col()
                            .gap(u(5.))
                            .when_some(context_pill, |col, label| {
                                col.child(
                                    div()
                                        .px(u(12.))
                                        .text_size(u(11.))
                                        .text_color(palette.secondary)
                                        .child(label),
                                )
                            })
                            .child(
                                div()
                                    .w_full()
                                    .relative()
                                    .overflow_hidden()
                                    .flex()
                                    .items_end()
                                    .gap(u(10.))
                                    .pl(u(12.))
                                    .pr(u(7.))
                                    .py(u(7.))
                                    .rounded(u(23.))
                                    .bg(glass::surface_fill(palette))
                                    .border_1()
                                    .border_color(if focused {
                                        glass::rim_strong(palette)
                                    } else {
                                        glass::rim(palette)
                                    })
                                    .shadow_lg()
                                    .child(glass::top_specular(22., palette))
                                    .child(div().pb(u(4.)).flex_none().child(Face::new(
                                        look,
                                        is_primary,
                                        palette,
                                        u(24.),
                                    )))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .min_h(u(32.))
                                            .flex()
                                            .items_center()
                                            .child(
                                                div()
                                                    .id("library-composer")
                                                    .w_full()
                                                    .py(u(3.))
                                                    .test_support()
                                                    .child(
                                                        Textarea::new(&self.library_composer)
                                                            .aria_label(format!(
                                                                "Ask {name} about this board"
                                                            ))
                                                            .appearance(false)
                                                            .bordered(false),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("library-send")
                                            .size(u(32.))
                                            .flex_none()
                                            .rounded_full()
                                            .bg(fill)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when(sendable, |button| {
                                                button
                                                    .cursor_pointer()
                                                    .hover(|b| b.opacity(0.84))
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.send_from_library(window, cx);
                                                    }))
                                            })
                                            .test_support()
                                            .child(send_arrow(arrow)),
                                    ),
                            ),
                    )
            });

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .track_focus(&self.library_focus)
            .child(div().flex_1().min_h_0().child(self.library.clone()))
            .children(ask_bar)
    }

    fn library_target_agent_index(&self, board_agent_id: Option<&str>) -> Option<usize> {
        if let Some(id) = board_agent_id.and_then(|s| Uuid::parse_str(s).ok())
            && let Some(idx) = self
                .agents
                .iter()
                .position(|a| host_agent(a.target.as_str()) == Some(id))
        {
            return Some(idx);
        }
        (!self.agents.is_empty()).then_some(0)
    }

    /// Sends a board-scoped follow-up to the board's authoring (or main) agent
    /// and opens that conversation.
    pub(super) fn send_from_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.library_composer.read(cx).value().trim().to_owned();
        if prompt.is_empty() || !self.linked {
            return;
        }
        let selected = self.library.read(cx).selected_board().cloned();
        let Some(agent_idx) =
            self.library_target_agent_index(selected.as_ref().and_then(|b| b.agent_id.as_deref()))
        else {
            return;
        };
        let agent = &self.agents[agent_idx];
        let task_id = app_chat_task_id(agent.node_id, agent.target.as_str());
        let context = selected.map(|board| board_surface_context(&board.title, &board.slug));
        self.library_composer
            .update(cx, |composer, cx| composer.set_value("", window, cx));
        self.open_agent(agent_idx, window, cx);
        let _ = self.commands.send(Command::Send {
            task_id,
            text: prompt,
            context,
            steer: true,
            sent: None,
        });
        self.unsent.remove(&task_id);
        self.stop_notices.remove(&task_id);
        cx.notify();
    }

    /// Opens the Library view and refreshes the board index.
    pub(super) fn go_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_dictation(cx);
        self.dictation.notice = None;
        self.sheet = None;
        self.jumping = None;
        self.on_home = false;
        self.on_library = true;
        window.focus(&self.library_focus, cx);
        self.library.update(cx, |lib, cx| {
            lib.set_viewing(true, cx);
            lib.read_list(cx);
        });
        cx.notify();
    }

    /// Opens a specific Library board by `slug` (called from inline chat cards
    /// and clickable `renoa-library:<slug>` links).
    pub(super) fn open_library_board(
        &mut self,
        slug: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_dictation(cx);
        self.dictation.notice = None;
        self.sheet = None;
        self.jumping = None;
        self.on_home = false;
        self.on_library = true;
        window.focus(&self.library_focus, cx);
        let slug = slug.to_owned();
        self.library.update(cx, |lib, cx| {
            lib.set_viewing(true, cx);
            lib.read_list(cx);
            lib.open_board(slug, cx);
        });
        cx.notify();
    }

    /// Compact single-line Library row in the sidebar right below Home.
    pub(super) fn library_row(&self, palette: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.library.read(cx).active_count();
        let active = self.on_library;
        let icon_tint = if active {
            palette.text
        } else {
            palette.secondary
        };
        div()
            .id("library-row")
            .mx(u(8.))
            .h(u(36.))
            .relative()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(u(9.))
            .px(u(9.))
            .rounded(u(10.))
            .cursor_pointer()
            .when(active, |row| {
                row.bg(glass::surface_fill(palette))
                    .border_1()
                    .border_color(glass::rim_strong(palette))
                    .shadow_xs()
                    .child(glass::top_specular(10., palette))
            })
            .when(!active, |row| row.hover(|row| row.bg(palette.hover)))
            .on_click(cx.listener(|this, _, window, cx| this.go_library(window, cx)))
            .child(
                div()
                    .size(u(24.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icons::svg(IconName::Library, 14.5, icon_tint)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(u(13.))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if active {
                        palette.text
                    } else {
                        palette.text_soft
                    })
                    .child("Library"),
            )
            .when(count > 0, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(u(11.))
                        .text_color(palette.secondary)
                        .child(count.to_string()),
                )
            })
            .test_support()
    }
}

/// Formats board context for `CommandInput::Text.context` (bounded <= 256 bytes,
/// control-char free) so the agent knows which board the owner asked from
/// without polluting the owner's chat bubble text.
fn board_surface_context(title: &str, slug: &str) -> String {
    const MAX_TITLE_BYTES: usize = 120;
    let clean: String = title
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>();
    let clean = clean.trim();
    let mut shown = String::new();
    for ch in clean.chars() {
        if shown.len() + ch.len_utf8() > MAX_TITLE_BYTES {
            break;
        }
        shown.push(ch);
    }
    if shown.is_empty() {
        format!("Sent from Library board (slug: {slug}).")
    } else {
        format!("Sent from Library board \"{shown}\" (slug: {slug}).")
    }
}
