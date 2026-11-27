//! the ids a version 6 page's blocks name, and the order the tablet writes blocks in

use super::v6::{Block, BlockBody, BlocksPage, CrdtId};
use std::collections::BTreeSet;

/// call `visit` on every id in the page's parsed blocks
pub(crate) fn visit_ids(page: &mut BlocksPage, visit: &mut impl FnMut(&mut CrdtId)) {
    for block in &mut page.blocks {
        visit_block_ids(&mut block.body, visit);
    }
}

/// call `$visit` on every id a block body names, through `&` or, given `mut`, `&mut`
macro_rules! visit_each {
    (item $parent:expr, $item:expr, $visit:expr $(, $mutability:tt)?) => {{
        let item = $item;
        $visit($parent);
        $visit(&$($mutability)? item.item_id);
        $visit(&$($mutability)? item.left_id);
        $visit(&$($mutability)? item.right_id);
    }};
    ($body:expr, $visit:expr $(, $mutability:tt)?) => {
        match $body {
            BlockBody::MigrationInfo(info) => $visit(&$($mutability)? info.migration_id),
            BlockBody::SceneTree(tree) => {
                $visit(&$($mutability)? tree.tree_id);
                $visit(&$($mutability)? tree.node_id);
                $visit(&$($mutability)? tree.parent_id);
            }
            BlockBody::TreeNode(node) => {
                $visit(&$($mutability)? node.node_id);
                $visit(&$($mutability)? node.label.timestamp);
                $visit(&$($mutability)? node.visible.timestamp);
                if let Some(anchor) = &$($mutability)? node.anchor {
                    $visit(&$($mutability)? anchor.id.timestamp);
                    $visit(&$($mutability)? anchor.id.value);
                    $visit(&$($mutability)? anchor.kind.timestamp);
                    $visit(&$($mutability)? anchor.threshold.timestamp);
                    $visit(&$($mutability)? anchor.origin_x.timestamp);
                }
            }
            BlockBody::Highlight(item) => visit_each!(item &$($mutability)? item.parent_id, &$($mutability)? item.item, $visit $(, $mutability)?),
            BlockBody::Group(item) => {
                visit_each!(item &$($mutability)? item.parent_id, &$($mutability)? item.item, $visit $(, $mutability)?);
                if let Some(node) = &$($mutability)? item.item.value {
                    $visit(node);
                }
            }
            BlockBody::Stroke(item) => {
                visit_each!(item &$($mutability)? item.parent_id, &$($mutability)? item.item, $visit $(, $mutability)?);
                if let Some(line) = &$($mutability)? item.item.value {
                    for id in [&$($mutability)? line.timestamp_id, &$($mutability)? line.move_id]
                        .into_iter()
                        .flatten()
                    {
                        $visit(id);
                    }
                }
            }
            BlockBody::Text(item) | BlockBody::Tombstone(item) => {
                visit_each!(item &$($mutability)? item.parent_id, &$($mutability)? item.item, $visit $(, $mutability)?);
            }
            BlockBody::RootText(text) => {
                $visit(&$($mutability)? text.block_id);
                for item in &$($mutability)? text.items {
                    $visit(&$($mutability)? item.item_id);
                    $visit(&$($mutability)? item.left_id);
                    $visit(&$($mutability)? item.right_id);
                }
                for style in &$($mutability)? text.styles {
                    $visit(&$($mutability)? style.char_id);
                    $visit(&$($mutability)? style.style.timestamp);
                }
                if let Some(stamped) = &$($mutability)? text.stamped_width {
                    $visit(&$($mutability)? stamped.timestamp);
                }
            }
            BlockBody::SceneInfo(info) => {
                $visit(&$($mutability)? info.current_layer.timestamp);
                $visit(&$($mutability)? info.current_layer.value);
                for register in [
                    &$($mutability)? info.background_visible,
                    &$($mutability)? info.root_document_visible,
                ]
                .into_iter()
                .flatten()
                {
                    $visit(&$($mutability)? register.timestamp);
                }
                if let Some(rectangle) = &$($mutability)? info.unidentified_rectangle {
                    $visit(&$($mutability)? rectangle.timestamp);
                }
                if let Some(size) = &$($mutability)? info.stamped_paper_size {
                    $visit(&$($mutability)? size.timestamp);
                }
                if let Some(setting) = &$($mutability)? info.text_width_setting {
                    $visit(&$($mutability)? setting.timestamp);
                }
            }
            BlockBody::AuthorIds(_) | BlockBody::PageInfo(_) | BlockBody::Unparsed(_) => {}
        }
    };
}

