//! a view kept a buffer at a time, each stroke and highlight as the last buffer that held it said

use crate::files::page::{LayerId, Page, PageVersion, Shown};
use crate::views::page::{HighlightView, StepView, StrokeView, decode, encode};
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub(super) struct Viewer {
    seen: Option<PageVersion>,
    nodes: BTreeMap<LayerId, Vec<Shown>>,
    strokes: BTreeMap<u64, StrokeView>,
    highlights: BTreeMap<u64, HighlightView>,
}

impl Viewer {
    pub(super) fn update(&mut self, page: &Page) {
        let view = decode(&encode(page, self.seen)).unwrap();
        if view.reset {
            *self = Self::default();
        }
        self.seen = Some(view.version);
        for stroke in view.strokes {
            self.strokes.insert(stroke.slot.to_raw(), stroke);
        }
        for highlight in view.highlights {
            self.highlights.insert(highlight.slot.to_raw(), highlight);
        }
        for step in view.steps.into_iter().flatten() {
            let (node, index, shown) = match step {
                StepView::NodeAdd {
                    parent,
                    index,
                    node,
                } => (parent, index, Shown::Node(node)),
                StepView::StrokeAdd { node, index, slot } => (node, index, Shown::Stroke(slot)),
                StepView::HighlightAdd { node, index, slot } => {
                    (node, index, Shown::Highlight(slot))
                }
                StepView::ItemRemove { node, index } => {
                    self.nodes.entry(node).or_default().remove(index);
                    continue;
                }
                StepView::NodeReset { node, items } => {
                    self.nodes.insert(node, items);
                    continue;
                }
                _ => continue,
            };
            self.nodes.entry(node).or_default().insert(index, shown);
        }
    }

    /// everything shown, each stroke and highlight with where it is
    pub(super) fn shown(&self) -> Vec<String> {
        self.nodes
            .iter()
            .filter(|(_, items)| !items.is_empty())
            .map(|(node, items)| {
                let items: Vec<String> = items
                    .iter()
                    .map(|item| match item {
                        Shown::Stroke(slot) => format!("{:?}", self.strokes[&slot.to_raw()]),
                        Shown::Highlight(slot) => {
                            format!("{:?}", self.highlights[&slot.to_raw()])
                        }
                        other => format!("{other:?}"),
                    })
                    .collect();
                format!("{node}: {items:?}")
            })
            .collect()
    }
}
