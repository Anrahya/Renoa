//! The window's root: signing in until this computer has a credential, then
//! the chats.

use std::sync::{Arc, Mutex};

use gpui_kit::{
    AppContext as _, Context, Entity, FontWeight, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Task, Window, div, prelude::FluentBuilder as _,
};
use renoa_rcp_wire::{DeviceCode, DeviceCredentials};
use tokio::sync::mpsc;

use crate::{
    cache::ChatCache,
    chats::{Chats, SignedOut},
    device,
    key::MacKey,
    link::{self, Endpoints, SignInStep},
    notice::NoticeSecret,
    theme::{self, Palette, u},
    update::{self, Updater, Updates},
    vault,
};

enum Screen {
    /// Loading keys and credentials off the UI thread so frame 1 paints at once.
    Starting,
    /// The secret store cannot keep what Renoa needs; nothing else can work.
    Problem,
    SigningIn {
        code: Option<DeviceCode>,
        unreachable: bool,
    },
    Chats(Entity<Chats>),
}

pub struct Renoa {
    endpoints: Endpoints,
    updates: Entity<Updater>,
    key: Option<Arc<MacKey>>,
    notice_key: Option<Arc<NoticeSecret>>,
    active_cache: Arc<Mutex<Option<ChatCache>>>,
    screen: Screen,
    _work: Option<Task<()>>,
}

impl Renoa {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.set_global(theme::kept_zoom());
        theme::apply(theme::kept_appearance(), window, cx);
        // The system's look matters while the owner leaves it to the system.
        cx.observe_window_appearance(window, |_, window, cx| {
            theme::sync(window, cx);
            cx.notify();
        })
        .detach();
        let endpoints = Endpoints::from_environment();
        let updates = cx.new(|cx| Updater::new(&endpoints.origin, cx));
        cx.observe(&updates, |_, _, cx| cx.notify()).detach();
        cx.set_global(Updates(updates.clone()));
        let active_cache: Arc<Mutex<Option<ChatCache>>> = Arc::new(Mutex::new(None));
        let quit_cache = Arc::clone(&active_cache);
        cx.on_app_quit(move |_, _| {
            if let Ok(guard) = quit_cache.lock()
                && let Some(cache) = guard.as_ref()
            {
                cache.flush();
            }
            async {}
        })
        .detach();
        let mut renoa = Self {
            endpoints,
            updates,
            key: None,
            notice_key: None,
            active_cache,
            screen: Screen::Starting,
            _work: None,
        };
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        link::runtime().spawn_blocking(move || {
            let _ = done_tx.send(vault::load_startup());
        });
        renoa._work = Some(cx.spawn_in(window, async move |this, cx| {
            let Ok(loaded) = done_rx.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                match loaded {
                    Err(problem) => this.fail(&problem),
                    Ok(startup) => {
                        this.key = Some(Arc::new(startup.key));
                        this.notice_key = Some(Arc::new(startup.notice_key));
                        match startup.credentials {
                            Some(credentials) => this.open_chats(credentials, window, cx),
                            None => this.sign_in(window, cx),
                        }
                    }
                }
                cx.notify();
            });
        }));
        renoa
    }

    fn sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.key.clone() else { return };
        self.screen = Screen::SigningIn {
            code: None,
            unreachable: false,
        };
        let (steps_sender, mut steps) = mpsc::unbounded_channel();
        link::runtime().spawn(link::sign_in(
            self.endpoints.clone(),
            key,
            device::computer_name(),
            link::Pace::APP,
            vault::keep_credentials,
            steps_sender,
        ));
        self._work = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(step) = steps.recv().await {
                let applied = this.update_in(cx, |this, window, cx| this.step(step, window, cx));
                if applied.is_err() {
                    return;
                }
            }
        }));
    }

    fn step(&mut self, step: SignInStep, window: &mut Window, cx: &mut Context<Self>) {
        match step {
            SignInStep::Showing(code) => {
                self.screen = Screen::SigningIn {
                    code: Some(code),
                    unreachable: false,
                };
            }
            SignInStep::Reachable(reachable) => {
                if let Screen::SigningIn { unreachable, .. } = &mut self.screen {
                    *unreachable = !reachable;
                }
            }
            SignInStep::SignedIn(credentials) => self.open_chats(credentials, window, cx),
            SignInStep::NotKept(problem) => self.fail(&problem),
        }
        cx.notify();
    }

    fn fail(&mut self, problem: &str) {
        eprintln!("renoa: {problem}");
        self._work = None;
        self.screen = Screen::Problem;
    }

    fn open_chats(
        &mut self,
        credentials: DeviceCredentials,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(key), Some(notice_key)) = (self.key.clone(), self.notice_key.clone()) else {
            return;
        };
        let cache = ChatCache::open(&self.endpoints.origin, credentials.device_id);
        let (commands, commands_received) = mpsc::unbounded_channel();
        let (updates_sender, updates) = mpsc::unbounded_channel();
        link::runtime().spawn(link::session(
            self.endpoints.clone(),
            credentials,
            key,
            notice_key,
            link::Pace::APP,
            commands_received,
            updates_sender,
        ));
        if let Ok(mut guard) = self.active_cache.lock() {
            *guard = cache.clone();
        }
        let sign_out_cache = Arc::clone(&self.active_cache);
        let chats = cx.new(|cx| {
            Chats::with_cache(
                commands,
                updates,
                device::computer_name().into(),
                cache,
                window,
                cx,
            )
        });
        cx.subscribe_in(&chats, window, move |this, _, _: &SignedOut, window, cx| {
            if let Some(cache) = sign_out_cache
                .lock()
                .ok()
                .and_then(|mut guard| guard.take())
            {
                cache.forget_all();
            }
            vault::forget_credentials();
            this.sign_in(window, cx);
            cx.notify();
        })
        .detach();
        self._work = None;
        self.screen = Screen::Chats(chats);
    }
}

