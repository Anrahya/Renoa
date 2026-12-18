//! Client-side cache and silent background pre-warm for Host-minted Vertex
//! dictation tokens so clicking the mic triggers immediately without waiting
//! for a VPS round-trip.

use gpui_kit::{AsyncWindowContext, Context, Task, WeakEntity, Window};
use renoa_rcp_wire::HostMethod;
use tokio::sync::oneshot;

use crate::{
    chats::Chats,
    dictation::DictationToken,
    link::{
        Command,
        host::{Answer, HostCall},
    },
    notice::now_ms,
};

const TOKEN_REFRESH_MARGIN_MS: u64 = 5 * 60 * 1000;
const FALLBACK_TOKEN_TTL_MS: u64 = 45 * 60 * 1000;
const MAX_CLIENT_TOKEN_TTL_MS: u64 = 60 * 60 * 1000;

struct CachedEntry {
    token: DictationToken,
    expires_at_ms: u64,
}

#[derive(Default)]
pub(in crate::chats) struct TokenCache {
    entry: Option<CachedEntry>,
    prefetching: bool,
    _prefetch: Option<Task<()>>,
}

pub(super) fn current_unix_ms() -> u64 {
    u64::try_from(now_ms()).unwrap_or(0)
}

impl TokenCache {
    pub(in crate::chats) fn fresh(&self, now: u64) -> Option<DictationToken> {
        let entry = self.entry.as_ref()?;
        (now.saturating_add(TOKEN_REFRESH_MARGIN_MS) < entry.expires_at_ms)
            .then(|| entry.token.clone())
    }

    pub(super) fn store(&mut self, token: DictationToken, now: u64) {
        let expires_at_ms = match token.expires_at_ms {
            Some(exp) if exp <= now => {
                self.entry = None;
                return;
            }
            Some(exp) => exp.min(now.saturating_add(MAX_CLIENT_TOKEN_TTL_MS)),
            None => now.saturating_add(FALLBACK_TOKEN_TTL_MS),
        };
        self.entry = Some(CachedEntry {
            token,
            expires_at_ms,
        });
    }

    pub(super) fn clear(&mut self) {
        self.entry = None;
        self.prefetching = false;
        self._prefetch = None;
    }

    pub(super) const fn prefetching(&self) -> bool {
        self.prefetching
    }

    pub(super) fn begin_prefetch(&mut self, task: Task<()>) {
        self.prefetching = true;
        self._prefetch = Some(task);
    }

    pub(super) fn finish_prefetch(&mut self) {
        self.prefetching = false;
        self._prefetch = None;
    }
}

pub(super) fn request_host_token(
    chats: &Chats,
) -> Result<oneshot::Receiver<Answer<String>>, &'static str> {
    let (answered, rx) = oneshot::channel();
    chats
        .commands
        .send(Command::Host(HostCall {
            method: HostMethod::Post,
            path: "/v1/host/dictation/token".to_owned(),
            body: None,
            answered,
        }))
        .map_err(|_| "Couldn't reach your Host for dictation.")?;
    Ok(rx)
}

pub(super) async fn await_token_or_fail(
    rx: oneshot::Receiver<Answer<String>>,
    this: &WeakEntity<Chats>,
    cx: &mut AsyncWindowContext,
    generation: u64,
) -> Option<DictationToken> {
    match rx.await.unwrap_or(Answer::Lost).read::<DictationToken>() {
        Answer::Said(token) => {
            let _ = this.update(cx, |this, _| {
                if this.linked {
                    this.dictation
                        .tokens
                        .store(token.clone(), current_unix_ms());
                }
            });
            Some(token)
        }
        Answer::Missing => {
            let _ = this.update(cx, |this, cx| {
                this.fail_dictation(
                    generation,
                    "Dictation isn't configured on your Host yet.",
                    cx,
                );
            });
            None
        }
        Answer::Conflict | Answer::Later | Answer::Lost => {
            let _ = this.update(cx, |this, cx| {
                this.fail_dictation(generation, "Couldn't start dictation. Try again.", cx);
            });
            None
        }
    }
}

impl Chats {
    /// Silently pre-warms the Vertex dictation token in the background once the
    /// client links to the Host so clicking the mic triggers in ~0 ms.
    pub(in crate::chats) fn prewarm_dictation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.linked
            || self.dictation.tokens.prefetching()
            || self.dictation.tokens.fresh(current_unix_ms()).is_some()
        {
            return;
        }
        let Ok(rx) = request_host_token(self) else {
            return;
        };
        let task = cx.spawn_in(window, async move |this, cx| {
            let answer = rx.await.unwrap_or(Answer::Lost).read::<DictationToken>();
            let _ = this.update(cx, |this, _| {
                this.dictation.tokens.finish_prefetch();
                if let Answer::Said(token) = answer
                    && this.linked
                {
                    this.dictation.tokens.store(token, current_unix_ms());
                }
            });
        });
        self.dictation.tokens.begin_prefetch(task);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FALLBACK_TOKEN_TTL_MS, MAX_CLIENT_TOKEN_TTL_MS, TOKEN_REFRESH_MARGIN_MS, TokenCache,
    };
    use crate::dictation::DictationToken;

    fn sample_token(expires_at_ms: Option<u64>) -> DictationToken {
        DictationToken {
            access_token: "ya29.sample".to_owned(),
            project_id: "renoa-vertex".to_owned(),
            location: "eu".to_owned(),
            model: "gemini-transcribe-live-1".to_owned(),
            ws_url: "wss://aiplatform.eu.rep.googleapis.com/ws/test".to_owned(),
            expires_at_ms,
        }
    }

    #[test]
    fn expired_explicit_timestamp_is_never_cached_as_fallback_ttl() {
        let mut cache = TokenCache::default();
        let now = 1_700_000_000_000;
        cache.store(sample_token(Some(now - 1_000)), now);
        assert!(cache.fresh(now).is_none());

        // Missing expires_at_ms (older Host) uses fallback TTL cleanly.
        cache.store(sample_token(None), now);
        assert!(cache.fresh(now).is_some());
        assert!(cache.fresh(now + FALLBACK_TOKEN_TTL_MS).is_none());

        // Far-future timestamps are clamped to MAX_CLIENT_TOKEN_TTL_MS.
        cache.store(sample_token(Some(now + 24 * 60 * 60 * 1000)), now);
        assert!(cache.fresh(now).is_some());
        assert!(
            cache
                .fresh(now + MAX_CLIENT_TOKEN_TTL_MS - TOKEN_REFRESH_MARGIN_MS)
                .is_none()
        );
    }
}
