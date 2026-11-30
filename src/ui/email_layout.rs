use crate::ui::theme::Palette;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use mime_reader::{EmailLayout, EmailLayoutKind, EmailLength, SafeBlock, TextAlign};

pub(super) fn resolve_length(length: EmailLength, available: f32) -> f32 {
    match length {
        EmailLength::Pixels(value) => value,
        EmailLength::Fraction(value) => available * value,
    }
}

pub(super) fn image_size(
    width: Option<EmailLength>,
    height: Option<EmailLength>,
    max_width: Option<EmailLength>,
    intrinsic: (u32, u32),
    available: f32,
) -> (f32, f32) {
    let natural_width = intrinsic.0.max(1) as f32;
    let natural_height = intrinsic.1.max(1) as f32;
    let ratio = natural_width / natural_height;
    let width = width.map(|value| resolve_length(value, available));
    // Percentage heights have no definite containing height in the reading pane.
    let height = height.and_then(|value| match value {
        EmailLength::Pixels(value) => Some(value),
        EmailLength::Fraction(_) => None,
    });
    let preferred_width = width
        .or_else(|| height.map(|value| value * ratio))
        .unwrap_or(natural_width);
    let preferred_height = height.unwrap_or(preferred_width / ratio);
    let limit = max_width.map_or(available, |value| {
        resolve_length(value, available).min(available)
    });
    if preferred_width <= limit {
        (preferred_width, preferred_height)
    } else {
        (limit, preferred_height * limit / preferred_width)
    }
}

pub(super) fn render_document(
    blocks: &[SafeBlock],
    width: f32,
    palette: Palette,
    mut render_leaf: impl FnMut(usize, &SafeBlock, f32) -> AnyElement,
) -> Div {
    let mut order = 0;
    vertical().gap(px(10.0)).children(
        blocks
            .iter()
            .map(|block| render_block(block, width, palette, &mut order, &mut render_leaf)),
    )
}

fn vertical() -> Div {
    div().flex().flex_col().w_full().min_w_0()
}

fn render_block(
    block: &SafeBlock,
    available: f32,
    palette: Palette,
    order: &mut usize,
    render_leaf: &mut impl FnMut(usize, &SafeBlock, f32) -> AnyElement,
) -> AnyElement {
    let SafeBlock::Layout { style, blocks } = block else {
        let index = *order;
        *order += 1;
        return render_leaf(index, block, available);
    };
    let width = style
        .width
        .map_or(available, |value| resolve_length(value, available));
    let mut max_width = style
        .max_width
        .map_or(available, |value| resolve_length(value, available));
    if style.kind == EmailLayoutKind::Table && style.width.is_none() && style.max_width.is_some() {
        // An auto-layout HTML table can grow to fit non-responsive images and their
        // cell padding. It still has to fit the reading pane.
        max_width = max_width.max(fixed_content_width(block));
    }
    let width = width.min(max_width).min(available).max(0.0);
    let wrap = render_container(style, blocks, width, palette, order, render_leaf);
    vertical()
        .when(style.align == TextAlign::Center, |element| {
            element.items_center()
        })
        .when(style.align == TextAlign::Right, |element| {
            element.items_end()
        })
        .child(wrap)
        .into_any_element()
}

fn render_container(
    style: &EmailLayout,
    blocks: &[SafeBlock],
    width: f32,
    palette: Palette,
    order: &mut usize,
    render_leaf: &mut impl FnMut(usize, &SafeBlock, f32) -> AnyElement,
) -> Div {
    let [top, right, bottom, left] = style.padding;
    let line_count = if style.border.is_some() { 2.0 } else { 0.0 };
    let content_width = (width - left - right - line_count).max(0.0);
    let mut wrap = vertical()
        .w(px(width))
        .max_w_full()
        .pt(px(top))
        .pr(px(right))
        .pb(px(bottom))
        .pl(px(left))
        .rounded(px(style.radius));
    if let Some(height) = style.height_px {
        wrap = wrap.min_h(px(height.min(150.0)));
    }
    // Match the reader theme for rules drawn against its background.
    if style.border.is_some() {
        wrap = wrap.border_1().border_color(palette.bg_selected);
    }
    if style.border_top.is_some() {
        wrap = wrap.border_t_1().border_color(palette.bg_selected);
    }
    if style.border_bottom.is_some() {
        wrap = wrap.border_b_1().border_color(palette.bg_selected);
    }
    if is_row(style, blocks) {
        wrap.child(render_row(
            blocks,
            content_width,
            palette,
            order,
            render_leaf,
        ))
    } else {
        wrap.when(
            style.kind == EmailLayoutKind::Cell || style.kind == EmailLayoutKind::Section,
            |element| element.gap(px(5.0)),
        )
        .children(
            blocks
                .iter()
                .map(|block| render_block(block, content_width, palette, order, render_leaf)),
        )
    }
}

