use std::sync::Arc;

use std::time::{Duration, Instant};

use alacritty_terminal::{
    event::Event,
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::TermMode,
    vte::ansi::{CursorStyle, Rgb},
};
use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, div, px, rgb,
};
use tokio::{sync::mpsc, task::JoinHandle};

use crate::{
    Workspace,
    elems::{TextInput, button, modal_shell},
    keymap::keystroke_esc_map,
    ssh::{HostKeyStatus, SshEvent, SshInput, SshParams, spawn_session},
    terminal_layout::{ScrollbarGeometry, build_layout, paint_layout},
    terminal_mouse,
};

static TERMINAL_PADDING: f32 = 5.0;
static SELECTION_SCROLLING_INTERVAL: Duration = Duration::from_millis(30);

/// Структура для отправки событий из alacrity_terminal
#[derive(Clone)]
pub struct GpuiEventProxy {
    pub term_events_tx: std::sync::mpsc::Sender<Event>,
}
impl alacritty_terminal::event::EventListener for GpuiEventProxy {
    fn send_event(&self, event: Event) {
        if let Err(err) = self.term_events_tx.send(event) {
            log::warn!("Не удалось отправить term event Term -> UI: {}", err);
        }
    }
}

/// Состояние TerminalTab
#[derive(Debug)]
pub enum TabStatus {
    Idle,
    Connecting,
    Connected,
    Closed,
    Failed,
}

/// Структура для формирования текстового поля ввода
struct PromptField {
    label: SharedString,
    input: Entity<TextInput>,
}

/// Структура для формирования окна с интерактивной авторизацией
struct InteractiveRequest {
    name: String,
    instruction: String,
    fields: Vec<PromptField>,
    resp_tx: tokio::sync::oneshot::Sender<Vec<String>>,
}

/// Структура для формирования окна с верификацией подключения
struct VerificationRequest {
    host: String,
    port: u16,
    key_type: String,
    fingerprint: String,
    status: HostKeyStatus,
    resp_tx: tokio::sync::oneshot::Sender<bool>,
}

enum PendingRequest {
    Verification(VerificationRequest),
    Interactive(InteractiveRequest),
}

/// Структура для хранения размеров терминала и ячеек
#[derive(Clone, Copy, Debug)]
pub struct TermSize {
    pub cols: usize,
    pub lines: usize,
    pub cell_width: gpui::Pixels,
    pub line_height: gpui::Pixels,
}

impl alacritty_terminal::grid::Dimensions for TermSize {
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

/// Структура для аккумулирования прокрутки через ползунок
#[derive(Clone, Copy, Debug, Default)]
pub struct ScrollAccumulator {
    vertical: f32,
    horizontal: f32,
}

#[derive(Debug, Default)]
struct SelectionData {
    selecting: bool,
    scroll_task: Option<gpui::Task<()>>,
    scroll_delta: Option<i32>,
    last_mouse_pos: gpui::Point<gpui::Pixels>,
}

pub struct TerminalTab {
    status: TabStatus,
    pending: Option<PendingRequest>,
    task: Option<JoinHandle<()>>,

    pub(crate) term_size: TermSize,
    pub font: gpui::Font,
    pub font_size: gpui::Pixels,

    pub(crate) term: Option<alacritty_terminal::Term<GpuiEventProxy>>,
    term_bouds: gpui::Bounds<gpui::Pixels>,
    processor: alacritty_terminal::vte::ansi::Processor,
    ssh_tx: Option<mpsc::UnboundedSender<SshInput>>,
    term_events_rx: Option<std::sync::mpsc::Receiver<Event>>,

    pub(crate) cursor_show: bool,
    last_output: Instant,
    blink_task: Option<gpui::Task<()>>,

    scroll_rem: ScrollAccumulator,
    pub(crate) scrollbar_drag: Option<f32>,
    pub(crate) scrollbar_hover: bool,

    selection: SelectionData,
    last_mouse_cell_report: Option<(usize, usize)>,
    mouse_pressed_mask: u8,
}

impl TerminalTab {
    pub fn new(font_size: f32, font: &str, cx: &mut Context<Self>) -> Self {
        let mut font = gpui::font(gpui::SharedString::new(font));
        font.features = gpui::FontFeatures(Arc::new(vec![
            ("liga".to_string(), 0),
            ("calt".to_string(), 0),
            ("dlig".to_string(), 0),
            ("clig".to_string(), 0),
            ("kern".to_string(), 0),
        ]));
        let text_system = cx.text_system();
        let font_id = text_system.resolve_font(&font);
        let font_size = px(font_size);

        let cell_width = text_system
            .em_advance(font_id, font_size)
            .unwrap_or(px(8.4));
        let line_height = font_size * 1.3;

        Self {
            status: TabStatus::Idle,
            pending: None,
            task: None,

            term_size: TermSize {
                cols: 90,
                lines: 30,
                cell_width,
                line_height,
            },
            font_size: px(14.0),
            font,

            term: None,
            term_bouds: Default::default(),
            processor: alacritty_terminal::vte::ansi::Processor::new(),
            ssh_tx: None,
            term_events_rx: None,

            cursor_show: true,
            last_output: Instant::now(),
            blink_task: None,

            scroll_rem: ScrollAccumulator::default(),
            scrollbar_drag: None,
            scrollbar_hover: false,

            selection: Default::default(),
            last_mouse_cell_report: None,
            mouse_pressed_mask: 0,
        }
    }

    /// Инициализирует переменные для соединения
    fn init(&mut self, ssh_task: JoinHandle<()>, ssh_tx: mpsc::UnboundedSender<SshInput>) {
        self.status = TabStatus::Connecting;
        self.task = Some(ssh_task);
        self.ssh_tx = Some(ssh_tx);
    }

    /// Завершает соединение
    fn finish(&mut self, status: TabStatus, cx: &mut Context<Self>) {
        self.status = status;
        self.pending = None;
        self.ssh_tx = None;
        self.task = None;
        self.scroll_rem = ScrollAccumulator::default();
        self.scrollbar_drag = None;
        cx.notify();
    }

    /// Запускает задачу на мигание курсора
    fn start_blink_task(&self, cx: &mut Context<Self>) -> gpui::Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(530))
                    .await;

                let ok = this
                    .update(cx, |tab, cx| {
                        let blink = tab
                            .term
                            .as_ref()
                            .map(|tm| tm.cursor_style().blinking)
                            .unwrap_or(false);

                        if !blink || !matches!(tab.status, TabStatus::Connected) {
                            return;
                        }

                        if tab.last_output.elapsed() < Duration::from_millis(500) {
                            tab.cursor_show = true;
                        } else {
                            tab.cursor_show = !tab.cursor_show;
                        }

                        cx.notify();
                    })
                    .is_ok();

