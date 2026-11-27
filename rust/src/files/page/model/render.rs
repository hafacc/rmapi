//! everything a page shows

use super::PageModel;
use crate::files::page::editable::{PageChange, Shown, TextSnapshot};
use crate::files::page::layer::LayerId;
use crate::files::page::v6::{CrdtId, IdKey};
use std::collections::{BTreeMap, BTreeSet};

/// a node as shown
#[derive(Debug)]
pub(crate) struct RenderNode {
    pub(crate) id: LayerId,
    pub(crate) label: Option<String>,
    pub(crate) visible: Option<bool>,
    pub(crate) items: Vec<Shown>,
}

/// everything a page shows
#[derive(Debug)]
pub(crate) struct Render {
    pub(crate) nodes: BTreeMap<IdKey, RenderNode>,
    pub(crate) text: Option<TextSnapshot>,
    pub(crate) scene: PageChange,
}

impl Render {
    /// the changes that show this from an empty page
    pub(crate) fn reset(self) -> Vec<PageChange> {
        let mut changes = Vec::with_capacity(self.nodes.len().saturating_mul(2).saturating_add(2));
        changes.push(self.scene);
        for shown in self.nodes.into_values() {
            changes.push(PageChange::NodeSet {
                node: shown.id,
                label: shown.label,
                visible: shown.visible,
            });
            changes.push(PageChange::NodeReset {
                node: shown.id,
                items: shown.items,
            });
        }
        changes.push(PageChange::TextReset { text: self.text });
        changes
    }
}

impl PageModel {
    /// what the page shows
    pub(crate) fn render(&self) -> Render {
        let mut nodes = BTreeMap::new();
        let mut pending = vec![CrdtId::ROOT];
        let mut seen = BTreeSet::new();
        while let Some(node) = pending.pop() {
            if !seen.insert(node.key()) {
                continue;
            }
            let items = self.item_refs(node);
            pending.extend(items.iter().filter_map(|item| match item {
                Shown::Node(child) => self.node_of(*child),
                _ => None,
            }));
            let (label, visible) = self.node_registers(node);
            nodes.insert(
                node.key(),
                RenderNode {
                    id: self.layer_id(node),
                    label: label.map(str::to_owned),
                    visible,
                    items,
                },
            );
        }
        Render {
            nodes,
            text: self.text_snapshot(),
            scene: self.scene_change(),
        }
    }
}
