//! Renoa for the desktop: a thin chat with the owner's agents over RCP.

mod app;
mod attachments;
mod cache;
mod chat;
mod chats;
mod device;
mod dictation;
mod face;
mod glass;
mod home;
mod icons;
mod key;
mod library;
mod link;
mod menus;
mod notice;
mod sheets;
mod stamp;
#[cfg(test)]
mod test_events;
mod theme;
mod update;
mod vault;

use gpui_kit::{
    AppContext as _, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, px, size,
};

fn install_tls_provider() {
    // Install aws-lc-rs as the process-default rustls CryptoProvider so
    // reqwest and tokio-tungstenite use X25519MLKEM768 first even when
    // transitive dependencies unify the ring feature on rustls.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

fn main() {
    install_tls_provider();
    gpui_kit::application().with_assets(icons::Icons).run(|cx| {
        gpui_kit::init(cx);
        menus::install(cx);
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("Renoa".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(16.))),
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1000.), px(700.)),
                cx,
            ))),
            // Linux desktops match the window to `live.renoa.Renoa.desktop`.
            app_id: Some("live.renoa.Renoa".to_owned()),
            ..WindowOptions::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| app::Renoa::new(window, cx))
        })
        .expect("open the window");
        // The app is its one window.
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}

#[cfg(test)]
mod tls_tests {
    use super::install_tls_provider;

    #[test]
    fn default_tls_provider_prefers_hybrid_post_quantum_key_exchange() {
        install_tls_provider();
        let provider = rustls::crypto::CryptoProvider::get_default()
            .expect("process-default rustls provider should be installed");
        let first = provider
            .kx_groups
            .first()
            .expect("provider should advertise at least one key exchange group");
        assert_eq!(first.name(), rustls::NamedGroup::X25519MLKEM768);
    }
}