                if !ok {
                    break;
                }
            }
        })
    }

    /// Запускает задачу на прокручивание терминала
    fn start_scrolling_task(&self, cx: &mut Context<Self>) -> gpui::Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(SELECTION_SCROLLING_INTERVAL)
                    .await;

                let ok = this
                    .update(cx, |tab, cx| {
                        let (location, side) = tab.get_grid_point_and_size(
                            tab.selection.last_mouse_pos,
                            tab.term_bouds.origin,
                        );

                        if let Some(term) = tab.term.as_mut()
                            && let Some(dir) = tab.selection.scroll_delta
                        {
                            term.scroll_display(Scroll::Delta(dir));

                            if let Some(selection) = term.selection.as_mut() {
                                selection.update(location, side);
                                cx.notify();
                            }
                        } else if tab.selection.scroll_delta.is_none() || !tab.selection.selecting {
                            return;
                        }
                    })
                    .is_ok();

                if !ok {
                    break;
                }
            }
        })
    }

    /// Отправляет SshInput в ssh канал
    fn input(&mut self, request: SshInput, _cx: &mut Context<Self>) {
        if let Some(term) = &mut self.term {
            term.scroll_display(Scroll::Bottom);
            term.selection = None;
        }

        if let Some(tx) = &self.ssh_tx {
            if let Err(err) = tx.send(request) {
                log::warn!("Не удалось отправить данные UI -> Ssh: {}", err)
            }
        }
    }

    /// Преобразует координаты экрана в координаты клетки терминала.
    /// Нумерация от 1, выходные координаты обрезаются по размерам терминала
    fn point_to_cell(
        &self,
        point: gpui::Point<gpui::Pixels>,
        origin: gpui::Point<gpui::Pixels>,
    ) -> (usize, usize) {
        let x = f32::from(point.x - origin.x).max(0.0);
        let y = f32::from(point.y - origin.y).max(0.0);
        let mut col = (x / f32::from(self.term_size.cell_width)) as usize + 1;
        let mut row = (y / f32::from(self.term_size.line_height)) as usize + 1;

        col = col.clamp(1, self.term_size.cols);
        row = row.clamp(1, self.term_size.lines);

        (col, row)
    }

    /// Преобразует координаты экрана в координаты клетки терминала с учетом истории.
    /// Возвращает положение клетки и направление выделения
    fn get_grid_point_and_size(
        &self,
        position: gpui::Point<gpui::Pixels>,
        origin: gpui::Point<gpui::Pixels>,
    ) -> (Point, Side) {
        let (col, row) = self.point_to_cell(position, origin);

        let offset = self.term.as_ref().map_or(0, |t| t.grid().display_offset()) as i32;
        let (col, row) = (col - 1, row as i32 - 1 - offset);
        let point = Point::new(Line(row), Column(col));

        let x = (f32::from(position.x - origin.x) / f32::from(self.term_size.cell_width)).max(0.0);

        let side = if x.fract() < 0.5 {
            Side::Left
        } else {
            Side::Right
        };

        (point, side)
    }

    /// Обрабатывает события Scroll с помощью мыши или тачпада,
    /// с отправкой данных о скролле по ssh при необходимости
    pub(crate) fn handle_mouse_wheel(
        &mut self,
        ev: &gpui::ScrollWheelEvent,
        origin: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(mode) = self.term.as_ref().map(|t| *t.mode()) else {
            return;
        };

        let line_h = self.term_size.line_height;
        let cell_width = self.term_size.cell_width;

        let delta_y = ev.delta.pixel_delta(line_h).y;
        let delta_x = ev.delta.pixel_delta(cell_width).x;

        let delta_lines = f32::from(delta_y) / f32::from(line_h);
        let delta_columns = f32::from(delta_x) / f32::from(cell_width);

        self.scroll_rem.vertical += delta_lines;
        self.scroll_rem.horizontal += delta_columns;

        let steps_vertical = self.scroll_rem.vertical.trunc() as i32;
        let steps_horizontal = self.scroll_rem.horizontal.trunc() as i32;
        self.scroll_rem.vertical -= steps_vertical as f32;
        self.scroll_rem.horizontal -= steps_horizontal as f32;

        if !ev.modifiers.shift {
            let mut events = Vec::new();

            events.extend(std::iter::repeat_n(
                if steps_vertical > 0 {
                    terminal_mouse::MouseEvent::ScrollUp
                } else {
                    terminal_mouse::MouseEvent::ScrollDown
                },
                steps_vertical.unsigned_abs() as usize,
            ));

            events.extend(std::iter::repeat_n(
                if steps_horizontal > 0 {
                    terminal_mouse::MouseEvent::ScrollRight
                } else {
                    terminal_mouse::MouseEvent::ScrollLeft
                },
                steps_horizontal.unsigned_abs() as usize,
            ));

            let (col, row) = self.point_to_cell(ev.position, origin);

            let mut events_bytes = Vec::with_capacity(events.len() * 12);
            for event in events {
                if let Some(bytes) = terminal_mouse::encode(event, &ev.modifiers, col, row, mode) {
                    events_bytes.extend(bytes);
                }
            }
            if events_bytes.len() > 0 {
                self.input(SshInput::Data(events_bytes), cx);
                return;
            }
        };
        if steps_vertical == 0 {
            return;
        }

        if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let seq = match (steps_vertical > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1b[A",
                (false, true) => "\x1bOB",
                (false, false) => "\x1b[B",
            };
            let bytes = seq.repeat(steps_vertical.abs() as usize).into_bytes();
            self.input(SshInput::Data(bytes), cx);
        } else {
            self.scroll(Scroll::Delta(steps_vertical as i32), cx);
        }
    }

    pub(crate) fn handle_mouse_down(
        &mut self,
        ev: &gpui::MouseDownEvent,
        bounds: &gpui::Bounds<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(button) = terminal_mouse::button_conv(ev.button) else {
            return;
        };

        self.mouse_pressed_mask |= button.bit();

        if !ev.modifiers.shift
            && let Some(term) = self.term.as_ref()
        {
            let mode = *term.mode();
            let (col, row) = self.point_to_cell(ev.position, bounds.origin);

            if let Some(bytes) = terminal_mouse::encode(
                terminal_mouse::MouseEvent::Press(button),
                &ev.modifiers,
                col,
                row,
                mode,
            ) {
                self.input(SshInput::Data(bytes), cx);
                return;
            }
        }

        if button == terminal_mouse::MouseButton::Left {
            let ty = if ev.modifiers.control {
                SelectionType::Block
            } else {
                match ev.click_count {
                    2 => SelectionType::Semantic,
                    n if n >= 3 => SelectionType::Lines,
                    _ => SelectionType::Simple,
                }
            };
            let (location, side) = self.get_grid_point_and_size(ev.position, bounds.origin);

            if let Some(term) = self.term.as_mut() {
                term.selection = Some(Selection::new(ty, location, side));
            };

            self.selection.selecting = true;
            cx.notify();
        }
    }

    pub(crate) fn handle_mouse_move(
        &mut self,
        ev: &gpui::MouseMoveEvent,
        bounds: &gpui::Bounds<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.selection.last_mouse_pos = ev.position;

        let pressed_btn = ev.pressed_button.and_then(terminal_mouse::button_conv);

        // Проверяем, что последняя зажатая кнопка в терминале соотвествует текущей
        // Без неё, сдвиг ползунка прокрутки будет перехватываться
        if let Some(b) = pressed_btn
            && self.mouse_pressed_mask & b.bit() == 0
        {
            return;
        }

        // Mouse Reporting
        if !ev.modifiers.shift
            && let Some(term) = self.term.as_ref()
        {
            let mode = *term.mode();
            let (col, row) = self.point_to_cell(ev.position, bounds.origin);

            if (self.last_mouse_cell_report) != Some((col, row))
                && let Some(bytes) = terminal_mouse::encode(
                    terminal_mouse::MouseEvent::Move(pressed_btn),
                    &ev.modifiers,
                    col,
                    row,
                    mode,
                )
            {
                self.input(SshInput::Data(bytes), cx);
                self.last_mouse_cell_report = Some((col, row));
                return;
            }
        }

        // Selection drag
        if self.selection.selecting && pressed_btn == Some(terminal_mouse::MouseButton::Left) {
            self.selection.scroll_delta = if ev.position.y < bounds.origin.y {
                Some(1)
            } else if ev.position.y > bounds.origin.y + bounds.size.height {
                Some(-1)
            } else {
                None
            };

            if self.selection.scroll_task.is_none() && self.selection.scroll_delta.is_some() {
                self.selection.scroll_task = Some(self.start_scrolling_task(cx))
            } else if self.selection.scroll_delta.is_none() {
                self.selection.scroll_task = None;
            }

            let (location, side) = self.get_grid_point_and_size(ev.position, bounds.origin);
            if let Some(selection) = self.term.as_mut().and_then(|t| t.selection.as_mut()) {
                selection.update(location, side);
                cx.notify();
            }
            return;
        }
    }

    pub(crate) fn handle_mouse_up(
        &mut self,
        ev: &gpui::MouseUpEvent,
        bounds: &gpui::Bounds<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(btn) = terminal_mouse::button_conv(ev.button) else {
            return;
        };
        let b = btn.bit();
        if self.mouse_pressed_mask & b == 0 {
            return;
        }
        self.mouse_pressed_mask &= !b;

        if let Some(term) = self.term.as_ref() {
            let mode = *term.mode();

            let (col, row) = self.point_to_cell(ev.position, bounds.origin);

            if let Some(bytes) = terminal_mouse::encode(
                terminal_mouse::MouseEvent::Release(btn),
                &ev.modifiers,
                col,
                row,
                mode,
            ) {
                self.input(SshInput::Data(bytes), cx);
            }
        }

        if self.selection.selecting && btn == terminal_mouse::MouseButton::Left {
            self.selection.selecting = false;
            self.selection.scroll_task = None;
            if let Some(term) = self.term.as_mut() {
                if term.selection.as_ref().map_or(false, |s| s.is_empty()) {
                    term.selection = None;
                }
            }
            cx.notify();
        }
    }

    /// Прокручивает display терминала
    fn scroll(&mut self, scroll: Scroll, cx: &mut Context<Self>) {
        let Some(term) = &mut self.term else { return };
        let old = term.grid().display_offset();
        term.scroll_display(scroll);
        if term.grid().display_offset() != old {
            cx.notify();
        }
    }

    /// Обрабатывает события из SSH
    fn apply(&mut self, events: Vec<SshEvent>, cx: &mut Context<Self>) {
        for ev in events {
            match ev {
                SshEvent::Connected => {
                    let config = alacritty_terminal::term::Config {
                        scrolling_history: 10_000,
                        default_cursor_style: CursorStyle {
                            blinking: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    let (term_events_tx, term_events_rx) = std::sync::mpsc::channel();

                    self.term_events_rx = Some(term_events_rx);
                    self.processor = alacritty_terminal::vte::ansi::Processor::new();
                    self.term = Some(alacritty_terminal::term::Term::new(
                        config,
                        &self.term_size,
                        GpuiEventProxy { term_events_tx },
                    ));
                    self.status = TabStatus::Connected;

                    self.resize(self.term_size.cols, self.term_size.lines, cx);
                    self.blink_task = Some(self.start_blink_task(cx));

                    cx.notify();
                }
                SshEvent::Verification {
                    host,
                    port,
                    key_type,
                    fingerprint,
                    status,
                    resp_tx,
                } => {
                    self.pending = Some(PendingRequest::Verification(VerificationRequest {
                        host,
                        port,
                        key_type,
                        fingerprint,
                        status,
                        resp_tx,
                    }));
                    self.status = TabStatus::Connecting;
                    cx.notify();
                }
                SshEvent::KeyboardInteractiveRequest {
                    name,
                    instruction,
                    prompts,
                    resp_tx,
                } => {
                    let fields = prompts
                        .iter()
                        .map(|p| PromptField {
                            label: SharedString::from(p.prompt.clone()),
                            input: cx.new(|cx| TextInput::new(cx, "Введите ответ...", !p.echo)),
                        })
                        .collect();

                    self.pending = Some(PendingRequest::Interactive(InteractiveRequest {
                        name,
                        instruction,
                        fields,
                        resp_tx,
                    }));
                    self.status = TabStatus::Connecting;
                    cx.notify();
                }
                SshEvent::Output(bytes) => {
                    if let Some(term) = &mut self.term {
                        self.processor.advance(term, &bytes);
                        self.drain_term_events(cx);
                        self.cursor_show = true;
                        self.last_output = Instant::now();
                        cx.notify();
                    }
                }
                SshEvent::ExitStatus(code) => {
                    if let Some(term) = &mut self.term
                        && !matches!(self.status, TabStatus::Closed)
                    {
                        let msg = format!("\r\n\x1b[2m[exit status {}]\x1b[0m\r\n", code);
                        self.processor.advance(term, msg.as_bytes());
                    }

                    self.finish(TabStatus::Closed, cx);
                    cx.notify();
                }
                SshEvent::Close | SshEvent::ExitSignal { .. } => {
                    if let Some(term) = &mut self.term
                        && !matches!(self.status, TabStatus::Closed)
                    {
                        let msg = "\r\n\x1b[2m[Closed]\x1b[0m\r\n";
                        self.processor.advance(term, msg.as_bytes());
                    }

                    self.finish(TabStatus::Closed, cx);
                    cx.notify();
                }
                SshEvent::Error(err) => {
                    if let Some(term) = &mut self.term
                        && !matches!(self.status, TabStatus::Closed)
                    {
                        let msg_start = "\r\n\x1b[1;31m[Error: ";
                        let msg_end = "]\x1b[0m\r\n";
                        self.processor.advance(term, msg_start.as_bytes());
                        self.processor.advance(term, err.as_bytes());
                        self.processor.advance(term, msg_end.as_bytes());
                    }

                    self.finish(TabStatus::Failed, cx);
                    cx.notify();
                }
            }
        }
    }

    /// Обрабатывает события из alacrity_terminal
    fn drain_term_events(&mut self, cx: &mut Context<Self>) {
        let mut events = Vec::new();
        if let Some(rx) = &mut self.term_events_rx {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        for ev in events {
            match ev {
                Event::PtyWrite(text) => {
                    self.input(SshInput::Data(text.into_bytes()), cx);
                }
                Event::TextAreaSizeRequest(fmt) => {
                    let ws = alacritty_terminal::event::WindowSize {
                        num_cols: self.term_size.cols as u16,
                        num_lines: self.term_size.lines as u16,
                        cell_width: 0,
                        cell_height: 0,
                    };

                    self.input(SshInput::Data(fmt(ws).into_bytes()), cx);
                }
                Event::ColorRequest(idx, fmt) => {
                    let rgb =
                        self.term
                            .as_ref()
                            .and_then(|t| t.colors()[idx])
                            .unwrap_or(match idx {
                                257 => Rgb {
                                    r: 0x1e,
                                    g: 0x1e,
                                    b: 0x1e,
                                },
                                _ => alacritty_terminal::vte::ansi::Rgb {
                                    r: 0xff,
                                    g: 0xff,
                                    b: 0xff,
                                },
                            });

                    self.input(SshInput::Data(fmt(rgb).into_bytes()), cx);
                }
                Event::ClipboardLoad(_, fmt) => {
                    let text = cx
                        .read_from_clipboard()
                        .and_then(|i| i.text())
                        .unwrap_or_default();
                    self.input(SshInput::Data(fmt(&text).into_bytes()), cx);
                }
                Event::ClipboardStore(_, text) => {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                }
                Event::CursorBlinkingChange => cx.notify(),
                Event::Title(_) => {}
                Event::ResetTitle => {}
                Event::Bell => {}
                Event::Wakeup | Event::MouseCursorDirty => {}
                Event::Exit | Event::ChildExit(_) => {}
            }
        }
    }

    /// Отправляет введенные пользователем данные в окне интерактивной авторизации
    fn submit_interactive(&mut self, cx: &mut Context<Self>) {
        if let Some(PendingRequest::Interactive(req)) = self.pending.take() {
            let answers = req.fields.iter().map(|f| f.input.read(cx).text()).collect();
            if let Err(user_input) = req.resp_tx.send(answers) {
                log::warn!("Не удалось отправить ввод пользователя: {:?}", user_input);
            }
            cx.notify();
        }
    }

    /// Отклоняет запрос с интерактивной авторизацией
    fn cancel_interactive(&mut self, cx: &mut Context<Self>) {
        if let Some(PendingRequest::Interactive(InteractiveRequest { resp_tx, .. })) =
            self.pending.take()
        {
            drop(resp_tx);
            cx.notify();
        }
    }

    /// Отвечает на верификацию подключения
    fn respond_verification(&mut self, accept: bool, cx: &mut Context<Self>) {
        if let Some(PendingRequest::Verification(req)) = self.pending.take() {
            if let Err(user_input) = req.resp_tx.send(accept) {
                log::warn!(
                    "Не удалось отправить подтверждение пользователя: {}",
                    user_input
                );
            }
            cx.notify();
        }
    }

    /// Изменяет размер терминала и отправляет запрос в ssh
    pub fn resize(&mut self, cols: usize, lines: usize, cx: &mut Context<Self>) {
        if cols == self.term_size.cols && lines == self.term_size.lines {
            return;
        }

        self.term_size.cols = cols.max(1);
        self.term_size.lines = lines.max(1);

        if let Some(term) = &mut self.term {
            term.resize(self.term_size);
        }
        self.input(
            SshInput::Resize {
                cols: self.term_size.cols.min(u16::MAX as usize) as u16,
                lines: self.term_size.lines.min(u16::MAX as usize) as u16,
            },
            cx,
        );
        self.drain_term_events(cx);
        cx.notify();
    }

    /// Проверяет открыто ли модальное окно поверх терминала
    #[inline]
    pub fn modal_is_open(&self) -> bool {
        self.pending.is_some()
    }

    /// Проверяет, кликнул ли пользователь на ползунок scrollbar и устанавливает
    /// координату Y клика относительно ползунка. В ином случае устанавливает координаты Y
    /// посередине ползунка и вызывает прокрутку терминала  до этой точки
    pub(crate) fn scrollbar_pressed(
        &mut self,
        mouse_pos: &gpui::Point<gpui::Pixels>,
        sb: ScrollbarGeometry,
        cx: &mut Context<Self>,
    ) {
        if sb.thumb.contains(mouse_pos) {
            self.scrollbar_drag = Some(f32::from(mouse_pos.y) - f32::from(sb.thumb.origin.y))
        } else {
            self.scrollbar_drag = Some(f32::from(sb.thumb.size.height) / 2.0);
            self.scrollbar_dragged(mouse_pos, sb, cx);
        }
        cx.notify();
    }

    /// Если пользователь "переносит" ползунок, передвигает его вслед за позицией мыши,
    /// сохраняя координату Y мыши относительно ползунка
    pub(crate) fn scrollbar_dragged(
        &mut self,
        mouse_pos: &gpui::Point<gpui::Pixels>,
        sb: ScrollbarGeometry,
        cx: &mut Context<Self>,
    ) {
        let Some(grab) = self.scrollbar_drag else {
            return;
        };
        let travel = f32::from(sb.track.size.height) - f32::from(sb.thumb.size.height);
        if travel <= 0.0 {
            return;
        }

        let Some((history, cur)) = self
            .term
            .as_ref()
            .map(|t| (t.grid().history_size(), t.grid().display_offset()))
        else {
            return;
        };

        let rel = (f32::from(mouse_pos.y) - grab - f32::from(sb.track.origin.y)).clamp(0.0, travel);
        let target = (((1.0 - rel / travel) * history as f32).round() as usize).min(history);
        if target != cur {
            self.scroll(Scroll::Delta(target as i32 - cur as i32), cx);
        }
    }

    /// "Отпускает" перенос ползунка сбрасываю сохраненную координату Y
    pub(crate) fn scrollbar_released(&mut self, cx: &mut Context<Self>) {
        if self.scrollbar_drag.take().is_some() {
            cx.notify();
        }
    }

    /// Устанавливает выделение scrollbar и обновляет терминал
    pub(crate) fn set_scrollbar_hover(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.scrollbar_hover != hovered {
            self.scrollbar_hover = hovered;
            cx.notify();
        }
    }
}

pub struct TerminalTabView {
    tab: Entity<TerminalTab>,
    focus_handle: gpui::FocusHandle,
}

impl TerminalTabView {
    pub fn new(tab: Entity<TerminalTab>, cx: &mut Context<Self>) -> Self {
        Self {
            tab,
            focus_handle: cx.focus_handle(),
        }
    }

    /// Рендерит окно с подтверждением подключения
    fn render_verification_modal(&self, req: &VerificationRequest) -> gpui::AnyElement {
        let accept_tab = self.tab.clone();
        let reject_tab = self.tab.clone();

        let status_text = match &req.status {
            HostKeyStatus::NewHost => "новый хост".to_string(),
            HostKeyStatus::Certificate => "сертификат".to_string(),
            HostKeyStatus::KeyChanged => "КЛЮЧ ИЗМЕНЕН!".to_string(),
            HostKeyStatus::Error(err) => format!("Ошибка проверки хоста: {err}"),
        };

        modal_shell(
            div()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(
                    div()
                        .text_xl()
                        .text_color(rgb(0xffffff))
                        .child("Проверка ключа хоста"),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xcccccc))
                        .child(format!("Хост: {}:{}", req.host, req.port)),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xcccccc))
                        .child(format!("Тип ключа: {} ({})", req.key_type, status_text)),
                )
                .child(
                    div()
                        .p(px(10.0))
                        .rounded(px(6.0))
                        .bg(rgb(0x1e1e1e))
                        .font_family("monospace")
                        .text_sm()
                        .text_color(rgb(0xffffff))
                        .child(req.fingerprint.clone()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xcccccc))
                        .child("Доверять этому ключу?"),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.0))
                        .mt(px(10.0))
                        .child(button(
                            "cancel",
                            "Отклонить",
                            0x6e3030,
                            move |_, _, cx| {
                                reject_tab.update(cx, |t, cx| t.respond_verification(false, cx))
                            },
                        ))
                        .child(button(
                            "submit",
                            "Доверять",
                            0x2f5e2f,
                            move |_, _, cx| {
                                accept_tab.update(cx, |t, cx| t.respond_verification(true, cx));
                            },
                        )),
                ),
        )
        .into_any_element()
    }

    /// Рендерит окно с интерактивной аутентификацией
    fn render_interactive_modal(&self, req: &InteractiveRequest) -> gpui::AnyElement {
        let submit_tab = self.tab.clone();
        let cancel_tab = self.tab.clone();
        let keys_tab = self.tab.clone();

        let fields = req.fields.iter().map(|f| {
            div().flex().flex_col().gap(px(4.0)).child(
                div()
                    .text_sm()
                    .text_color(rgb(0xcccccc))
                    .child(f.label.clone())
                    .child(f.input.clone()),
            )
        });

        modal_shell(
            div().flex().flex_col().gap(px(12.0)).child(
                div()
                    .text_xl()
                    .text_color(rgb(0xffffff))
                    .child(if req.name.is_empty() {
                        "Аутентификация".to_string()
                    } else {
                        req.name.clone()
                    })
                    .child(
                        div()
                            .mt(px(12.0))
                            .text_sm()
                            .text_color(rgb(0xcccccc))
                            .child(req.instruction.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.0))
                            .mt(px(12.0))
                            .children(fields),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.0))
                            .mt(px(10.0))
                            .child(button(
                                "cancel",
                                "Отмена",
                                0x3d3d3d,
                                move |_, _, cx| {
                                    cancel_tab.update(cx, |t, cx| t.cancel_interactive(cx))
                                },
                            ))
                            .child(button(
                                "submit",
                                "Продолжить",
                                0x2f5e2f,
                                move |_, _, cx| {
                                    submit_tab.update(cx, |t, cx| t.submit_interactive(cx));
                                },
                            )),
                    ),
            ),
        )
        .on_key_down(move |ev, _, cx| match ev.keystroke.key.as_str() {
            "enter" => keys_tab.update(cx, |t, cx| t.submit_interactive(cx)),
            "escape" => keys_tab.update(cx, |t, cx| t.cancel_interactive(cx)),
            _ => {}
        })
        .into_any_element()
    }

    /// Рендерит окно с терминалом
    fn render_terminal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.tab.clone();
        let keydown_tab = self.tab.clone();
        let view = cx.entity();
        let focus_handle = self.focus_handle.clone();

        div()
            .size_full()
            .track_focus(&self.focus_handle)
            .on_key_down(move |ev, window, cx| {
                if ev.keystroke.modifiers.shift {
                    let scroll = match ev.keystroke.key.as_str() {
                        "pageup" => Some(Scroll::PageUp),
                        "pagedown" => Some(Scroll::PageDown),
                        "home" => Some(Scroll::Top),
                        "end" => Some(Scroll::Bottom),
                        _ => None,
                    };
                    if let Some(scroll) = scroll {
                        keydown_tab.update(cx, |tab, cx| tab.scroll(scroll, cx));
                        cx.stop_propagation();
                        window.prevent_default();
                        return;
                    }
                }

                let seq = keydown_tab
                    .read(cx)
                    .term
                    .as_ref()
                    .and_then(|t| keystroke_esc_map(&ev.keystroke, t.mode()));

                if let Some(seq) = seq {
                    let bytes = seq.into_owned().into_bytes();
                    keydown_tab.update(cx, |tab, cx| tab.input(SshInput::Data(bytes), cx));
                    cx.stop_propagation();
                    window.prevent_default();
                }
            })
            .p(px(TERMINAL_PADDING))
            .child(
                gpui::canvas(
                    move |b, w, cx| {
                        tab.update(cx, |tab, _cx| tab.term_bouds = b);
                        build_layout(&tab, b, w, cx)
                    },
                    move |bounds, layout, window, cx| {
                        window.handle_input(
                            &focus_handle,
                            gpui::ElementInputHandler::new(bounds, view.clone()),
                            cx,
                        );
                        paint_layout(bounds, layout, &focus_handle, window, cx);
                    },
                )
                .size_full(),
            )
    }
}

