use alacritty_terminal::{
    grid::Dimensions, selection::SelectionType, term::{
        self,
        cell::{Flags, LineLength},
    }, vte::ansi::{Color, CursorShape, Rgb},
};
use gpui::px;

use crate::terminal::TerminalTab;

const SCROLLBAR_W: f32 = 8.0;
const MIN_THUMB_H: f32 = 24.0;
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

/// Создаёт прямоугольник для заданного диапазона клеток терминала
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

/// Создаёт TextRun с необходимыми стилями для рендеринга текста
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

/// Структура для хранения стилей клеток терминала
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CellStyle {
    bg: Rgb,
    fg: Rgb,
    bold: bool,
    italiack: bool,
    underline: bool,
    strike: bool,
}

impl CellStyle {
    /// Возвращает готовую структуру со стилем клетки
    fn new_style(cell: &term::cell::Cell, colors: &term::color::Colors, selected: bool) -> Self {
        let f = cell.flags;
        let mut fg = resolve(cell.fg, colors);
        let mut bg = resolve(cell.bg, colors);

        if f.contains(Flags::DIM) {
            let m = |a: u8, b: u8| (a as f32 * 0.6 + b as f32 * 0.4) as u8;
            fg = Rgb {
                r: m(fg.r, bg.r),
                g: m(fg.g, bg.g),
                b: m(fg.b, bg.b),
            }
        }

        let should_invert = f.contains(Flags::INVERSE) ^ selected;
        if should_invert {
            std::mem::swap(&mut fg, &mut bg);
        }
        if f.contains(Flags::HIDDEN) {
            fg = bg;
        }

        CellStyle {
            bg,
            fg,
            bold: f.contains(Flags::BOLD),
            italiack: f.contains(Flags::ITALIC),
            underline: f.contains(Flags::UNDERLINE),
            strike: f.contains(Flags::STRIKEOUT),
        }
    }
}

/// Структура для хранения shaped текста с координатами для его отрисовки
struct LayoutText {
    origin: gpui::Point<gpui::Pixels>,
    shaped: gpui::ShapedLine,
}

/// Структура для хранения данных о курсоре для отрисовки
struct CursorLayout {
    bounds: gpui::Bounds<gpui::Pixels>,
    color: gpui::Hsla,
    shape: CursorShape,
    glyph: Option<gpui::ShapedLine>,
}

/// Структура для хранения геометрии полосы прокрутки для отрисовки
#[derive(Debug, Clone, Copy)]
pub struct ScrollbarGeometry {
    pub track: gpui::Bounds<gpui::Pixels>,
    pub thumb: gpui::Bounds<gpui::Pixels>,
}

/// Структура для хранения данных терминала для отрисовки
pub struct TermLayout {
    tab: gpui::Entity<TerminalTab>,
    bg: gpui::Hsla,
    rects: Vec<(gpui::Bounds<gpui::Pixels>, gpui::Hsla)>,
    lines: Vec<LayoutText>,
    cursor: Option<CursorLayout>,
    scrollbar: Option<ScrollbarGeometry>,
    line_height: gpui::Pixels,
}