/// call `visit` on every id a block body names, to change it
pub(crate) fn visit_block_ids(body: &mut BlockBody, visit: &mut impl FnMut(&mut CrdtId)) {
    visit_each!(body, visit, mut);
}

/// call `visit` on every id a block body names, without changing it
pub(crate) fn visit_block_ids_shared(body: &BlockBody, visit: &mut impl FnMut(&CrdtId)) {
    visit_each!(body, visit);
}

/// whether the page holds a block or an item value kept as bytes
pub(crate) fn holds_unread_ids(page: &BlocksPage) -> bool {
    page.blocks.iter().any(|block| match &block.body {
        BlockBody::Unparsed(_) => true,
        BlockBody::Text(item) | BlockBody::Tombstone(item) => item.item.value.is_some(),
        _ => false,
    })
}

/// every author slot the page uses, in its ids or its author table
pub(crate) fn used_slots(page: &BlocksPage) -> BTreeSet<u16> {
    let mut slots = BTreeSet::new();
    for block in &page.blocks {
        visit_block_ids_shared(&block.body, &mut |id| {
            slots.insert(u16::from(id.author));
        });
        if let BlockBody::AuthorIds(rows) = &block.body {
            slots.extend(rows.iter().map(|row| row.author));
        }
    }
    slots
}

/// the sort key that puts a block where the tablet writes it
// the order on multi-layer and typed-text pages follows rmscene, unconfirmed against the tablet
pub(crate) const fn canonical_rank(body: &BlockBody) -> BlockRank {
    let unkeyed = CrdtId::END;
    match body {
        BlockBody::AuthorIds(_) => (0, unkeyed, unkeyed),
        BlockBody::MigrationInfo(_) => (1, unkeyed, unkeyed),
        BlockBody::PageInfo(_) => (2, unkeyed, unkeyed),
        BlockBody::SceneInfo(_) => (3, unkeyed, unkeyed),
        BlockBody::SceneTree(tree) => (4, tree.tree_id, unkeyed),
        BlockBody::RootText(_) => (5, unkeyed, unkeyed),
        BlockBody::TreeNode(node) => (6, node.node_id, unkeyed),
        BlockBody::Highlight(item) => item_rank(item.parent_id, item.item.item_id),
        BlockBody::Group(item) => item_rank(item.parent_id, item.item.item_id),
        BlockBody::Stroke(item) => item_rank(item.parent_id, item.item.item_id),
        BlockBody::Text(item) | BlockBody::Tombstone(item) => {
            item_rank(item.parent_id, item.item.item_id)
        }
        BlockBody::Unparsed(_) => (8, unkeyed, unkeyed),
    }
}

/// the sort key of an item block of a node
pub(crate) const fn item_rank(parent: CrdtId, item: CrdtId) -> BlockRank {
    (7, parent, item)
}

/// where a block sorts among a page's blocks: its class, then up to two ids in write order
pub(crate) type BlockRank = (u8, CrdtId, CrdtId);

/// sort blocks into the tablet's order
pub(crate) fn sort_blocks(blocks: &mut [Block]) {
    blocks.sort_by_key(|block| canonical_rank(&block.body));
}