impl gpui::Render for TerminalTabView {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> impl gpui::IntoElement {
        let tab = self.tab.read(cx);

        let modal = match &tab.pending {
            Some(PendingRequest::Interactive(req)) => Some(self.render_interactive_modal(req)),
            Some(PendingRequest::Verification(req)) => Some(self.render_verification_modal(req)),
            _ => None,
        };

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_terminal(cx))
            .children(modal)
    }
}

impl gpui::EntityInputHandler for TerminalTabView {
    fn text_for_range(
        &mut self,
        _range: std::ops::Range<usize>,
        _adjusted_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut gpui::Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut gpui::Window,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::UTF16Selection> {
        Some(gpui::UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut gpui::Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _window: &mut gpui::Window, _cx: &mut Context<Self>) {}

    fn replace_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        text: &str,
        _window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if text.is_empty() {
            return;
        }
        let bytes = text.as_bytes().to_vec();
        self.tab.update(cx, |tab, cx| {
            if !matches!(tab.status, TabStatus::Connected) || tab.pending.is_some() {
                return;
            };
            tab.input(SshInput::Data(bytes), cx);
        })
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        _new_text: &str,
        _new_selected_range: Option<std::ops::Range<usize>>,
        _window: &mut gpui::Window,
        _cx: &mut Context<Self>,
    ) {
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        element_bounds: gpui::Bounds<gpui::Pixels>,
        _window: &mut gpui::Window,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        Some(gpui::Bounds::new(
            element_bounds.origin,
            gpui::size(px(0.0), px(18.0)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui::Point<gpui::Pixels>,
        _window: &mut gpui::Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// Запускает сессию для указанного окна терминала
pub fn ensure_session(
    tb: &Entity<Workspace>,
    i: usize,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    let tab = tb.read(cx).tabs[i].tab.clone();
    if tab.read(cx).task.is_some() {
        return;
    }

    let (tx, mut rx) = tokio::sync::mpsc::channel::<SshEvent>(1024);

    let params = SshParams {
        host: "192.168.0.127".to_string(),
        port: 22,
        user: "user".to_string(),
        // password: Some("123".to_string()),
        password: None,
        private_key_path: None,
        private_key_passphrase: None,
        known_hosts_path: None,
    };
    let (task, input_tx) = spawn_session(params, tx);

    tab.update(cx, |t, cx| {
        t.init(task, input_tx);
        cx.notify();
    });

    // Создаём foreground-задачу для получения данных от сервера
    let weak_ref = tab.downgrade();
    window
        .spawn(cx, async move |cx| {
            let tab = weak_ref.clone();

            while let Some(first) = rx.recv().await {
                println!("Получили задачу из SSH");

                let mut batch = Vec::with_capacity(256);
                batch.push(first);

                while batch.len() < 256 {
                    match rx.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(_) => break,
                    }
                }

                let ok = tab.update(cx, |tab, cx| tab.apply(batch, cx)).is_ok();

                if !ok {
                    log::warn!("pump: вкладка удалена");
                    break; // Окно закрыто
                }
            }
            println!("ВСЕ!");

            tab.update(cx, |tab, _cx| tab.task = None)
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::index::{Column, Line};
    use russh::keys::ssh_encoding::bytes::Bytes;

    use super::*;

    fn setup_tab_with_mock_ssh(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<TerminalTab>, mpsc::Receiver<SshInput>) {
        let (ssh_tx, ssh_rx) = mpsc::channel(100);
        let (unbounded_tx, mut unbounded_rx) = tokio::sync::mpsc::unbounded_channel::<SshInput>();

        std::thread::spawn(move || {
            while let Some(msg) = unbounded_rx.blocking_recv() {
                let _ = ssh_tx.try_send(msg);
            }
        });

        let tab = cx.new(|cx| {
            let mut t = TerminalTab::new(14.0, "JetBrains Mono", cx);
            t.status = TabStatus::Connecting;
            t.ssh_tx = Some(unbounded_tx);
            t
        });

        (tab, ssh_rx)
    }

    #[gpui::test]
    fn test_terminal_tab_apply_events(cx: &mut gpui::TestAppContext) {
        let tab = cx.new(|cx| TerminalTab::new(14.0, "JetBrains Mono", cx));

        tab.update(cx, |tab, cx| {
            tab.apply(vec![SshEvent::Connected], cx);

            // Проверяем инициализацию
            assert!(matches!(tab.status, TabStatus::Connected));
            assert!(tab.term.is_some());
            assert!(tab.blink_task.is_some());

            let output = b"hello\r\nworld";
            tab.apply(vec![SshEvent::Output(output.to_vec().into())], cx);

            // Проверяем корректную обработку вывода
            let term = tab.term.as_ref().unwrap();
            assert_eq!(term.grid()[Line(0)][Column(0)].c, 'h');
            assert_eq!(term.grid()[Line(0)][Column(1)].c, 'e');
            assert_eq!(term.grid()[Line(1)][Column(0)].c, 'w');

            // Проверяем сброс таймера курсора
            assert!(tab.cursor_show);
            assert!(tab.last_output.elapsed().as_millis() < 100);
        });
    }

    #[gpui::test]
    fn test_apply_exit_and_error_events(cx: &mut gpui::TestAppContext) {
        let tab = cx.new(|cx| TerminalTab::new(14.0, "JetBrains Mono", cx));

        tab.update(cx, |tab, cx| {
            tab.apply(vec![SshEvent::Connected], cx);
            tab.apply(vec![SshEvent::ExitStatus(42)], cx);
            assert!(matches!(tab.status, TabStatus::Closed));

            tab.apply(vec![SshEvent::Connected], cx);
            tab.apply(vec![SshEvent::Error("Connection refused".into())], cx);
            assert!(matches!(tab.status, TabStatus::Failed));
        });
    }

    #[gpui::test]
    fn test_verification_request_flow(cx: &mut gpui::TestAppContext) {
        let tab = cx.new(|cx| TerminalTab::new(14.0, "JetBrains Mono", cx));

        let (resp_tx, _resp_rx) = tokio::sync::oneshot::channel();
        let verification_event = SshEvent::Verification {
            host: "127.0.0.1".into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            fingerprint: "SHA256:abc".into(),
            status: crate::ssh::HostKeyStatus::NewHost,
            resp_tx,
        };

        tab.update(cx, |tab, cx| {
            tab.apply(vec![verification_event], cx);

            assert!(matches!(tab.pending, Some(PendingRequest::Verification(_))));
            assert!(matches!(tab.status, TabStatus::Connecting));

            tab.respond_verification(true, cx);

            assert!(tab.pending.is_none());
        });
    }

    #[gpui::test]
    fn test_interactive_request_flow(cx: &mut gpui::TestAppContext) {
        let tab = cx.new(|cx| TerminalTab::new(14.0, "JetBrains Mono", cx));

        let (resp_tx, _resp_rx) = tokio::sync::oneshot::channel();
        let interactive_event = SshEvent::KeyboardInteractiveRequest {
            name: "2FA".into(),
            instruction: "Enter code".into(),
            prompts: vec![russh::client::Prompt {
                prompt: "Code: ".into(),
                echo: false,
            }],
            resp_tx,
        };

        tab.update(cx, |tab, cx| {
            tab.apply(vec![interactive_event], cx);

            assert!(matches!(tab.pending, Some(PendingRequest::Interactive(_))));
            assert!(matches!(tab.status, TabStatus::Connecting));

            tab.cancel_interactive(cx);

            assert!(tab.pending.is_none());
        });
    }

    #[gpui::test]
    fn test_resize_triggers_ssh_input(cx: &mut gpui::TestAppContext) {
        let (tab, mut ssh_rx) = setup_tab_with_mock_ssh(cx);

        tab.update(cx, |tab, cx| {
            tab.resize(120, 40, cx);

            assert_eq!(tab.term_size.cols, 120);
            assert_eq!(tab.term_size.lines, 40);

            let _ = std::thread::sleep(Duration::from_millis(300));
            let ssh_msg = ssh_rx.try_recv().unwrap();

            match ssh_msg {
                SshInput::Resize { cols, lines } => {
                    assert_eq!(cols, 120);
                    assert_eq!(lines, 40);
                }
                _ => panic!("Ожидался SshInput::Resize"),
            }
        });
    }

    #[gpui::test]
    fn test_view_key_down_sends_data(cx: &mut gpui::TestAppContext) {
        let (tab, mut ssh_rx) = setup_tab_with_mock_ssh(cx);

        tab.update(cx, |tab, cx| {
            tab.apply(vec![SshEvent::Connected], cx);
        });

        let window = cx
            .update(|cx| {
                cx.open_window(Default::default(), |_, cx| {
                    cx.new(|cx| TerminalTabView::new(tab.clone(), cx))
                })
            })
            .unwrap();

        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        let view = window.root(&mut cx).unwrap();
        let focus_handle = view.read_with(&cx, |view, _| view.focus_handle.clone());

        cx.update(|window, _cx| {
            window.activate_window();
            window.focus(&focus_handle);
        });

        // Resize
        let _ = ssh_rx.try_recv().unwrap();

        cx.simulate_keystrokes("a");

        let ssh_msg = ssh_rx.try_recv().unwrap();

        match ssh_msg {
            SshInput::Data(data) => {
                assert_eq!(data, b"a")
            }
            _ => panic!("Ожидался SshInput::Data(b\"a\") - {:?}", ssh_msg),
        }
    }

    #[gpui::test]
    fn test_view_scroll_wheel_data(cx: &mut gpui::TestAppContext) {
        let (tab, mut ssh_rx) = setup_tab_with_mock_ssh(cx);

        tab.update(cx, |tab, cx| {
            tab.apply(vec![SshEvent::Connected], cx);

            // \x1b[?1006h включает SGR Mouse Mode, \x1b[?1000h включает базовый Mouse Reporting
            tab.apply(
                vec![SshEvent::Output(Bytes::from_static(
                    b"\x1b[?1006h\x1b[?1000h",
                ))],
                cx,
            );
        });

        let window_options = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                origin: gpui::Point::new(gpui::Pixels::from(0.0), gpui::Pixels::from(0.0)),
                size: gpui::Size::new(gpui::Pixels::from(800.0), gpui::Pixels::from(600.0)),
            })),
            ..Default::default()
        };
        let window = cx
            .update(|cx| {
                cx.open_window(window_options, |_, cx| {
                    cx.new(|cx| TerminalTabView::new(tab.clone(), cx))
                })
            })
            .unwrap();

        let mut visual_cx = gpui::VisualTestContext::from_window(window.into(), cx);
        let view = window.root(&mut visual_cx).unwrap();
        let focus_handle = view.read_with(&visual_cx, |view, _| view.focus_handle.clone());

        visual_cx.update(|window, _cx| {
            window.activate_window();
            window.focus(&focus_handle);
        });

        cx.run_until_parked();

        // Resize
        let _ = ssh_rx.try_recv().expect("Ожидался начальный Resize");

        let event = gpui::ScrollWheelEvent {
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::Point::new(
                gpui::Pixels::from(0.0),
                gpui::Pixels::from(30.0),
            )),
            modifiers: gpui::Modifiers::default(),
            ..Default::default()
        };
        let event_with_shift = gpui::ScrollWheelEvent {
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::Point::new(
                gpui::Pixels::from(0.0),
                gpui::Pixels::from(30.0),
            )),
            modifiers: gpui::Modifiers::shift(),
            ..Default::default()
        };

        // Тест с shift
        visual_cx.simulate_event(event_with_shift);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let ssh_msg = ssh_rx.try_recv();

        assert!(
            ssh_msg.is_err(),
            "Ожидалось Err(Empty), получено: {:?}",
            ssh_msg
        );

        // Тест отправки данных
        visual_cx.simulate_event(event);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let ssh_msg = ssh_rx
            .try_recv()
            .expect("Ожидалось сообщение в SSH при скролле в mouse mode");

        match ssh_msg {
            SshInput::Data(data) => {
                let data_str = String::from_utf8_lossy(&data);
                assert!(
                    data_str.starts_with("\x1b"),
                    "Ожидалась SGR последовательность, получена: {}",
                    data_str
                );
            }
            _ => panic!("Ожидался SshInput::Data, получено: {:?}", ssh_msg),
        }
    }

    #[gpui::test]
    fn test_view_mouse_selection(cx: &mut gpui::TestAppContext) {
        let (tab, mut ssh_rx) = setup_tab_with_mock_ssh(cx);

        tab.update(cx, |tab, cx| {
            tab.apply(vec![SshEvent::Connected], cx);
        });

        let window_options = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                origin: gpui::Point::new(gpui::Pixels::from(0.0), gpui::Pixels::from(0.0)),
                size: gpui::Size::new(gpui::Pixels::from(300.0), gpui::Pixels::from(300.0)),
            })),
            ..Default::default()
        };
        let window = cx
            .update(|cx| {
                cx.open_window(window_options, |_, cx| {
                    cx.new(|cx| TerminalTabView::new(tab.clone(), cx))
                })
            })
            .unwrap();

        let mut visual_cx = gpui::VisualTestContext::from_window(window.into(), cx);
        let view = window.root(&mut visual_cx).unwrap();
        let focus_handle = view.read_with(&visual_cx, |view, _| view.focus_handle.clone());

        visual_cx.update(|window, _cx| {
            window.activate_window();
            window.focus(&focus_handle);
        });

        cx.run_until_parked();

        // Resize
        let _ = ssh_rx.try_recv().expect("Ожидался начальный Resize");

        let event = gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            modifiers: gpui::Modifiers::default(),
            click_count: 2,
            ..Default::default()
        };

        // Тест отправки данных
        visual_cx.simulate_event(event);

        tab.update(cx, |tab, _cx| {
            let selection = tab.term.as_ref().unwrap().selection.clone();
            assert_eq!(
                selection.unwrap().ty,
                SelectionType::Semantic,
                "Ожидалось семантическое выделение при 'click_count = 2'"
            );
        });

        let event = gpui::MouseMoveEvent {
            pressed_button: Some(gpui::MouseButton::Left),
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            modifiers: gpui::Modifiers::default(),
        };

        // Тест отправки данных
        visual_cx.simulate_event(event);

        tab.update(cx, |tab, _cx| {
            let selection = tab.term.as_ref().unwrap().selection.clone();
            assert_eq!(
                selection.unwrap().ty,
                SelectionType::Semantic,
                "Ожидалось семантическое выделение при 'MouseMoveEvent'"
            );
        });

        let event = gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            modifiers: gpui::Modifiers::default(),
            ..Default::default()
        };

        // Тест отправки данных
        visual_cx.simulate_event(event);

        tab.update(cx, |tab, _cx| {
            let selection = tab.term.as_ref().unwrap().selection.clone();
            assert!(
                !tab.selection.selecting,
                "Ожидалось отсутствие аткивного выделения после 'MouseUpEvent'"
            );
            assert_eq!(
                selection.unwrap().ty,
                SelectionType::Semantic,
                "После 'MouseUpEvent' выделения должно было остаться"
            );
        });
    }

    #[gpui::test]
    fn test_view_mouse_down_data(cx: &mut gpui::TestAppContext) {
        let (tab, mut ssh_rx) = setup_tab_with_mock_ssh(cx);

        tab.update(cx, |tab, cx| {
            tab.apply(vec![SshEvent::Connected], cx);

            // \x1b[?1006h включает SGR Mouse Mode, \x1b[?1000h включает базовый Mouse Reporting
            tab.apply(
                vec![SshEvent::Output(Bytes::from_static(
                    b"\x1b[?1006h\x1b[?1000h",
                ))],
                cx,
            );
        });

        let window_options = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                origin: gpui::Point::new(gpui::Pixels::from(0.0), gpui::Pixels::from(0.0)),
                size: gpui::Size::new(gpui::Pixels::from(300.0), gpui::Pixels::from(300.0)),
            })),
            ..Default::default()
        };
        let window = cx
            .update(|cx| {
                cx.open_window(window_options, |_, cx| {
                    cx.new(|cx| TerminalTabView::new(tab.clone(), cx))
                })
            })
            .unwrap();

        let mut visual_cx = gpui::VisualTestContext::from_window(window.into(), cx);
        let view = window.root(&mut visual_cx).unwrap();
        let focus_handle = view.read_with(&visual_cx, |view, _| view.focus_handle.clone());

        visual_cx.update(|window, _cx| {
            window.activate_window();
            window.focus(&focus_handle);
        });

        cx.run_until_parked();

        // Resize
        let _ = ssh_rx.try_recv().expect("Ожидался начальный Resize");

        let event = gpui::MouseDownEvent {
            button: gpui::MouseButton::Right,
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            modifiers: gpui::Modifiers::default(),
            ..Default::default()
        };
        let event_with_shift = gpui::MouseDownEvent {
            button: gpui::MouseButton::Right,
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            modifiers: gpui::Modifiers::shift(),
            ..Default::default()
        };

        // Тест с shift
        visual_cx.simulate_event(event_with_shift);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let ssh_msg = ssh_rx.try_recv();

        assert!(
            ssh_msg.is_err(),
            "Ожидалось Err(Empty), получено: {:?}",
            ssh_msg
        );

        // Тест отправки данных
        visual_cx.simulate_event(event);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let ssh_msg = ssh_rx
            .try_recv()
            .expect("Ожидалось сообщение в SSH при скролле в mouse mode");

        match ssh_msg {
            SshInput::Data(data) => {
                let data_str = String::from_utf8_lossy(&data);
                assert!(
                    data_str.starts_with("\x1b"),
                    "Ожидалась SGR последовательность, получена: {}",
                    data_str
                );
            }
            _ => panic!("Ожидался SshInput::Data, получено: {:?}", ssh_msg),
        }
    }

    #[gpui::test]
    fn test_view_mouse_up_data(cx: &mut gpui::TestAppContext) {
        let (tab, mut ssh_rx) = setup_tab_with_mock_ssh(cx);

        tab.update(cx, |tab, cx| {
            tab.apply(vec![SshEvent::Connected], cx);

            // \x1b[?1006h включает SGR Mouse Mode, \x1b[?1000h включает базовый Mouse Reporting
            tab.apply(
                vec![SshEvent::Output(Bytes::from_static(
                    b"\x1b[?1006h\x1b[?1000h",
                ))],
                cx,
            );
        });

        let window_options = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                origin: gpui::Point::new(gpui::Pixels::from(0.0), gpui::Pixels::from(0.0)),
                size: gpui::Size::new(gpui::Pixels::from(300.0), gpui::Pixels::from(300.0)),
            })),
            ..Default::default()
        };
        let window = cx
            .update(|cx| {
                cx.open_window(window_options, |_, cx| {
                    cx.new(|cx| TerminalTabView::new(tab.clone(), cx))
                })
            })
            .unwrap();

        let mut visual_cx = gpui::VisualTestContext::from_window(window.into(), cx);
        let view = window.root(&mut visual_cx).unwrap();
        let focus_handle = view.read_with(&visual_cx, |view, _| view.focus_handle.clone());

        visual_cx.update(|window, _cx| {
            window.activate_window();
            window.focus(&focus_handle);
        });

        cx.run_until_parked();

        // Resize
        let _ = ssh_rx.try_recv().expect("Ожидался начальный Resize");

        let down_event = gpui::MouseDownEvent {
            button: gpui::MouseButton::Right,
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            modifiers: gpui::Modifiers::default(),
            ..Default::default()
        };
        let up_event = gpui::MouseUpEvent {
            button: gpui::MouseButton::Right,
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            modifiers: gpui::Modifiers::default(),
            ..Default::default()
        };
        // Тест без предварительного нажатия
        visual_cx.simulate_event(up_event.clone());
        std::thread::sleep(std::time::Duration::from_millis(200));
        let ssh_msg = ssh_rx.try_recv();

        assert!(
            ssh_msg.is_err(),
            "Ожидалось Err(Empty), получено: {:?}",
            ssh_msg
        );

        // Тест отправки данных
        visual_cx.simulate_event(down_event);
        visual_cx.simulate_event(up_event);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let ssh_msg = ssh_rx
            .try_recv()
            .expect("Ожидалось сообщение в SSH при скролле в mouse mode");

        match ssh_msg {
            SshInput::Data(data) => {
                let data_str = String::from_utf8_lossy(&data);
                assert!(
                    data_str.starts_with("\x1b"),
                    "Ожидалась SGR последовательность, получена: {}",
                    data_str
                );
            }
            _ => panic!("Ожидался SshInput::Data, получено: {:?}", ssh_msg),
        }
    }

    #[gpui::test]
    fn test_view_mouse_move_pressed_data(cx: &mut gpui::TestAppContext) {
        let (tab, mut ssh_rx) = setup_tab_with_mock_ssh(cx);

        tab.update(cx, |tab, cx| {
            tab.apply(vec![SshEvent::Connected], cx);

            // \x1b[?1006h включает SGR Mouse Mode, \x1b[?1002h включает Mouse Drag
            tab.apply(
                vec![SshEvent::Output(Bytes::from_static(
                    b"\x1b[?1006h\x1b[?1002h",
                ))],
                cx,
            );
        });

        let window_options = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                origin: gpui::Point::new(gpui::Pixels::from(0.0), gpui::Pixels::from(0.0)),
                size: gpui::Size::new(gpui::Pixels::from(300.0), gpui::Pixels::from(300.0)),
            })),
            ..Default::default()
        };
        let window = cx
            .update(|cx| {
                cx.open_window(window_options, |_, cx| {
                    cx.new(|cx| TerminalTabView::new(tab.clone(), cx))
                })
            })
            .unwrap();

        let mut visual_cx = gpui::VisualTestContext::from_window(window.into(), cx);
        let view = window.root(&mut visual_cx).unwrap();
        let focus_handle = view.read_with(&visual_cx, |view, _| view.focus_handle.clone());

        visual_cx.update(|window, _cx| {
            window.activate_window();
            window.focus(&focus_handle);
        });

        cx.run_until_parked();

        // Resize
        let _ = ssh_rx.try_recv().expect("Ожидался начальный Resize");

        // Инициализация нажатия
        let event = gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            modifiers: gpui::Modifiers::default(),
            ..Default::default()
        };
        visual_cx.simulate_event(event);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let _ = ssh_rx.try_recv();

        // Тесты MOUSE_DRAG
        let event = gpui::MouseMoveEvent {
            pressed_button: Some(gpui::MouseButton::Left),
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            modifiers: gpui::Modifiers::default(),
            ..Default::default()
        };
        let event_with_shift = gpui::MouseMoveEvent {
            pressed_button: Some(gpui::MouseButton::Left),
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            modifiers: gpui::Modifiers::shift(),
            ..Default::default()
        };

        // Тест с shift
        visual_cx.simulate_event(event_with_shift);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let ssh_msg = ssh_rx.try_recv();

        assert!(
            ssh_msg.is_err(),
            "Ожидалось Err(Empty), получено: {:?}",
            ssh_msg
        );

        // Тест отправки данных
        visual_cx.simulate_event(event);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let ssh_msg = ssh_rx
            .try_recv()
            .expect("Ожидалось сообщение в SSH при скролле в mouse mode");

        match ssh_msg {
            SshInput::Data(data) => {
                let data_str = String::from_utf8_lossy(&data);
                assert!(
                    data_str.starts_with("\x1b"),
                    "Ожидалась SGR последовательность, получена: {}",
                    data_str
                );
            }
            _ => panic!("Ожидался SshInput::Data, получено: {:?}", ssh_msg),
        }
    }

    #[gpui::test]
    fn test_view_mouse_move_data(cx: &mut gpui::TestAppContext) {
        let (tab, mut ssh_rx) = setup_tab_with_mock_ssh(cx);

        tab.update(cx, |tab, cx| {
            tab.apply(vec![SshEvent::Connected], cx);

            // \x1b[?1006h включает SGR Mouse Mode,
            tab.apply(
                vec![SshEvent::Output(Bytes::from_static(b"\x1b[?1006h"))],
                cx,
            );
        });

        let window_options = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                origin: gpui::Point::new(gpui::Pixels::from(0.0), gpui::Pixels::from(0.0)),
                size: gpui::Size::new(gpui::Pixels::from(300.0), gpui::Pixels::from(300.0)),
            })),
            ..Default::default()
        };
        let window = cx
            .update(|cx| {
                cx.open_window(window_options, |_, cx| {
                    cx.new(|cx| TerminalTabView::new(tab.clone(), cx))
                })
            })
            .unwrap();

        let mut visual_cx = gpui::VisualTestContext::from_window(window.into(), cx);
        let view = window.root(&mut visual_cx).unwrap();
        let focus_handle = view.read_with(&visual_cx, |view, _| view.focus_handle.clone());

        visual_cx.update(|window, _cx| {
            window.activate_window();
            window.focus(&focus_handle);
        });

        cx.run_until_parked();

        // Resize
        let _ = ssh_rx.try_recv().expect("Ожидался начальный Resize");

        // Тесты MOUSE_MOTION
        let event = gpui::MouseMoveEvent {
            pressed_button: None,
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            modifiers: gpui::Modifiers::default(),
            ..Default::default()
        };
        let event_with_shift = gpui::MouseMoveEvent {
            pressed_button: None,
            position: gpui::Point::new(gpui::Pixels::from(100.0), gpui::Pixels::from(100.0)),
            modifiers: gpui::Modifiers::shift(),
            ..Default::default()
        };

        // Тест без режима MOUSE_MOTION
        visual_cx.simulate_event(event.clone());
        std::thread::sleep(std::time::Duration::from_millis(200));
        let ssh_msg = ssh_rx.try_recv();

        assert!(
            ssh_msg.is_err(),
            "Ожидалось Err(Empty), получено: {:?}",
            ssh_msg
        );

        tab.update(cx, |tab, cx| {
            // \x1b[?1006h включает SGR Mouse Mode, \x1b[?1003h включает Mouse Motion
            tab.apply(
                vec![SshEvent::Output(Bytes::from_static(
                    b"\x1b[?1006h\x1b[?1003h",
                ))],
                cx,
            );
        });

        // Тест с shift
        visual_cx.simulate_event(event_with_shift);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let ssh_msg = ssh_rx.try_recv();

        assert!(
            ssh_msg.is_err(),
            "Ожидалось Err(Empty), получено: {:?}",
            ssh_msg
        );

        // Тест отправки данных
        visual_cx.simulate_event(event);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let ssh_msg = ssh_rx
            .try_recv()
            .expect("Ожидалось сообщение в SSH при скролле в mouse mode");

        match ssh_msg {
            SshInput::Data(data) => {
                let data_str = String::from_utf8_lossy(&data);
                assert!(
                    data_str.starts_with("\x1b"),
                    "Ожидалась SGR последовательность, получена: {}",
                    data_str
                );
            }
            _ => panic!("Ожидался SshInput::Data, получено: {:?}", ssh_msg),
        }
    }
}
