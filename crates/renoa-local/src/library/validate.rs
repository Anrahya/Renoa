//! Validation and normalization for Renoa Library boards and blocks.

use std::collections::HashSet;

use super::{
    chart,
    schema::{
        Block, ChecklistItem, LedgerEntry, LibraryError, MAX_BLOCKS, MAX_BLOCKS_BYTES,
        MAX_ITEMS_PER_BLOCK, MAX_SUBTITLE_CHARS, MAX_TABLE_COLS, MAX_TABLE_ROWS, MAX_TITLE_CHARS,
    },
};

pub fn validate_slug(raw: &str) -> Result<String, LibraryError> {
    let slug = raw.trim();
    if slug.is_empty() || slug.len() > 63 {
        return Err(LibraryError::Invalid(
            "slug must be 1 to 63 lowercase letters, digits, or hyphens".to_owned(),
        ));
    }
    let bytes = slug.as_bytes();
    let valid_edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let valid_body = |b: u8| valid_edge(b) || b == b'-';
    if !valid_edge(bytes[0])
        || !valid_edge(bytes[bytes.len() - 1])
        || !bytes.iter().all(|&b| valid_body(b))
    {
        return Err(LibraryError::Invalid(
            "slug must use lowercase letters, digits, or hyphens and start and end with a letter or digit".to_owned(),
        ));
    }
    Ok(slug.to_owned())
}

pub fn validate_title(raw: &str) -> Result<String, LibraryError> {
    require_text(raw, MAX_TITLE_CHARS, "title")
}

pub fn validate_subtitle(raw: Option<&str>) -> Result<String, LibraryError> {
    let sub = raw.unwrap_or("").trim();
    if sub.chars().count() > MAX_SUBTITLE_CHARS {
        return Err(LibraryError::Invalid(format!(
            "subtitle must be at most {MAX_SUBTITLE_CHARS} characters"
        )));
    }
    Ok(sub.to_owned())
}

pub(crate) fn validate_and_normalize_blocks(blocks: &mut [Block]) -> Result<String, LibraryError> {
    if blocks.len() > MAX_BLOCKS {
        return Err(LibraryError::Invalid(format!(
            "a board holds at most {MAX_BLOCKS} blocks"
        )));
    }
    let mut seen_ids = reserve_explicit_ids(blocks.iter().map(Block::id))?;
    for (idx, block) in blocks.iter_mut().enumerate() {
        let normalized = assign_id(
            block.id(),
            block.title_hint().unwrap_or(block.kind_name()),
            idx,
            &mut seen_ids,
        )?;
        block.set_id(normalized);
        validate_block(block)?;
    }
    let encoded =
        serde_json::to_string(blocks).map_err(|e| LibraryError::Invalid(e.to_string()))?;
    if encoded.len() > MAX_BLOCKS_BYTES {
        return Err(LibraryError::Invalid(format!(
            "board content exceeds the {MAX_BLOCKS_BYTES}-byte limit"
        )));
    }
    Ok(encoded)
}