fn cell_style(block: &SafeBlock) -> Option<&EmailLayout> {
    match block {
        SafeBlock::Layout { style, .. } if style.kind == EmailLayoutKind::Cell => Some(style),
        _ => None,
    }
}

fn is_row(style: &EmailLayout, blocks: &[SafeBlock]) -> bool {
    style.kind == EmailLayoutKind::Row
        || (style.kind == EmailLayoutKind::Table
            && !blocks.is_empty()
            && blocks.iter().all(|block| cell_style(block).is_some()))
}

fn fixed_content_width(block: &SafeBlock) -> f32 {
    match block {
        SafeBlock::RemoteImage { width: Some(EmailLength::Pixels(width)), max_width: None, .. } => *width,
        SafeBlock::RemoteImage {
            width: Some(EmailLength::Pixels(width)),
            max_width: Some(EmailLength::Pixels(maximum)),
            ..
        } => width.min(*maximum),
        SafeBlock::Layout { style, blocks } => {
            let children = blocks.iter().map(fixed_content_width);
            let width = if is_row(style, blocks) { children.sum() } else { children.fold(0.0, f32::max) };
            let border = if style.border.is_some() { 2.0 } else { 0.0 };
            let width = width + style.padding[1] + style.padding[3] + border;
            if let (EmailLayoutKind::Cell, Some(EmailLength::Pixels(declared))) = (style.kind, style.width) {
                if blocks.is_empty() {
                    return width.max(declared);
                }
            }
            width
        }
        _ => 0.0,
    }
}

fn render_row(
    blocks: &[SafeBlock],
    available: f32,
    palette: Palette,
    order: &mut usize,
    render_leaf: &mut impl FnMut(usize, &SafeBlock, f32) -> AnyElement,
) -> Div {
    let preferred: Vec<_> = blocks
        .iter()
        .map(|block| match block {
            SafeBlock::Layout { style, blocks } if style.kind == EmailLayoutKind::Cell => {
                match (style.width, blocks.as_slice()) {
                    // Narrow widths on a cell with its own table are hints in HTML.
                    (Some(EmailLength::Pixels(width)), [SafeBlock::Layout { .. }])
                        if width < 80.0 =>
                    {
                        (0.0, 1.0)
                    }
                    (Some(EmailLength::Pixels(width)), _) => (width, 0.0),
                    (Some(EmailLength::Fraction(weight)), _) => (0.0, weight),
                    (
                        None,
                        [
                            SafeBlock::RemoteImage {
                                width: Some(EmailLength::Pixels(width)),
                                ..
                            },
                        ],
                    ) => (width + style.padding[1] + style.padding[3], 0.0),
                    _ => (0.0, 1.0),
                }
            }
            _ => (0.0, 1.0),
        })
        .collect();
    let fixed = preferred.iter().map(|(width, _)| width).sum::<f32>();
    let weight = preferred.iter().map(|(_, weight)| weight).sum::<f32>();
    let fixed_scale = (available / fixed.max(1.0)).min(1.0);
    let remaining = (available - fixed).max(0.0);
    div()
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .children(blocks.iter().zip(preferred).map(|(block, (width, share))| {
            let width = if blocks.len() == 1 {
                available
            } else {
                width * fixed_scale + remaining * share / weight.max(1.0)
            };
            if let SafeBlock::Layout { style, blocks } = block {
                if style.kind == EmailLayoutKind::Cell {
                    return render_container(style, blocks, width, palette, order, render_leaf)
                        .flex_shrink_0()
                        .into_any_element();
                }
            }
            div()
                .w(px(width))
                .min_w_0()
                .child(render_block(block, width, palette, order, render_leaf))
                .into_any_element()
        }))
}

#[cfg(test)]
mod tests {
    use super::image_size;
    use mime_reader::EmailLength;

    #[test]
    fn image_dimensions_keep_small_icons_and_scale_large_images_proportionally() {
        let px_width = |value| Some(EmailLength::Pixels(value));
        assert_eq!(
            image_size(px_width(32.0), px_width(32.0), None, (2084, 2084), 700.0),
            (32.0, 32.0)
        );
        assert_eq!(
            image_size(px_width(500.0), px_width(200.0), None, (1000, 400), 375.0),
            (375.0, 150.0)
        );
        assert_eq!(image_size(None, None, None, (24, 16), 700.0), (24.0, 16.0));
        assert_eq!(
            image_size(
                Some(EmailLength::Fraction(1.0)),
                None,
                px_width(120.0),
                (300, 150),
                400.0
            ),
            (120.0, 60.0)
        );
    }
}
