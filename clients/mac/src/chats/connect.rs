//! Setup link cards waiting for the owner, shown over whatever screen is open
//! so a link from any agent is always reachable. Connect opens the link in the
//! system browser and acknowledges it only after the OS accepts the handoff (or
//! if the link already expired); Not now acknowledges it without opening.

use std::{collections::HashSet, time::Duration};
#[cfg(not(test))]
use std::{
    process::{Command as ProcessCommand, Stdio},
    time::Instant,
};

use gpui_kit::{
    Animation, AnimationExt as _, Context, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, assets::IconName, div, ease_out_quint, prelude::FluentBuilder as _,
};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::Chats;
use crate::{
    glass, icons,
    link::Command,
    notice::{HeldLink, now_ms},
    sheets::pill,
    theme::{Palette, u},
};

const ACK_FAILED: &str = "Could not reach Renoa. Check your connection and try again.";

#[cfg(target_os = "macos")]
const BROWSER_FAILED: &str = "This Mac has no browser to open the link in.";
#[cfg(not(target_os = "macos"))]
const BROWSER_FAILED: &str = "This PC has no browser to open the link in.";

#[cfg(test)]
type UrlOpener = Box<dyn Fn(&str) -> bool>;

/// Held setup links and any in-flight or failed acknowledgement for them.
#[derive(Default)]
pub(super) struct SetupLinks {
    links: Vec<HeldLink>,
    pending: HashSet<Uuid>,
    problem: Option<(Uuid, &'static str)>,
    #[cfg(test)]
    opener: Option<UrlOpener>,
}

impl SetupLinks {
    pub(super) fn set(&mut self, links: Vec<HeldLink>) {
        self.links = links;
        self.pending
            .retain(|id| self.links.iter().any(|item| item.notice_id == *id));
        if let Some((id, _)) = self.problem
            && !self.links.iter().any(|item| item.notice_id == id)
        {
            self.problem = None;
        }
    }

    pub(super) fn current(&self) -> Option<(&HeldLink, usize)> {
        let now = now_ms();
        let active: Vec<&HeldLink> = self
            .links
            .iter()
            .filter(|item| item.link.expires_at_ms > now)
            .collect();
        let count = active.len();
        active.first().copied().map(|first| (first, count))
    }

    #[cfg(test)]
    pub(super) fn problem_for(&self, notice_id: Uuid) -> Option<&'static str> {
        self.problem
            .filter(|(id, _)| *id == notice_id)
            .map(|(_, text)| text)
    }

    #[cfg(test)]
    pub(super) fn set_opener(&mut self, opener: impl Fn(&str) -> bool + 'static) {
        self.opener = Some(Box::new(opener));
    }
}

