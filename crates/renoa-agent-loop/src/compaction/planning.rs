use std::collections::HashMap;

use renoa_agent::{AssistantContent, Message, ModelRequest, ToolResult, ToolSpec};

use super::{
    CompactionCheckpoint, CompactionLimits, CompactionPlan, CompactionPlanningError, ContextSizer,
    byte_budget::request_visible_json_bytes, format::SummaryFormatter,
};
use crate::{ContextEntry, ContextInput, ContextProjector};

#[derive(Clone, Copy)]
pub(super) struct PlanRequest<'a> {
    pub(super) checkpoint: Option<CompactionCheckpoint<'a>>,
    pub(super) system_prompt: &'a str,
    pub(super) tools: &'a [ToolSpec],
    pub(super) sizer: &'a dyn ContextSizer,
    pub(super) projector: Option<&'a dyn ContextProjector>,
    pub(super) exclude_trailing_tool_group: bool,
}

pub(super) fn select_plan(
    context: &ContextInput,
    limits: CompactionLimits,
    request: PlanRequest<'_>,
) -> Result<Option<CompactionPlan>, CompactionPlanningError> {
    let PlanRequest {
        checkpoint,
        system_prompt,
        tools,
        sizer,
        projector,
        exclude_trailing_tool_group,
    } = request;
    let all_entries = context.entries().collect::<Vec<_>>();
    let anchor = active_user_anchor(&all_entries, context.active_operation_id())?;
    let entries = entries_after_checkpoint(&all_entries, checkpoint)?;
    let mut cuts = safe_cut_indices(entries, context.active_operation_id())?;
    if exclude_trailing_tool_group
        && entries
            .last()
            .is_some_and(|last| matches!(last.message(), Message::Tool { .. }))
    {
        cuts.retain(|&index| index + 1 < entries.len());
    }
    let byte_budget = limits.request_byte_budget();
    let mut formatter = SummaryFormatter::new(
        checkpoint.map(CompactionCheckpoint::summary),
        entries,
        limits.max_summary_tokens(),
    );
    let Some((last_fitting, last_request)) = last_fitting_summary(
        &mut formatter,
        &cuts,
        limits.dispatch_limit_tokens().get(),
        byte_budget.map(|budget| budget.dispatch_limit_bytes().get()),
        sizer,
    )?
    else {
        return Ok(None);
    };
    let sizing = TailSizing {
        budget_tokens: limits.tail_budget_tokens().get(),
        budget_bytes: byte_budget.map(|budget| budget.tail_budget_bytes().get()),
        request_shape: TailRequestShape {
            system_prompt,
            tools,
        },
        sizer,
        projector,
    };
    let selected = first_tail_within_budget(entries, anchor, &cuts, last_fitting, sizing)?
        .unwrap_or(last_fitting);
    let summary_request = if selected == last_fitting {
        last_request
    } else {
        formatter.request_through(cuts[selected])?
    };
    CompactionPlan::new(summary_request, entries[cuts[selected]].sequence()).map(Some)
}

pub(super) fn select_explicit_plan(
    context: &ContextInput,
    checkpoint: Option<CompactionCheckpoint<'_>>,
    limits: CompactionLimits,
    sizer: &dyn ContextSizer,
) -> Result<Option<CompactionPlan>, CompactionPlanningError> {
    let all_entries = context.entries().collect::<Vec<_>>();
    require_no_active_messages(&all_entries, context.active_operation_id())?;
    let entries = entries_after_checkpoint(&all_entries, checkpoint)?;
    let cuts = safe_cut_indices(entries, context.active_operation_id())?;
    let byte_budget = limits.request_byte_budget();
    let mut formatter = SummaryFormatter::new(
        checkpoint.map(CompactionCheckpoint::summary),
        entries,
        limits.max_summary_tokens(),
    );
    let Some((selected, summary_request)) = last_fitting_summary(
        &mut formatter,
        &cuts,
        limits.dispatch_limit_tokens().get(),
        byte_budget.map(|budget| budget.dispatch_limit_bytes().get()),
        sizer,
    )?
    else {
        return Ok(None);
    };
    CompactionPlan::new(summary_request, entries[cuts[selected]].sequence()).map(Some)
}

pub(super) fn safe_cut_sequences(
    context: &ContextInput,
) -> Result<Vec<u64>, CompactionPlanningError> {
    let all_entries = context.entries().collect::<Vec<_>>();
    active_user_anchor(&all_entries, context.active_operation_id())?;
    let entries = entries_after_checkpoint(&all_entries, context.active_checkpoint())?;
    let cuts = safe_cut_indices(entries, context.active_operation_id())?;
    Ok(cuts
        .into_iter()
        .map(|index| entries[index].sequence())
        .collect())
}

pub(super) fn validate_boundary(
    context: &ContextInput,
    covered_through_sequence: u64,
) -> Result<(), CompactionPlanningError> {
    let cuts = safe_cut_sequences(context)?;
    validate_cut_membership(&cuts, covered_through_sequence)
}

