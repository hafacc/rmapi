//! a page's ink as an svg the size of the page

use crate::Outcome;
use crate::account::{Api, find, page_ids, resolve_page};
use rmapi::ClientFiles as _;
use rmapi::files::Orientation;
use rmapi::files::page::Over;
use std::fmt::Write as _;
use std::path::Path;

pub(crate) async fn render(api: &Api, name_or_id: &str, page: &str, file: &Path) -> Outcome {
    let item = find(api, name_or_id).await?;
    let page = resolve_page(&page_ids(api, &item).await?, page)?;
    let read = api
        .page(item, page)
        .await?
        .ok_or_else(|| format!("page {page} has no ink"))?;
    let size = read.size(&Orientation::Portrait);
    let frame = read
        .frame(&Orientation::Portrait, Over::Notebook)
        .ok_or("a notebook page always has a frame")?;
    let (width, height) = (size.width(), size.page_height());
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width} {height}\" \
         width=\"{width}\" height=\"{height}\">\n\
         <rect width=\"100%\" height=\"100%\" fill=\"white\" stroke=\"#ccc\"/>\n"
    );
    let mut drawn = 0usize;
    for stroke in read.layers().flat_map(|layer| layer.strokes()) {
        if stroke
            .stroke()
            .pen
            .tool()
            .is_some_and(rmapi::files::page::Tool::is_eraser)
        {
            continue;
        }
        let mut points = Vec::with_capacity(stroke.points().len());
        let mut widths = 0.0f32;
        for point in stroke.points() {
            let (x, y) = frame.point(point.x, point.y);
            points.push(format!("{x:.1},{y:.1}"));
            widths += frame.width(point.width);
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "a stroke's point count, far below 2^24"
        )]
        let mean = widths / points.len().max(1) as f32;
        writeln!(
            svg,
            "<polyline fill=\"none\" stroke=\"#{:06x}\" stroke-width=\"{:.1}\" \
             stroke-linecap=\"round\" stroke-linejoin=\"round\" points=\"{}\"/>",
            stroke.stroke().color.display_rgb(),
            mean.max(1.0),
            points.join(" ")
        )?;
        drawn = drawn.saturating_add(1);
    }
    svg.push_str("</svg>\n");
    std::fs::write(file, svg)?;
    println!(
        "drew {drawn} strokes on a {width} x {height} page into {}",
        file.display()
    );
    Ok(())
}