/// Создаёт данные для отрисовки
pub fn build_layout(
    tab_entity: &gpui::Entity<TerminalTab>,
    bounds: gpui::Bounds<gpui::Pixels>,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> TermLayout {
    let sizes = tab_entity.read(cx).term_size;

    let cols = (bounds.size.width / sizes.cell_width).floor().max(1.0) as usize;
    let lines = (bounds.size.height / sizes.line_height).floor().max(1.0) as usize;

    tab_entity.update(cx, |tab, cx| tab.resize(cols, lines, cx));
    let tab = tab_entity.read(cx);

    let text_system = window.text_system();

    let Some(term) = tab.term.as_ref() else {
        return TermLayout {
            tab: tab_entity.clone(),
            bg: hsla(DEFAULT_BG),
            rects: vec![],
            lines: vec![],
            cursor: None,
            scrollbar: None,
            line_height: sizes.line_height,
        };
    };

    let content = term.renderable_content();
    let colors = content.colors;
    let display_offset = content.display_offset;

    let selection_range = term.selection.as_ref().and_then(|s| s.to_range(&term));
    let is_block_selection = term.selection.as_ref().map_or(false, |s| s.ty == SelectionType::Block);

    let mut grid = vec![Vec::with_capacity(cols); lines];
    let mut selection_grid = vec![Vec::with_capacity(cols); lines];
    for i_cell in content.display_iter {
        let row = i_cell.point.line.0 + display_offset as i32;
        if row >= 0 && (row as usize) < lines {
            let is_trailing_blank =
                i_cell.point.column >= term.grid()[i_cell.point.line].line_length() && !is_block_selection;

            let selected = !is_trailing_blank
                && selection_range
                    .as_ref()
                    .map_or(false, |r| r.contains(i_cell.point));

            grid[row as usize].push(i_cell.cell);
            selection_grid[row as usize].push(selected);
        }
    }

    // TERMINAL
    let mut rects = Vec::new();
    let mut shaped_lines = Vec::with_capacity(lines);

    for (row_ind, cells) in grid.iter().enumerate() {
        let mut text = String::new();
        let mut text_start = 0usize;

        let mut current_bg: Option<Rgb> = None;
        let mut current_style: Option<CellStyle> = None;
        let mut batch_start = 0usize;

        for (col_ind, cell) in cells.iter().enumerate() {
            let selected = selection_grid[row_ind][col_ind];
            let cell_style = CellStyle::new_style(cell, colors, selected);

            // Батчим фон: соседние ячейки одного цвета -> один rect
            if current_bg != Some(cell_style.bg) {
                if let Some(color) = current_bg
                    && color != DEFAULT_BG
                {
                    rects.push((
                        cell_rect(
                            bounds,
                            batch_start,
                            col_ind,
                            row_ind,
                            sizes.cell_width,
                            sizes.line_height,
                        ),
                        hsla(color),
                    ));
                }
                current_bg = Some(cell_style.bg);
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
                        bounds.origin.x + sizes.cell_width * text_start as f32,
                        bounds.origin.y + sizes.line_height * row_ind as f32,
                    );
                    let run = make_run(&prev, text.len(), &tab.font);
                    let shaped = text_system.shape_line(
                        std::mem::take(&mut text).into(),
                        tab.font_size,
                        &[run],
                        Some(sizes.cell_width),
                    );
                    shaped_lines.push(LayoutText { origin, shaped });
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
                bounds.origin.x + sizes.cell_width * text_start as f32,
                bounds.origin.y + sizes.line_height * row_ind as f32,
            );
            let run = make_run(&prev, text.len(), &tab.font);
            let shaped = text_system.shape_line(
                text.into(),
                sizes.line_height,
                &[run],
                Some(sizes.cell_width),
            );
            shaped_lines.push(LayoutText { origin, shaped });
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
                    sizes.cell_width,
                    sizes.line_height,
                ),
                hsla(color),
            ));
        }
    }

    // CURSOR
    let cursor = content.cursor;
    let cursor_layout = {
        let (line, col) = (cursor.point.line.0, cursor.point.column.0);
        let visible = content.mode.contains(term::TermMode::SHOW_CURSOR)
            && display_offset == 0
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
                sizes.cell_width,
                sizes.line_height,
            );
            let color = hsla(colors[258].unwrap_or(Rgb {
                r: 0xff,
                g: 0xff,
                b: 0xff,
            }));
            let glyph = cell.map(|cell| {
                let mut cs = CellStyle::new_style(cell, colors, false);
                // Инвертируем цвет текста на цвет фона
                cs.fg = cs.bg;

                let mut s = String::new();
                s.push(cell.c);
                if let Some(zw) = cell.zerowidth() {
                    s.extend(zw);
                }

                let run = make_run(&cs, s.len(), &tab.font);
                let shaped =
                    text_system.shape_line(s.into(), tab.font_size, &[run], Some(sizes.cell_width));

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

    let history = term.grid().history_size();
    let scrollbar = if history > 0 {
        let track = gpui::Bounds {
            origin: gpui::point(
                bounds.origin.x + bounds.size.width - px(SCROLLBAR_W),
                bounds.origin.y,
            ),
            size: gpui::size(px(SCROLLBAR_W), bounds.size.height),
        };
        let total = (history + lines) as f32;
        let thumb_h = (f32::from(track.size.height) * lines as f32 / total)
            .max(MIN_THUMB_H)
            .min(f32::from(track.size.height));

        let travel = f32::from(track.size.height) - thumb_h;
        let frac = (history - display_offset) as f32 / history as f32;
        Some(ScrollbarGeometry {
            track,
            thumb: gpui::Bounds {
                origin: gpui::point(track.origin.x, track.origin.y + px(travel * frac)),
                size: gpui::size(px(SCROLLBAR_W), px(thumb_h)),
            },
        })
    } else {
        None
    };

    TermLayout {
        tab: tab_entity.clone(),
        bg: hsla(DEFAULT_BG),
        rects,
        lines: shaped_lines,
        cursor: cursor_layout,
        scrollbar: scrollbar,
        line_height: sizes.line_height,
    }
}

// Рисует терминал по TermLayout и регистрирует обработчики для мыши
pub fn paint_layout(
    bounds: gpui::Bounds<gpui::Pixels>,
    l: TermLayout,
    focus_handle: &gpui::FocusHandle,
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

    if !l.tab.read(cx).modal_is_open() {
        register_terminal_mouse(l.tab.clone(), bounds, &focus_handle, window);
    }

    if let Some(cur) = &l.cursor {
        paint_cursor(cur, l.line_height, window, cx);
    }

    if let Some(sb) = l.scrollbar {
        let tab = l.tab.read(cx);
        let dragging = tab.scrollbar_drag.is_some();
        let hovered = tab.scrollbar_hover;
        let alpha = if dragging {
            0.55
        } else if hovered {
            0.4
        } else {
            0.22
        };

        window.paint_quad(gpui::fill(sb.track, gpui::hsla(0.0, 0.0, 1.0, 0.06)));
        window.paint_quad(gpui::fill(sb.thumb, gpui::hsla(0.0, 0.0, 1.0, alpha)));

        register_scrollbar_mouse(l.tab.clone(), sb, window);
    } else if l.tab.read(cx).scrollbar_hover {
        l.tab
            .update(cx, |tab, cx| tab.set_scrollbar_hover(false, cx))
    }
}

/// Рисует курсор в окне терминала по CursorLayout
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

/// Регистрирует обработчики действий мыши для скроллбара
fn register_scrollbar_mouse(
    tab: gpui::Entity<TerminalTab>,
    sb: ScrollbarGeometry,
    window: &mut gpui::Window,
) {
    window.on_mouse_event({
        let tab = tab.clone();
        move |ev: &gpui::MouseDownEvent, phase, _window, cx| {
            if phase == gpui::DispatchPhase::Bubble
                && ev.button == gpui::MouseButton::Left
                && sb.track.contains(&ev.position)
            {
                tab.update(cx, |tab, cx| tab.scrollbar_pressed(&ev.position, sb, cx));
                cx.stop_propagation();
            }
        }
    });

    window.on_mouse_event({
        let tab = tab.clone();
        move |ev: &gpui::MouseMoveEvent, phase, _window, cx| {
            if phase != gpui::DispatchPhase::Bubble {
                return;
            }

            if tab.read(cx).scrollbar_drag.is_some() {
                if ev.pressed_button == Some(gpui::MouseButton::Left) {
                    tab.update(cx, |tab, cx| tab.scrollbar_dragged(&ev.position, sb, cx));
                    cx.stop_propagation();
                } else {
                    tab.update(cx, |tab, cx| tab.scrollbar_released(cx));
                }
            } else {
                let hovered = sb.track.contains(&ev.position);
                if tab.read(cx).scrollbar_hover != hovered {
                    tab.update(cx, |tab, cx| tab.set_scrollbar_hover(hovered, cx));
                }
            }
        }
    });

    window.on_mouse_event({
        move |ev: &gpui::MouseUpEvent, phase, _window, cx| {
            if phase == gpui::DispatchPhase::Bubble && ev.button == gpui::MouseButton::Left {
                tab.update(cx, |tab, cx| tab.scrollbar_released(cx));
            }
        }
    });
}

/// Регистрирует обработчики действий мыши для терминала
fn register_terminal_mouse(
    tab: gpui::Entity<TerminalTab>,
    bounds: gpui::Bounds<gpui::Pixels>,
    focus_handle: &gpui::FocusHandle,
    window: &mut gpui::Window,
) {
    window.on_mouse_event({
        let tab = tab.clone();
        let focus_handle = focus_handle.clone();
        move |ev: &gpui::MouseDownEvent, phase, window, cx| {
            if phase != gpui::DispatchPhase::Bubble || !bounds.contains(&ev.position) {
                return;
            }
            window.focus(&focus_handle);
            tab.update(cx, |tab, cx| tab.handle_mouse_down(ev, &bounds, cx));
            cx.stop_propagation();
        }
    });

    window.on_mouse_event({
        let tab = tab.clone();
        move |ev: &gpui::MouseMoveEvent, phase, _window, cx| {
            if phase != gpui::DispatchPhase::Bubble {
                return;
            }
            tab.update(cx, |tab, cx| tab.handle_mouse_move(ev, &bounds, cx))
        }
    });

    window.on_mouse_event({
        let tab = tab.clone();
        move |ev: &gpui::MouseUpEvent, phase, _window, cx| {
            if phase != gpui::DispatchPhase::Bubble {
                return;
            }
            tab.update(cx, |tab, cx| tab.handle_mouse_up(ev, &bounds, cx));
        }
    });

    window.on_mouse_event({
        let tab = tab.clone();
        move |ev: &gpui::ScrollWheelEvent, phase, _window, cx| {
            if phase != gpui::DispatchPhase::Bubble {
                return;
            }
            tab.update(cx, |tab, cx| tab.handle_mouse_wheel(ev, bounds.origin, cx));
            cx.stop_propagation();
        }
    });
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

        let tab = window_cx.new(|cx| TerminalTab::new(14.0, "JetBrains Mono", cx));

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

        let tab = window_cx.new(|cx| {
            let mut tab = TerminalTab::new(14.0, "JetBrains Mono", cx);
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

        let tab = window_cx.new(|cx| {
            let mut tab = TerminalTab::new(14.0, "JetBrains Mono", cx);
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

        let tab = window_cx.new(|cx| {
            let mut tab = TerminalTab::new(14.0, "JetBrains Mono", cx);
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