pub(super) fn validate_cut_membership(
    cuts: &[u64],
    covered_through_sequence: u64,
) -> Result<(), CompactionPlanningError> {
    if cuts.contains(&covered_through_sequence) {
        Ok(())
    } else {
        Err(CompactionPlanningError::InvalidPlan(
            "covered boundary is not a safe transcript cut".to_owned(),
        ))
    }
}

pub(super) fn validate_explicit_boundary(
    context: &ContextInput,
    covered_through_sequence: u64,
) -> Result<(), CompactionPlanningError> {
    let all_entries = context.entries().collect::<Vec<_>>();
    require_no_active_messages(&all_entries, context.active_operation_id())?;
    let entries = entries_after_checkpoint(&all_entries, context.active_checkpoint())?;
    let cuts = safe_cut_indices(entries, context.active_operation_id())?;
    if cuts
        .iter()
        .any(|index| entries[*index].sequence() == covered_through_sequence)
    {
        Ok(())
    } else {
        Err(CompactionPlanningError::InvalidPlan(
            "covered boundary is not a safe completed-operation cut".to_owned(),
        ))
    }
}

fn require_no_active_messages(
    entries: &[ContextEntry<'_>],
    active_operation_id: renoa_kernel::OperationId,
) -> Result<(), CompactionPlanningError> {
    if entries
        .iter()
        .any(|entry| entry.operation_id() == active_operation_id)
    {
        return invalid_history("explicit compaction operation contains conversation messages");
    }
    Ok(())
}

fn active_user_anchor<'a>(
    entries: &'a [ContextEntry<'a>],
    active_operation_id: renoa_kernel::OperationId,
) -> Result<ContextEntry<'a>, CompactionPlanningError> {
    let anchor = entries
        .iter()
        .copied()
        .find(|entry| entry.operation_id() == active_operation_id)
        .ok_or(CompactionPlanningError::MissingActiveUser)?;
    if !matches!(anchor.message(), Message::User { .. }) {
        return Err(CompactionPlanningError::InvalidActiveUser);
    }
    Ok(anchor)
}

fn entries_after_checkpoint<'a>(
    entries: &'a [ContextEntry<'a>],
    checkpoint: Option<CompactionCheckpoint<'_>>,
) -> Result<&'a [ContextEntry<'a>], CompactionPlanningError> {
    let Some(checkpoint) = checkpoint else {
        return Ok(entries);
    };
    if checkpoint.summary().trim().is_empty() {
        return Err(CompactionPlanningError::InvalidCheckpoint(
            "summary is empty".to_owned(),
        ));
    }
    let boundary = entries
        .iter()
        .position(|entry| entry.sequence() == checkpoint.covered_through_sequence())
        .ok_or_else(|| {
            CompactionPlanningError::InvalidCheckpoint(
                "covered sequence is not a durable message".to_owned(),
            )
        })?;
    Ok(&entries[boundary + 1..])
}

fn last_fitting_summary(
    formatter: &mut SummaryFormatter<'_>,
    cuts: &[usize],
    dispatch_limit_tokens: u64,
    dispatch_limit_bytes: Option<u64>,
    sizer: &dyn ContextSizer,
) -> Result<Option<(usize, ModelRequest)>, CompactionPlanningError> {
    let mut first_unknown = 0;
    let mut first_oversized = cuts.len();
    let mut best = None;
    while first_unknown < first_oversized {
        let position = first_unknown + (first_oversized - first_unknown) / 2;
        let request = formatter.request_through(cuts[position])?;
        if request_fits(sizer, &request, dispatch_limit_tokens, dispatch_limit_bytes)? {
            best = Some((position, request));
            first_unknown = position + 1;
        } else {
            first_oversized = position;
        }
    }
    Ok(best)
}

