use alacritty_terminal::{
    term::{self, cell::Flags},
    vte::ansi::{Color, CursorShape, Rgb},
};
use gpui::px;

use crate::terminal::TerminalTab;

const DEFAULT_FG: Rgb = Rgb {
    r: 0xd0,
    g: 0xd0,
    b: 0xd0,
};
const DEFAULT_BG: Rgb = Rgb {
    r: 0x1e,
    g: 0x1e,
    b: 0x1e,
};

#[inline]
fn hex(v: u32) -> Rgb {
    Rgb {
        r: (v >> 16) as u8,
        g: (v >> 8) as u8,
        b: v as u8,
    }
}

#[inline]
fn hsla(c: Rgb) -> gpui::Hsla {
    gpui::rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32).into()
}

#[inline]
fn default_palette(i: usize) -> Rgb {
    const BASE: [u32; 16] = [
        0x000000, 0xcd0000, 0x00cd00, 0xcdcd00, 0x0000ee, 0xcd00cd, 0x00cdcd, 0xe5e5e5, 0x7f7f7f,
        0xff0000, 0x00ff00, 0xffff00, 0x5c5cff, 0xff00ff, 0x00ffff, 0xffffff,
    ];
    match i {
        0..=15 => hex(BASE[i]),
        16..=231 => {
            let n = i - 16;
            let f = |v: usize| if v == 0 { 0 } else { 55 + 40 * v } as u8;
            Rgb {
                r: f(n / 36),
                g: f((n % 36) / 6),
                b: f(n % 6),
            }
        }
        232..=255 => {
            let v = (8 + (i - 232) * 10) as u8;
            Rgb { r: v, g: v, b: v }
        }
        256 => DEFAULT_FG,
        257 => DEFAULT_BG,
        _ => DEFAULT_FG,
    }
}

#[inline]
fn resolve(c: Color, colors: &term::color::Colors) -> Rgb {
    match c {
        Color::Spec(rgb) => rgb,
        Color::Indexed(i) => colors[i as usize].unwrap_or_else(|| default_palette(i as usize)),
        Color::Named(n) => colors[n as usize].unwrap_or_else(|| default_palette(n as usize)),
    }
}

#[inline]
fn cell_rect(
    b: gpui::Bounds<gpui::Pixels>,
    first_ind: usize,
    last_ind: usize,
    row_ind: usize,
    cell_width: gpui::Pixels,
    line_height: gpui::Pixels,
) -> gpui::Bounds<gpui::Pixels> {
    gpui::Bounds {
        origin: gpui::point(
            b.origin.x + cell_width * first_ind as f32,
            b.origin.y + line_height * row_ind as f32,
        ),
        size: gpui::size(cell_width * (last_ind - first_ind) as f32, line_height),
    }
}

