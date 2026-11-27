//! a test stroke drawn under the client's own author id

use crate::Outcome;
use crate::account::{Api, find, page_ids, resolve_page};
use rmapi::ClientFiles as _;
use rmapi::files::page::blocks::{BlocksPage, Stroke};
use rmapi::files::page::blocks::{PackedPoint, Points};
use rmapi::files::page::{At, Color, DeviceModel, Pen};

fn zigzag(like: Option<&PackedPoint>) -> Vec<PackedPoint> {
    let template = like.copied().unwrap_or(PackedPoint {
        x: 0.0,
        y: 0.0,
        speed: 8,
        width: 8,
        direction: 0,
        pressure: 200,
    });
    (0u16..=60)
        .map(|step| {
            let along = f32::from(step);
            let up = if step % 10 < 5 {
                f32::from(step % 10)
            } else {
                f32::from(10u16.saturating_sub(step % 10))
            };
            #[expect(
                clippy::suboptimal_flops,
                reason = "written as the formula reads; nothing here is hot"
            )]
            PackedPoint {
                x: -300.0 + along * 10.0,
                y: 120.0 + up * 12.0,
                ..template
            }
        })
        .collect()
}

/// the tablet whose new page a page with no ink starts as
fn new_page_model(number: Option<&str>) -> Result<DeviceModel, String> {
    let numbers = DeviceModel::ALL.map(DeviceModel::model_number).join(", ");
    let number = number.ok_or_else(|| {
        format!("the page has no ink yet; name its tablet with --model, one of {numbers}")
    })?;
    DeviceModel::from_model_number(number)
        .ok_or_else(|| format!("no tablet has the model number {number}; use one of {numbers}"))
}

fn zigzag_line(like: Option<&PackedPoint>) -> Stroke {
    let mut stroke = Stroke::new(Pen::Fineliner2, Color::Red, Points::Packed(zigzag(like)));
    stroke.thickness_scale = 2.0;
    stroke
}

#[expect(
    clippy::use_debug,
    reason = "the debug name is the word a reader of the command line wants"
)]
pub(crate) async fn add_stroke(
    api: &Api,
    name_or_id: &str,
    page: Option<&str>,
    model: Option<&str>,
) -> Outcome {
    let item = find(api, name_or_id).await?;
    let pages = page_ids(api, &item).await?;
    let page = if let Some(given) = page {
        resolve_page(&pages, given)?
    } else {
        let metadata = api.metadata(item).await?;
        let position = metadata
            .last_opened_page()
            .and_then(|position| usize::try_from(position).ok())
            .unwrap_or(0);
        pages
            .get(position)
            .copied()
            .ok_or_else(|| format!("the document has no page {}", position.saturating_add(1)))?
    };
    let position = pages
        .iter()
        .position(|id| *id == page)
        .unwrap_or(0)
        .saturating_add(1);
    let existing = api.page(item, page).await?;
    let existing_ink = existing.is_some();
    let backup = format!("rmapi-backup-{page}.rm");
    let mut page_held = match existing {
        Some(read) => {
            std::fs::write(&backup, read.to_bytes())?;
            read
        }
        None => api.blank_page(item, page, new_page_model(model)?)?,
    };

    let like = BlocksPage::read(&page_held.to_bytes())?
        .resolve()?
        .strokes()
        .find_map(|(_, line)| match &line.points {
            Points::Packed(points) => points.first().copied(),
            _ => None,
        });
    page_held
        .edit()?
        .drawing_layer()?
        .add_stroke_from(At::End, &zigzag_line(like.as_ref()))?;
    // a new stroke takes the counter past every one the page holds
    let stroke = BlocksPage::read(&page_held.to_bytes())?
        .resolve()?
        .strokes()
        .map(|(id, _)| id)
        .max_by_key(|id| id.counter)
        .ok_or("the page did not keep the stroke")?;
    api.put_page(item, page, &page_held).await?;
    let slot = stroke.author;
    println!("added stroke {stroke:?} as author slot {slot} to page {position} ({page})");
    if existing_ink {
        println!(
            "the old page is saved as {backup}; to undo: rmapi put-page {} {page} {backup}",
            item.id()
        );
    }
    Ok(())
}