fn validate_block(block: &mut Block) -> Result<(), LibraryError> {
    match block {
        Block::Checklist {
            title,
            currency,
            items,
            ..
        } => {
            normalize_opt_text(title, 120, "block title")?;
            normalize_opt_text(currency, 8, "currency")?;
            if items.len() > MAX_ITEMS_PER_BLOCK {
                return Err(LibraryError::Invalid(format!(
                    "checklist holds at most {MAX_ITEMS_PER_BLOCK} items"
                )));
            }
            let mut seen = reserve_explicit_ids(items.iter().map(|i| i.id.as_str()))?;
            for (idx, item) in items.iter_mut().enumerate() {
                validate_checklist_item_inner(item, idx, &mut seen, true)?;
            }
        }
        Block::Entries { title, items, .. } => {
            normalize_opt_text(title, 120, "block title")?;
            if items.len() > MAX_ITEMS_PER_BLOCK {
                return Err(LibraryError::Invalid(format!(
                    "entries block holds at most {MAX_ITEMS_PER_BLOCK} items"
                )));
            }
            let mut seen = reserve_explicit_ids(items.iter().map(|e| e.id.as_str()))?;
            for (idx, entry) in items.iter_mut().enumerate() {
                validate_ledger_entry_inner(entry, idx, &mut seen, true)?;
            }
        }
        Block::Metrics { title, items, .. } => {
            normalize_opt_text(title, 120, "block title")?;
            if items.is_empty() || items.len() > 16 {
                return Err(LibraryError::Invalid(
                    "metrics block requires 1 to 16 items".to_owned(),
                ));
            }
            for item in items {
                item.label = require_text(&item.label, 80, "metric label")?;
                item.value = require_text(&item.value, 80, "metric value")?;
                normalize_opt_text(&mut item.note, 120, "metric note")?;
            }
        }
        Block::Table {
            title,
            columns,
            rows,
            ..
        } => {
            normalize_opt_text(title, 120, "block title")?;
            if columns.is_empty() || columns.len() > MAX_TABLE_COLS {
                return Err(LibraryError::Invalid(format!(
                    "table requires 1 to {MAX_TABLE_COLS} columns"
                )));
            }
            if rows.len() > MAX_TABLE_ROWS {
                return Err(LibraryError::Invalid(format!(
                    "table holds at most {MAX_TABLE_ROWS} rows"
                )));
            }
            for col in columns.iter_mut() {
                *col = require_text(col, 80, "column header")?;
            }
            for row in rows.iter_mut() {
                if row.len() != columns.len() {
                    return Err(LibraryError::Invalid(
                        "every table row must match the column count".to_owned(),
                    ));
                }
                for cell in row.iter_mut() {
                    let trimmed = cell.trim();
                    if trimmed.chars().count() > 240 {
                        return Err(LibraryError::Invalid(
                            "table cell exceeds 240 characters".to_owned(),
                        ));
                    }
                    *cell = trimmed.to_owned();
                }
            }
        }
        Block::Chart {
            title,
            chart_type,
            x,
            series,
            items,
            candles,
            ..
        } => {
            normalize_opt_text(title, 120, "block title")?;
            chart::validate_chart(*chart_type, x, series, items, candles)?;
        }
        Block::Markdown { title, body, .. } => {
            normalize_opt_text(title, 120, "block title")?;
            *body = require_text(body, 32_768, "markdown body")?;
        }
    }
    Ok(())
}

pub(crate) fn validate_checklist_item(
    item: &mut ChecklistItem,
    fallback_index: usize,
    seen: &mut HashSet<String>,
) -> Result<(), LibraryError> {
    validate_checklist_item_inner(item, fallback_index, seen, false)
}

fn validate_checklist_item_inner(
    item: &mut ChecklistItem,
    fallback_index: usize,
    seen: &mut HashSet<String>,
    explicit_prereserved: bool,
) -> Result<(), LibraryError> {
    item.label = require_text(&item.label, 240, "checklist item label")?;
    normalize_opt_text(&mut item.meta, 160, "checklist item meta")?;
    if let Some(amount) = item.amount
        && !amount.is_finite()
    {
        return Err(LibraryError::Invalid(
            "checklist item amount must be a finite number".to_owned(),
        ));
    }
    item.id = if explicit_prereserved {
        assign_id(&item.id, &item.label, fallback_index, seen)?
    } else {
        let id = normalize_id(&item.id, &item.label, fallback_index, seen)?;
        seen.insert(id.clone());
        id
    };
    Ok(())
}

pub(crate) fn validate_ledger_entry(
    entry: &mut LedgerEntry,
    fallback_index: usize,
    seen: &mut HashSet<String>,
) -> Result<(), LibraryError> {
    validate_ledger_entry_inner(entry, fallback_index, seen, false)
}

