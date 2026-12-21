use std::sync::Arc;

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

struct LayoutLine {
    origin: gpui::Point<gpui::Pixels>,
    shaped: gpui::ShapedLine,
}

struct CursorLayout {
    bounds: gpui::Bounds<gpui::Pixels>,
    color: gpui::Hsla,
    shape: CursorShape,
    glyph: Option<gpui::ShapedLine>,
}

pub struct TermLayout {
    bg: gpui::Hsla,
    rects: Vec<(gpui::Bounds<gpui::Pixels>, gpui::Hsla)>,
    lines: Vec<LayoutLine>,
    cursor: Option<CursorLayout>,
    line_height: gpui::Pixels,
}

pub fn build_layout(
    tab_entity: &gpui::Entity<TerminalTab>,
    bounds: gpui::Bounds<gpui::Pixels>,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> TermLayout {
    let mut font = gpui::font("JetBrains Mono");
    font.features = gpui::FontFeatures(Arc::new(vec![
        ("liga".to_string(), 0),
        ("calt".to_string(), 0),
        ("dlig".to_string(), 0),
        ("clig".to_string(), 0),
        ("kern".to_string(), 0),
    ]));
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
        };
    };

    let content = term.renderable_content();
    let colors = content.colors;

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
        let mut text = String::new();
        let mut text_start = 0usize;

        let mut current_bg: Option<Rgb> = None;
        let mut current_style: Option<CellStyle> = None;
        let mut batch_start = 0usize;

        for (col_ind, cell) in cells.iter().enumerate() {
            let (cell_style, cell_bg) = CellStyle::new_style(cell, colors);

            // Батчим фон: соседние ячейки одного цвета -> один rect
            if current_bg != Some(cell_bg) {
                if let Some(color) = current_bg
                    && color != DEFAULT_BG
                {
                    rects.push((
                        cell_rect(
                            bounds,
                            batch_start,
                            col_ind,
                            row_ind,
                            cell_width,
                            line_height,
                        ),
                        hsla(color),
                    ));
                }
                current_bg = Some(cell_bg);
                batch_start = col_ind;
            }

            let spacer = cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER);
            let blank = cell.c == ' '
                && cell.zerowidth().is_none()
                && !cell.flags.intersects(Flags::UNDERLINE | Flags::STRIKEOUT);

            // Батчим shaped_lines по стилю и непрерывным последовательностям видимых символов
            if current_style != Some(cell_style) || blank || spacer {
                if let Some(prev) = current_style
                    && !text.is_empty()
                {
                    let origin = gpui::point(
                        bounds.origin.x + cell_width * text_start as f32,
                        bounds.origin.y + line_height * row_ind as f32,
                    );
                    let run = make_run(&prev, text.len(), &font);
                    let shaped = text_system.shape_line(
                        std::mem::take(&mut text).into(),
                        font_size,
                        &[run],
                        Some(cell_width),
                    );
                    shaped_lines.push(LayoutLine { origin, shaped });
                }

                current_style = Some(cell_style);
                text_start = col_ind;
            }

            if spacer || blank {
                text_start += 1;
                continue;
            }

            text.push(cell.c);
            if let Some(zw) = cell.zerowidth() {
                text.extend(zw);
            }
        }

        if let Some(prev) = current_style
            && !text.is_empty()
        {
            let origin = gpui::point(
                bounds.origin.x + cell_width * text_start as f32,
                bounds.origin.y + line_height * row_ind as f32,
            );
            let run = make_run(&prev, text.len(), &font);
            let shaped = text_system.shape_line(text.into(), font_size, &[run], Some(cell_width));
            shaped_lines.push(LayoutLine { origin, shaped });
        }
        if let Some(color) = current_bg
            && color != DEFAULT_BG
        {
            rects.push((
                cell_rect(
                    bounds,
                    batch_start,
                    cells.len(),
                    row_ind,
                    cell_width,
                    line_height,
                ),
                hsla(color),
            ));
        }
    }

    let cursor = content.cursor;
    let cursor_layout = {
        let (line, col) = (cursor.point.line.0, cursor.point.column.0);
        let visible = content.mode.contains(term::TermMode::SHOW_CURSOR)
            && line >= 0
            && (line as usize) < lines
            && col < cols
            && tab.cursor_show;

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

                let run = make_run(&cs, s.len(), &font);
                let shaped =
                    window
                        .text_system()
                        .shape_line(s.into(), font_size, &[run], Some(cell_width));

                shaped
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
    for line in l.lines {
        if let Err(err) = line.shaped.paint(line.origin, l.line_height, window, cx) {
            log::warn!("Ошибка при отрисовке текста терминала: {}", err);
        }
    }

    if let Some(cur) = &l.cursor {
        paint_cursor(cur, l.line_height, window, cx);
    }
}

