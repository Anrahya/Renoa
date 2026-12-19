use renoa_agent::{Message, TokenUsage};
use renoa_kernel::SemanticEvent;
use serde::Deserialize as _;

use crate::format::{CONTEXT_CHECKPOINT_EVENT_KIND, MESSAGE_EVENT_KIND, context_checkpoint_usage};

/// Adds two token usage totals with overflow protection.
pub(crate) fn add_usage(left: TokenUsage, right: TokenUsage) -> Option<TokenUsage> {
    Some(TokenUsage {
        input: left.input.checked_add(right.input)?,
        output: left.output.checked_add(right.output)?,
        cache_read: left.cache_read.checked_add(right.cache_read)?,
        cache_write: left.cache_write.checked_add(right.cache_write)?,
    })
}

/// Totals token usage recorded in durable semantic events: assistant messages
/// and activated context checkpoints (including their prior compaction retry
/// attempts). Missing provider accounting on any assistant message or activated
/// checkpoint, malformed event payloads, or arithmetic overflow make the total
/// unknown (`None`).
#[must_use]
pub fn recorded_token_usage(events: &[SemanticEvent]) -> Option<TokenUsage> {
    let mut total = TokenUsage::default();
    let mut observed = false;
    for event in events {
        let usage = if event.kind == MESSAGE_EVENT_KIND {
            let message = Message::deserialize(&event.payload).ok()?;
            match message {
                Message::Assistant { usage, .. } => usage?,
                Message::User { .. } | Message::Tool { .. } => continue,
            }
        } else if event.kind == CONTEXT_CHECKPOINT_EVENT_KIND {
            context_checkpoint_usage(&event.payload).ok()??
        } else {
            continue;
        };
        observed = true;
        total = add_usage(total, usage)?;
    }
    observed.then_some(total)
}