impl Render for Renoa {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::of(window, cx);
        let screen = match &self.screen {
            Screen::Starting => div().size_full(),
            Screen::Chats(chats) => div().size_full().child(chats.clone()),
            Screen::Problem => centered(palette)
                .child(
                    div()
                        .text_size(u(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Renoa can't start"),
                )
                .child(
                    div()
                        .max_w(u(340.))
                        .text_center()
                        .text_color(palette.secondary)
                        .child(vault::PROBLEM),
                ),
            Screen::SigningIn { code, unreachable } => {
                let shown: SharedString = code.as_ref().map_or_else(
                    || "· · · ·  · · · ·".into(),
                    |code| spaced(code.expose()).into(),
                );
                centered(palette)
                    .child(
                        div()
                            .text_size(u(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Sign in to Renoa"),
                    )
                    .child(
                        div()
                            .my(u(8.))
                            .px(u(22.))
                            .py(u(14.))
                            .rounded(u(16.))
                            .bg(palette.chat_agent)
                            .font_family("SF Mono")
                            .text_size(u(34.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(shown),
                    )
                    .child(
                        div()
                            .max_w(u(340.))
                            .text_center()
                            .text_color(palette.secondary)
                            .child("On your phone, open Renoa, go to Settings, tap Sign in a computer, and type this code."),
                    )
                    .when(*unreachable, |screen| {
                        screen.child(
                            div()
                                .text_color(palette.attention)
                                .child("Can't reach Renoa. Trying again…"),
                        )
                    })
            }
        };
        let bar = update::updater::bar(&self.updates, palette, cx);
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.background)
            .child(div().flex_1().min_h_0().child(screen))
            .children(bar);
        framed(
            crate::menus::window_items(div().size_full().flex().flex_col().child(content)),
            window,
        )
    }
}

/// The window's frame where the desktop leaves it to the app (GNOME on
/// Wayland): a bar to move, maximise and close the window by, and edges to
/// resize it by. Elsewhere the system draws the frame, around the app on
/// macOS and above it under a Linux window manager.
#[cfg(target_os = "linux")]
fn framed(window_items: gpui_kit::Div, window: &Window) -> gpui_kit::AnyElement {
    use gpui_kit::{
        Decorations,
        component::{TitleBar, window_border},
    };
    if !matches!(window.window_decorations(), Decorations::Client { .. }) {
        return window_items.into_any_element();
    }
    // No shadow: GNOME paints the space it would take solid, not clear.
    window_border()
        .shadow_size(gpui_kit::px(0.))
        .child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(TitleBar::new().child("Renoa"))
                .child(window_items.flex_1().min_h_0()),
        )
        .into_any_element()
}

#[cfg(not(target_os = "linux"))]
fn framed(window_items: gpui_kit::Div, _: &Window) -> gpui_kit::Div {
    window_items
}

fn centered(palette: Palette) -> gpui_kit::Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(u(12.))
        .bg(palette.background)
        .text_color(palette.text)
        .text_size(u(13.))
}

/// The code as two groups of four, the way it is easiest to read aloud.
fn spaced(code: &str) -> String {
    let (first, second) = code.split_at(code.len().min(4));
    format!("{first} {second}")
}