impl Chats {
    /// The first setup link waiting for the owner, floating at the top of the
    /// workspace above any open sheet.
    pub(super) fn setup_link_card(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (held, count) = self.setup_links.current()?;
        let notice_id = held.notice_id;
        let url = held.link.url.clone();
        let expires_at_ms = held.link.expires_at_ms;
        let label = held.link.label.clone();
        let words = held.link.kind.words();
        let host = held.link.host();
        let problem = self
            .setup_links
            .problem
            .filter(|(id, _)| *id == notice_id)
            .map(|(_, text)| text);
        let busy = self.setup_links.pending.contains(&notice_id);

        let visual = icons::service_visual(&label, palette);
        Some(
            div()
                .absolute()
                .top(u(16.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .px(u(16.))
                .child(
                    div()
                        .w_full()
                        .max_w(u(436.))
                        .relative()
                        .overflow_hidden()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .gap(u(14.))
                        .px(u(18.))
                        .py(u(16.))
                        .rounded(u(20.))
                        .bg(glass::tinted_fill(visual.tint, palette))
                        .border_1()
                        .border_color(visual.tint.opacity(0.36))
                        .shadow_xl()
                        .child(glass::top_specular(20., palette))
                        .child(
                            div()
                                .flex()
                                .items_start()
                                .gap(u(13.))
                                .child(icons::service_badge(&label, 42., palette))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(u(3.))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(u(8.))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(u(14.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(palette.text)
                                                        .child(label),
                                                )
                                                .child(
                                                    div()
                                                        .flex_none()
                                                        .px(u(7.))
                                                        .py(u(2.))
                                                        .rounded_full()
                                                        .bg(visual.tint.opacity(0.16))
                                                        .border_1()
                                                        .border_color(visual.tint.opacity(0.32))
                                                        .text_size(u(10.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(visual.tint)
                                                        .child(if count > 1 {
                                                            format!("1 of {count}")
                                                        } else {
                                                            "Authorization".to_owned()
                                                        }),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(u(12.5))
                                                .line_height(u(17.5))
                                                .text_color(palette.secondary)
                                                .child(words),
                                        )
                                        .when_some(host, |col, host| {
                                            col.child(
                                                div()
                                                    .mt(u(2.))
                                                    .flex()
                                                    .items_center()
                                                    .gap(u(5.))
                                                    .child(icons::svg(
                                                        IconName::Lock,
                                                        11.,
                                                        palette.secondary,
                                                    ))
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_size(u(11.5))
                                                            .text_color(palette.secondary)
                                                            .child(host),
                                                    ),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(u(8.))
                                .child(
                                    pill("setup-link-dismiss", "Not now", false, palette)
                                        .test_support()
                                        .when(busy, |button| button.opacity(0.6))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.acknowledge_setup_link(notice_id, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .id("setup-link-connect")
                                        .test_support()
                                        .h(u(30.))
                                        .px(u(14.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .gap(u(6.))
                                        .rounded_full()
                                        .bg(palette.text)
                                        .text_color(palette.background)
                                        .text_size(u(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .cursor_pointer()
                                        .hover(|button| button.opacity(0.88))
                                        .when(busy, |button| button.opacity(0.6))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_setup_link(
                                                notice_id,
                                                &url,
                                                expires_at_ms,
                                                cx,
                                            );
                                        }))
                                        .child(if busy { "Opening…" } else { "Authorize" })
                                        .child(icons::svg(
                                            IconName::ExternalLink,
                                            12.,
                                            palette.background,
                                        )),
                                ),
                        )
                        .when_some(problem, |card, text| {
                            card.child(
                                div()
                                    .text_size(u(12.))
                                    .text_color(palette.danger)
                                    .child(text),
                            )
                        })
                        .with_animation(
                            ("setup-card-in", notice_id.as_u128() as usize),
                            Animation::new(Duration::from_millis(280))
                                .with_easing(ease_out_quint()),
                            |card, t| card.top(u(-12. * (1. - t))).opacity(t),
                        ),
                ),
        )
    }

    pub(super) fn open_setup_link(
        &mut self,
        notice_id: Uuid,
        url: &str,
        expires_at_ms: i64,
        cx: &mut Context<Self>,
    ) {
        if self.setup_links.pending.contains(&notice_id) {
            return;
        }
        // A link that expired while on screen leads nowhere; put it away instead.
        if expires_at_ms <= now_ms() {
            self.acknowledge_setup_link(notice_id, cx);
            return;
        }
        if self
            .setup_links
            .problem
            .is_some_and(|(id, _)| id == notice_id)
        {
            self.setup_links.problem = None;
        }
        #[cfg(test)]
        {
            let opened = if let Some(opener) = &self.setup_links.opener {
                opener(url)
            } else {
                cx.open_url(url);
                true
            };
            if opened {
                self.acknowledge_setup_link(notice_id, cx);
            } else {
                self.setup_links.problem = Some((notice_id, BROWSER_FAILED));
                cx.notify();
            }
        }
        #[cfg(not(test))]
        {
            self.setup_links.pending.insert(notice_id);
            cx.notify();
            let url = url.to_owned();
            let launched = crate::link::runtime().spawn_blocking(move || launch_browser(&url));
            cx.spawn(async move |this, cx| {
                let opened = launched.await.unwrap_or(false);
                let _ = this.update(cx, |this, cx| {
                    this.setup_links.pending.remove(&notice_id);
                    if opened {
                        this.acknowledge_setup_link(notice_id, cx);
                    } else {
                        this.setup_links.problem = Some((notice_id, BROWSER_FAILED));
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub(super) fn acknowledge_setup_link(&mut self, notice_id: Uuid, cx: &mut Context<Self>) {
        if !self.setup_links.pending.insert(notice_id) {
            return;
        }
        if self
            .setup_links
            .problem
            .is_some_and(|(id, _)| id == notice_id)
        {
            self.setup_links.problem = None;
        }
        let (tx, rx) = oneshot::channel();
        let sent = self
            .commands
            .send(Command::AcknowledgeNotice {
                notice_id,
                answered: tx,
            })
            .is_ok();
        cx.notify();
        if !sent {
            self.setup_links.pending.remove(&notice_id);
            self.setup_links.problem = Some((notice_id, ACK_FAILED));
            return;
        }
        cx.spawn(async move |this, cx| {
            let ok = rx.await.unwrap_or(false);
            let _ = this.update(cx, |this, cx| {
                this.setup_links.pending.remove(&notice_id);
                if ok {
                    this.setup_links
                        .links
                        .retain(|item| item.notice_id != notice_id);
                    if this
                        .setup_links
                        .problem
                        .is_some_and(|(id, _)| id == notice_id)
                    {
                        this.setup_links.problem = None;
                    }
                } else {
                    this.setup_links.problem = Some((notice_id, ACK_FAILED));
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// Hands `url` off to the system browser and reports whether the OS accepted it.
/// Waits briefly for immediate handoff errors (such as missing browser or exit
/// status 3/4 from `xdg-open`) without killing a newly cold-started browser.
#[cfg(not(test))]
fn launch_browser(url: &str) -> bool {
    #[cfg(target_os = "macos")]
    const LAUNCHER: &str = "/usr/bin/open";
    #[cfg(not(target_os = "macos"))]
    const LAUNCHER: &str = "xdg-open";

    let Ok(mut child) = ProcessCommand::new(LAUNCHER)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(_) => return false,
        }
    }
    true
}