fn make_run(cs: &CellStyle, len: usize, font: &gpui::Font) -> gpui::TextRun {
    let mut f = font.clone();
    if cs.bold {
        f = f.bold();
    }
    if cs.italiack {
        f = f.italic()
    }
    let color = hsla(cs.fg);
    gpui::TextRun {
        len,
        font: f,
        color,
        background_color: None,
        underline: cs.underline.then(|| gpui::UnderlineStyle {
            color: Some(color),
            thickness: px(1.0),
            wavy: false,
        }),
        strikethrough: cs.strike.then(|| gpui::StrikethroughStyle {
            color: Some(color),
            thickness: px(1.0),
        }),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CellStyle {
    fg: Rgb,
    bold: bool,
    italiack: bool,
    underline: bool,
    strike: bool,
}

impl CellStyle {
    fn new_style(cell: &term::cell::Cell, colors: &term::color::Colors) -> (Self, Rgb) {
        let f = cell.flags;
        let mut fg = resolve(cell.fg, colors);
        let mut bg = resolve(cell.bg, colors);

        if f.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if f.contains(Flags::HIDDEN) {
            fg = bg;
        }
        if f.contains(Flags::DIM) {
            let m = |a: u8, b: u8| (a as f32 * 0.6 + b as f32 * 0.4) as u8;
            fg = Rgb {
                r: m(fg.r, bg.r),
                g: m(fg.g, bg.g),
                b: m(fg.b, bg.b),
            }
        }

        (
            CellStyle {
                fg,
                bold: f.contains(Flags::BOLD),
                italiack: f.contains(Flags::ITALIC),
                underline: f.contains(Flags::UNDERLINE),
                strike: f.contains(Flags::STRIKEOUT),
            },
            bg,
        )
    }
}

pub struct CursorLayout {
    bounds: gpui::Bounds<gpui::Pixels>,
    color: gpui::Hsla,
    shape: CursorShape,
    glyph: Option<(gpui::SharedString, CellStyle)>,
}

pub struct TermLayout {
    bg: gpui::Hsla,
    rects: Vec<(gpui::Bounds<gpui::Pixels>, gpui::Hsla)>,
    lines: Vec<(gpui::Point<gpui::Pixels>, gpui::ShapedLine)>,
    cursor: Option<CursorLayout>,
    line_height: gpui::Pixels,
    font_size: gpui::Pixels,
    font: gpui::Font,
}

pub fn build_layout(
    tab_entity: &gpui::Entity<TerminalTab>,
    bounds: gpui::Bounds<gpui::Pixels>,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> TermLayout {
    let font = gpui::font("JetBrains Mono");
    let font_size = px(14.0);
    let text_system = window.text_system();
    let font_id = text_system.resolve_font(&font);

    let cell_width = text_system
        .em_advance(font_id, font_size)
        .unwrap_or(px(8.4));
    let line_height = font_size * 1.3;

    let cols = (bounds.size.width / cell_width).floor().max(1.0) as usize;
    let lines = (bounds.size.height / line_height).floor().max(1.0) as usize;

    tab_entity.update(cx, |tab, cx| tab.resize(cols, lines, cx));

    let tab = tab_entity.read(cx);
    let Some(term) = tab.term.as_ref() else {
        return TermLayout {
            bg: hsla(DEFAULT_BG),
            rects: vec![],
            lines: vec![],
            cursor: None,
            line_height,
            font_size,
            font: font.clone(),
        };
    };

    let content = term.renderable_content();
    let colors = content.colors;
    let cursor = content.cursor;

    let mut grid = vec![Vec::with_capacity(cols); lines];
    for i_cell in content.display_iter {
        let l = i_cell.point.line.0;
        if l >= 0 && (l as usize) < lines {
            grid[l as usize].push(i_cell.cell);
        }
    }

    let mut rects = Vec::new();
    let mut shaped_lines = Vec::with_capacity(lines);

    for (row_ind, cells) in grid.iter().enumerate() {
        let y = bounds.origin.y + line_height * row_ind as f32;

        let mut text = String::new();

        let mut runs: Vec<gpui::TextRun> = Vec::new();
        let mut run_start = 0usize;

        let mut current_bg: Option<Rgb> = None;
        let mut current_style: Option<CellStyle> = None;
        let mut bath_start = 0usize;

        for (col_ind, cell) in cells.iter().enumerate() {
            let (cell_style, cell_bg) = CellStyle::new_style(cell, colors);

            // Батчим фон: соседние ячейки одного цвета -> один rect.
            if current_bg != Some(cell_bg) {
                if let Some(color) = current_bg
                    && color != DEFAULT_BG
                {
                    rects.push((
                        cell_rect(
                            bounds,
                            bath_start,
                            col_ind,
                            row_ind,
                            cell_width,
                            line_height,
                        ),
                        hsla(color),
                    ));
                }
                current_bg = Some(cell_bg);
                bath_start = col_ind;
            }

            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }

            // Батчим text-run по стилю (без bg).
            if current_style != Some(cell_style) {
                if let Some(prev) = current_style {
                    runs.push(make_run(&prev, text.len() - run_start, &font));
                }
                current_style = Some(cell_style);
                run_start = text.len();
            }

            text.push(cell.c);
            if let Some(zw) = cell.zerowidth() {
                text.extend(zw);
            }
        }

        if let Some(prev) = current_style {
            runs.push(make_run(&prev, text.len() - run_start, &font));
        }
        if let Some(color) = current_bg
            && color != DEFAULT_BG
        {
            rects.push((
                cell_rect(
                    bounds,
                    bath_start,
                    cells.len(),
                    row_ind,
                    cell_width,
                    line_height,
                ),
                hsla(color),
            ));
        }

        if !text.is_empty() {
            let shaped = text_system.shape_line(text.into(), font_size, &runs, None);
            shaped_lines.push((gpui::point(bounds.origin.x, y), shaped));
        }
    }

    let cursor_layout = {
        let (line, col) = (cursor.point.line.0, cursor.point.column.0);
        let visible = content.mode.contains(term::TermMode::SHOW_CURSOR)
            && line >= 0
            && (line as usize) < lines
            && col < cols && tab.cursor_show;

        if visible {
            let cell = grid[line as usize].get(col);
            let wide = cell.map_or(false, |c| c.flags.contains(Flags::WIDE_CHAR));

            let b = cell_rect(
                bounds,
                col,
                col + if wide { 2 } else { 1 },
                line as usize,
                cell_width,
                line_height,
            );
            let color = hsla(colors[258].unwrap_or(Rgb {
                r: 0xff,
                g: 0xff,
                b: 0xff,
            }));
            let glyph = cell.map(|cell| {
                let (mut cs, bg) = CellStyle::new_style(cell, colors);
                cs.fg = bg;

                let mut s = String::new();
                s.push(cell.c);
                if let Some(zw) = cell.zerowidth() {
                    s.extend(zw);
                }

                (gpui::SharedString::from(s), cs)
            });
            Some(CursorLayout {
                bounds: b,
                color: color,
                shape: content.cursor.shape,
                glyph,
            })
        } else {
            None
        }
    };

    TermLayout {
        bg: hsla(DEFAULT_BG),
        rects,
        lines: shaped_lines,
        cursor: cursor_layout,
        line_height,
        font_size,
        font,
    }
}

pub fn paint_layout(
    bounds: gpui::Bounds<gpui::Pixels>,
    l: TermLayout,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    window.paint_quad(gpui::fill(bounds, l.bg));
    for (b, c) in l.rects {
        window.paint_quad(gpui::fill(b, c));
    }
    for (o, line) in l.lines {
        if let Err(err) = line.paint(o, l.line_height, window, cx) {
            log::warn!("Ошибка при отрисовке текста терминала: {}", err);
        }
    }

    if let Some(cur) = &l.cursor {
        paint_cursor(cur, &l.font, l.line_height, l.font_size, window, cx);
    }
}

fn paint_cursor(
    cur: &CursorLayout,
    font: &gpui::Font,
    line_height: gpui::Pixels,
    font_size: gpui::Pixels,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    let b = cur.bounds;
    match cur.shape {
        CursorShape::Hidden => {}
        CursorShape::HollowBlock => {
            window.paint_quad(gpui::outline(b, cur.color, gpui::BorderStyle::Solid))
        }
        CursorShape::Beam => {
            let w = px(1.5);
            window.paint_quad(gpui::fill(
                gpui::Bounds {
                    origin: b.origin,
                    size: gpui::size(w, b.size.height),
                },
                cur.color,
            ));
        }
        CursorShape::Underline => {
            let h = px(1.5);
            window.paint_quad(gpui::fill(
                gpui::Bounds {
                    origin: gpui::point(b.origin.x, b.origin.y + b.size.height - h),
                    size: gpui::size(b.size.width, h),
                },
                cur.color,
            ));
        }
        CursorShape::Block => {
            window.paint_quad(gpui::fill(b, cur.color));
            if let Some((text, cs)) = &cur.glyph {
                let run = make_run(cs, text.len(), font);
                let shaped = window
                    .text_system()
                    .shape_line(text.clone(), font_size, &[run], None);

                if let Err(err) = shaped.paint(b.origin, line_height, window, cx) {
                    log::warn!(
                        "Ошибка при отрисовке текста под курсором терминала: {}",
                        err
                    );
                }
            }
        }
    }
}