fn paint_cursor(
    cur: &CursorLayout,
    line_height: gpui::Pixels,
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
            if let Some(shaped) = &cur.glyph {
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

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        Term,
        index::{Column, Line},
    };
    use gpui::{AppContext, px};

    use crate::terminal::{GpuiEventProxy, TerminalTab};

    #[derive(Clone, Copy)]
    struct TestTermSize {
        cols: usize,
        lines: usize,
    }

    impl alacritty_terminal::grid::Dimensions for TestTermSize {
        fn total_lines(&self) -> usize {
            self.lines
        }

        fn screen_lines(&self) -> usize {
            self.lines
        }

        fn columns(&self) -> usize {
            self.cols
        }
    }

    #[gpui::test]
    fn test_build_layout_empty(cx: &mut gpui::TestAppContext) {
        let window_cx = cx.add_empty_window();

        let tab = window_cx.new(|_cx| TerminalTab::new());

        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(800.0), px(600.0)),
        };

        let layout = window_cx.update(|window, app| build_layout(&tab, bounds, window, app));

        assert!(layout.rects.is_empty());
        assert!(layout.lines.is_empty());
        assert!(layout.cursor.is_none());
    }

    #[gpui::test]
    fn test_build_layout_lines(cx: &mut gpui::TestAppContext) {
        let window_cx = cx.add_empty_window();

        let tab = window_cx.new(|_cx| {
            let mut tab = TerminalTab::new();
            let (term_events_tx, _) = std::sync::mpsc::channel();

            let mut term = Term::new(
                term::Config::default(),
                &TestTermSize {
                    cols: 80,
                    lines: 80,
                },
                GpuiEventProxy { term_events_tx },
            );
            term.grid_mut()[Line(0)][Column(0)].c = 'h';
            term.grid_mut()[Line(0)][Column(1)].c = 'i';
            term.grid_mut()[Line(0)][Column(2)].c = ' ';
            term.grid_mut()[Line(0)][Column(3)].c = 'w';
            term.grid_mut()[Line(0)][Column(4)].c = 'e';

            tab.term = Some(term);
            tab
        });

        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(800.0), px(600.0)),
        };

        let layout = window_cx.update(|window, app| build_layout(&tab, bounds, window, app));
        assert_eq!(layout.lines.len(), 2);
        assert!(layout.lines[0].shaped.text == "hi");
        assert!(layout.lines[1].shaped.text == "we");
    }

    #[gpui::test]
    fn test_build_layout_rects(cx: &mut gpui::TestAppContext) {
        let window_cx = cx.add_empty_window();
        let first_color = Rgb { r: 255, g: 0, b: 0 };
        let second_color = Rgb { r: 0, g: 0, b: 255 };

        let tab = window_cx.new(|_cx| {
            let mut tab = TerminalTab::new();
            let (term_events_tx, _) = std::sync::mpsc::channel();

            let mut term = Term::new(
                term::Config::default(),
                &TestTermSize {
                    cols: 80,
                    lines: 80,
                },
                GpuiEventProxy { term_events_tx },
            );
            term.grid_mut()[Line(0)][Column(0)].bg = Color::Spec(first_color);
            term.grid_mut()[Line(0)][Column(1)].bg = Color::Spec(first_color);
            term.grid_mut()[Line(0)][Column(2)].bg = Color::Spec(second_color);
            term.grid_mut()[Line(0)][Column(3)].bg = Color::Spec(second_color);

            tab.term = Some(term);
            tab
        });

        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(800.0), px(600.0)),
        };

        let layout = window_cx.update(|window, app| build_layout(&tab, bounds, window, app));
        assert_eq!(layout.rects.len(), 2);
        assert!(layout.rects[0].1 == hsla(first_color));
        assert!(layout.rects[1].1 == hsla(second_color));
    }

    #[gpui::test]
    fn test_build_layout_cursor(cx: &mut gpui::TestAppContext) {
        let window_cx = cx.add_empty_window();
        let mut cursor_color = None;

        let tab = window_cx.new(|_cx| {
            let mut tab = TerminalTab::new();
            tab.cursor_show = true;
            let (term_events_tx, _) = std::sync::mpsc::channel();

            let mut term = Term::new(
                term::Config::default(),
                &TestTermSize {
                    cols: 80,
                    lines: 80,
                },
                GpuiEventProxy { term_events_tx },
            );
            term.grid_mut()[Line(0)][Column(0)].c = 'K';

            cursor_color = term.colors()[258];
            tab.term = Some(term);
            tab
        });

        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(800.0), px(600.0)),
        };

        let layout = window_cx.update(|window, app| build_layout(&tab, bounds, window, app));

        assert!(layout.cursor.is_some());
        assert!(layout.cursor.as_ref().unwrap().glyph.as_ref().unwrap().text == "K");
    }
}