fn first_tail_within_budget(
    entries: &[ContextEntry<'_>],
    anchor: ContextEntry<'_>,
    cuts: &[usize],
    last_fitting: usize,
    sizing: TailSizing<'_>,
) -> Result<Option<usize>, CompactionPlanningError> {
    let mut first_unknown = 0;
    let mut first_fitting = last_fitting + 1;
    let mut probe = ModelRequest {
        system_prompt: sizing.request_shape.system_prompt.to_owned(),
        messages: Vec::new(),
        tools: sizing.request_shape.tools.to_vec(),
    };
    while first_unknown < first_fitting {
        let position = first_unknown + (first_fitting - first_unknown) / 2;
        probe.messages = tail_messages(entries, anchor, cuts[position], sizing.projector)?;
        if request_fits(
            sizing.sizer,
            &probe,
            sizing.budget_tokens,
            sizing.budget_bytes,
        )? {
            first_fitting = position;
        } else {
            first_unknown = position + 1;
        }
    }
    Ok((first_fitting <= last_fitting).then_some(first_fitting))
}

fn request_fits(
    sizer: &dyn ContextSizer,
    request: &ModelRequest,
    max_tokens: u64,
    max_bytes: Option<u64>,
) -> Result<bool, CompactionPlanningError> {
    if sizer.estimate_input_tokens(request) > max_tokens {
        return Ok(false);
    }
    let Some(limit) = max_bytes else {
        return Ok(true);
    };
    let bytes =
        request_visible_json_bytes(request).map_err(CompactionPlanningError::RequestEncoding)?;
    Ok(bytes <= limit)
}

fn safe_cut_indices(
    entries: &[ContextEntry<'_>],
    active_operation_id: renoa_kernel::OperationId,
) -> Result<Vec<usize>, CompactionPlanningError> {
    let mut cuts = Vec::new();
    let mut operation = None;
    let mut pending = HashMap::<&str, &str>::new();
    for (index, entry) in entries.iter().enumerate() {
        if operation != Some(entry.operation_id()) {
            if !pending.is_empty() {
                return invalid_history(
                    "conversation changes operation inside an unresolved tool group",
                );
            }
            operation = Some(entry.operation_id());
        }
        let completed_tool_group = update_tool_group(entry.message(), &mut pending)?;
        let ends_operation = entries
            .get(index + 1)
            .is_none_or(|next| next.operation_id() != entry.operation_id());
        if ends_operation && !pending.is_empty() {
            return invalid_history("conversation operation ends with unresolved tool calls");
        }
        if (entry.operation_id() != active_operation_id && ends_operation)
            || (entry.operation_id() == active_operation_id && completed_tool_group)
        {
            cuts.push(index);
        }
    }
    Ok(cuts)
}

fn update_tool_group<'a>(
    message: &'a Message,
    pending: &mut HashMap<&'a str, &'a str>,
) -> Result<bool, CompactionPlanningError> {
    match message {
        Message::User { .. } => {
            if !pending.is_empty() {
                return invalid_history("user message appears inside an unresolved tool group");
            }
        }
        Message::Assistant { content, .. } => {
            if !pending.is_empty() {
                return invalid_history(
                    "assistant message appears before all tool results are present",
                );
            }
            for block in content {
                if let AssistantContent::ToolCall { call } = block
                    && pending
                        .insert(call.id.as_str(), call.name.as_str())
                        .is_some()
                {
                    return invalid_history("assistant tool-call identifiers are duplicated");
                }
            }
        }
        Message::Tool { result } => {
            let expected = pending
                .remove(result.call_id.as_str())
                .ok_or_else(|| invalid_history_error("tool result has no pending call"))?;
            if expected != result.name {
                return invalid_history("tool result name does not match its call");
            }
            return Ok(pending.is_empty());
        }
    }
    Ok(false)
}

fn tail_messages(
    entries: &[ContextEntry<'_>],
    anchor: ContextEntry<'_>,
    cut_index: usize,
    projector: Option<&dyn ContextProjector>,
) -> Result<Vec<Message>, CompactionPlanningError> {
    let covered = entries[cut_index].sequence();
    let tail_slice = &entries[cut_index + 1..];
    let include_anchor = anchor.sequence() <= covered;
    let capacity = tail_slice.len().saturating_add(usize::from(include_anchor));
    let mut messages = Vec::with_capacity(capacity);
    if let Some(projector) = projector {
        if include_anchor {
            messages.push(anchor.message().clone());
        }
        messages.extend(tail_slice.iter().map(|entry| entry.message().clone()));
        let projected = projector
            .project(messages)
            .map_err(CompactionPlanningError::Projection)?;
        Ok(crate::context::model_visible_messages(projected))
    } else {
        if include_anchor {
            messages.push(clone_model_visible(anchor.message()));
        }
        messages.extend(
            tail_slice
                .iter()
                .map(|entry| clone_model_visible(entry.message())),
        );
        Ok(messages)
    }
}

fn clone_model_visible(message: &Message) -> Message {
    match message {
        Message::Tool { result } if result.details.is_some() => Message::Tool {
            result: ToolResult {
                call_id: result.call_id.clone(),
                name: result.name.clone(),
                content: result.content.clone(),
                details: None,
                is_error: result.is_error,
                closing: result.closing.clone(),
            },
        },
        other => other.clone(),
    }
}

#[derive(Clone, Copy)]
struct TailRequestShape<'a> {
    system_prompt: &'a str,
    tools: &'a [ToolSpec],
}

#[derive(Clone, Copy)]
struct TailSizing<'a> {
    budget_tokens: u64,
    budget_bytes: Option<u64>,
    request_shape: TailRequestShape<'a>,
    sizer: &'a dyn ContextSizer,
    projector: Option<&'a dyn ContextProjector>,
}

fn invalid_history<T>(message: &str) -> Result<T, CompactionPlanningError> {
    Err(invalid_history_error(message))
}

fn invalid_history_error(message: &str) -> CompactionPlanningError {
    CompactionPlanningError::InvalidHistory(message.to_owned())
}
