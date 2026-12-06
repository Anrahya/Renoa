//! In-memory patch application for Renoa Library boards.

use std::collections::HashSet;

use super::{
    schema::{
        AddChecklistItem, Block, ChecklistItem, LedgerEntry, LibraryError, LibraryItem,
        LibraryPatch, UpsertLedgerEntry,
    },
    validate,
};

pub(super) fn apply_patch(item: &mut LibraryItem, patch: LibraryPatch) -> Result<(), LibraryError> {
    if let Some(title) = patch.title {
        item.title = validate::validate_title(&title)?;
    }
    if let Some(subtitle) = patch.subtitle {
        item.subtitle = validate::validate_subtitle(Some(&subtitle))?;
    }
    if let Some(kind) = patch.kind {
        item.kind = kind;
    }
    if let Some(archived) = patch.archived {
        item.archived = archived;
        if archived {
            item.pinned = false;
        }
    }
    if let Some(pinned) = patch.pinned {
        if pinned && item.archived {
            return Err(LibraryError::Invalid(
                "cannot pin an archived board; unarchive it first".to_owned(),
            ));
        }
        item.pinned = pinned;
    }
    if let Some(toggle) = patch.toggle_item {
        let items = find_checklist_mut(&mut item.blocks, &toggle.block_id)?;
        let target = items
            .iter_mut()
            .find(|i| i.id == toggle.item_id)
            .ok_or_else(|| {
                LibraryError::Invalid(format!("no checklist item `{}`", toggle.item_id))
            })?;
        target.checked = toggle.checked;
    }
    if let Some(add) = patch.add_item {
        upsert_checklist_item(&mut item.blocks, add)?;
    }
    if let Some(rem) = patch.remove_item {
        let items = find_checklist_mut(&mut item.blocks, &rem.block_id)?;
        let before = items.len();
        items.retain(|i| i.id != rem.item_id);
        if items.len() == before {
            return Err(LibraryError::Invalid(format!(
                "no checklist item `{}`",
                rem.item_id
            )));
        }
    }
    if let Some(block_id) = patch.clear_checked {
        let items = find_checklist_mut(&mut item.blocks, &block_id)?;
        items.retain(|i| !i.checked);
    }
    if let Some(upsert) = patch.upsert_entry {
        upsert_ledger_entry(&mut item.blocks, upsert)?;
    }
    if let Some(rem) = patch.remove_entry {
        let entries = find_entries_mut(&mut item.blocks, &rem.block_id)?;
        let before = entries.len();
        entries.retain(|e| e.id != rem.item_id);
        if entries.len() == before {
            return Err(LibraryError::Invalid(format!("no entry `{}`", rem.item_id)));
        }
    }
    Ok(())
}

fn find_checklist_mut<'a>(
    blocks: &'a mut [Block],
    block_id: &str,
) -> Result<&'a mut Vec<ChecklistItem>, LibraryError> {
    match blocks.iter_mut().find(|b| b.id() == block_id) {
        Some(Block::Checklist { items, .. }) => Ok(items),
        Some(_) => Err(LibraryError::Invalid(format!(
            "block `{block_id}` is not a checklist"
        ))),
        None => Err(LibraryError::Invalid(format!("no block `{block_id}`"))),
    }
}

fn find_entries_mut<'a>(
    blocks: &'a mut [Block],
    block_id: &str,
) -> Result<&'a mut Vec<LedgerEntry>, LibraryError> {
    match blocks.iter_mut().find(|b| b.id() == block_id) {
        Some(Block::Entries { items, .. }) => Ok(items),
        Some(_) => Err(LibraryError::Invalid(format!(
            "block `{block_id}` is not an entries block"
        ))),
        None => Err(LibraryError::Invalid(format!("no block `{block_id}`"))),
    }
}

fn upsert_checklist_item(
    blocks: &mut Vec<Block>,
    mut add: AddChecklistItem,
) -> Result<(), LibraryError> {
    let block_id = add.block_id.trim().to_owned();
    if block_id.is_empty() {
        return Err(LibraryError::Invalid(
            "block_id must not be empty".to_owned(),
        ));
    }
    let pos = blocks.iter().position(|b| b.id() == block_id);
    if let Some(idx) = pos {
        let Block::Checklist { items, .. } = &mut blocks[idx] else {
            return Err(LibraryError::Invalid(format!(
                "block `{block_id}` is not a checklist"
            )));
        };
        let explicit_id = add.item.id.trim().to_owned();
        if !explicit_id.is_empty()
            && let Some(existing) = items.iter_mut().find(|i| i.id == explicit_id)
        {
            let mut seen = HashSet::new();
            validate::validate_checklist_item(&mut add.item, 0, &mut seen)?;
            *existing = add.item;
            return Ok(());
        }
        let mut seen: HashSet<String> = items.iter().map(|i| i.id.clone()).collect();
        validate::validate_checklist_item(&mut add.item, items.len(), &mut seen)?;
        items.insert(0, add.item);
        return Ok(());
    }
    let mut seen = HashSet::new();
    validate::validate_checklist_item(&mut add.item, 0, &mut seen)?;
    blocks.push(Block::Checklist {
        id: block_id,
        title: add.block_title,
        currency: None,
        items: vec![add.item],
    });
    Ok(())
}

fn upsert_ledger_entry(
    blocks: &mut Vec<Block>,
    mut upsert: UpsertLedgerEntry,
) -> Result<(), LibraryError> {
    let block_id = upsert.block_id.trim().to_owned();
    if block_id.is_empty() {
        return Err(LibraryError::Invalid(
            "block_id must not be empty".to_owned(),
        ));
    }
    let pos = blocks.iter().position(|b| b.id() == block_id);
    if let Some(idx) = pos {
        let Block::Entries { items: entries, .. } = &mut blocks[idx] else {
            return Err(LibraryError::Invalid(format!(
                "block `{block_id}` is not an entries block"
            )));
        };
        let explicit_id = upsert.entry.id.trim().to_owned();
        if !explicit_id.is_empty()
            && let Some(existing) = entries.iter_mut().find(|e| e.id == explicit_id)
        {
            let mut seen = HashSet::new();
            validate::validate_ledger_entry(&mut upsert.entry, 0, &mut seen)?;
            *existing = upsert.entry;
            return Ok(());
        }
        let mut seen: HashSet<String> = entries.iter().map(|e| e.id.clone()).collect();
        validate::validate_ledger_entry(&mut upsert.entry, entries.len(), &mut seen)?;
        entries.insert(0, upsert.entry);
        return Ok(());
    }
    let mut seen = HashSet::new();
    validate::validate_ledger_entry(&mut upsert.entry, 0, &mut seen)?;
    blocks.push(Block::Entries {
        id: block_id,
        title: upsert.block_title,
        items: vec![upsert.entry],
    });
    Ok(())
}