fn validate_ledger_entry_inner(
    entry: &mut LedgerEntry,
    fallback_index: usize,
    seen: &mut HashSet<String>,
    explicit_prereserved: bool,
) -> Result<(), LibraryError> {
    entry.title = require_text(&entry.title, 200, "entry title")?;
    normalize_opt_text(&mut entry.subtitle, 200, "entry subtitle")?;
    normalize_opt_text(&mut entry.status_label, 40, "entry status_label")?;
    normalize_opt_text(&mut entry.body, 8192, "entry body")?;
    normalize_opt_text(&mut entry.date, 32, "entry date")?;
    if entry.fields.len() > 24 {
        return Err(LibraryError::Invalid(
            "entry holds at most 24 fields".to_owned(),
        ));
    }
    for field in &mut entry.fields {
        field.label = require_text(&field.label, 80, "field label")?;
        field.value = require_text(&field.value, 240, "field value")?;
    }
    entry.id = if explicit_prereserved {
        assign_id(&entry.id, &entry.title, fallback_index, seen)?
    } else {
        let id = normalize_id(&entry.id, &entry.title, fallback_index, seen)?;
        seen.insert(id.clone());
        id
    };
    Ok(())
}

fn reserve_explicit_ids<'a>(
    ids: impl Iterator<Item = &'a str>,
) -> Result<HashSet<String>, LibraryError> {
    let mut seen = HashSet::new();
    for raw in ids {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.len() > 64 {
            return Err(LibraryError::Invalid(
                "item/block id must be at most 64 bytes".to_owned(),
            ));
        }
        if !seen.insert(trimmed.to_owned()) {
            return Err(LibraryError::Invalid(format!("duplicate id `{trimmed}`")));
        }
    }
    Ok(seen)
}

fn assign_id(
    explicit: &str,
    hint: &str,
    index: usize,
    seen: &mut HashSet<String>,
) -> Result<String, LibraryError> {
    let trimmed = explicit.trim();
    if !trimmed.is_empty() {
        return Ok(trimmed.to_owned());
    }
    let id = normalize_id("", hint, index, seen)?;
    seen.insert(id.clone());
    Ok(id)
}

pub(crate) fn require_text(
    raw: &str,
    max_chars: usize,
    field: &str,
) -> Result<String, LibraryError> {
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > max_chars {
        return Err(LibraryError::Invalid(format!(
            "{field} must be 1 to {max_chars} characters"
        )));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn normalize_opt_text(
    value: &mut Option<String>,
    max_chars: usize,
    field: &str,
) -> Result<(), LibraryError> {
    if let Some(raw) = value.as_deref() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            *value = None;
        } else if trimmed.chars().count() > max_chars {
            return Err(LibraryError::Invalid(format!(
                "{field} must be at most {max_chars} characters"
            )));
        } else {
            *value = Some(trimmed.to_owned());
        }
    }
    Ok(())
}

pub(crate) fn normalize_id(
    explicit: &str,
    hint: &str,
    index: usize,
    seen: &HashSet<String>,
) -> Result<String, LibraryError> {
    let trimmed = explicit.trim();
    if !trimmed.is_empty() {
        if trimmed.len() > 64 {
            return Err(LibraryError::Invalid(
                "item/block id must be at most 64 bytes".to_owned(),
            ));
        }
        if seen.contains(trimmed) {
            return Err(LibraryError::Invalid(format!("duplicate id `{trimmed}`")));
        }
        return Ok(trimmed.to_owned());
    }
    let mut base = String::new();
    let mut prev_dash = false;
    for ch in hint.chars() {
        if ch.is_ascii_alphanumeric() {
            base.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !base.is_empty() && !prev_dash {
            base.push('-');
            prev_dash = true;
        }
        if base.len() >= 32 {
            break;
        }
    }
    while base.ends_with('-') {
        base.pop();
    }
    if base.is_empty() {
        base = format!("item-{}", index + 1);
    }
    if !seen.contains(&base) {
        return Ok(base);
    }
    for n in 2..=1000 {
        let candidate = format!("{base}-{n}");
        if !seen.contains(&candidate) {
            return Ok(candidate);
        }
    }
    Err(LibraryError::Invalid(
        "could not allocate unique id".to_owned(),
    ))
}
