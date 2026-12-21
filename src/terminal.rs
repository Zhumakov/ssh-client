use std::time::{Duration, Instant};

use alacritty_terminal::{
    event::Event,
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
    terminal_layout::{build_layout, paint_layout},
};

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

struct PromptField {
    label: SharedString,
    input: Entity<TextInput>,
}

struct InteractiveRequest {
    name: String,
    instruction: String,
    fields: Vec<PromptField>,
    resp_tx: tokio::sync::oneshot::Sender<Vec<String>>,
}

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

#[derive(Clone, Copy)]
struct TermSize {
    cols: usize,
    lines: usize,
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

pub struct TerminalTab {
    status: TabStatus,
    pending: Option<PendingRequest>,
    task: Option<JoinHandle<()>>,

    term_size: TermSize,
    pub term: Option<alacritty_terminal::Term<GpuiEventProxy>>,
    processor: alacritty_terminal::vte::ansi::Processor,
    ssh_tx: Option<mpsc::UnboundedSender<SshInput>>,
    term_events_rx: Option<std::sync::mpsc::Receiver<Event>>,

    pub cursor_show: bool,
    last_output: Instant,
    blink_task: Option<gpui::Task<()>>,
}

impl TerminalTab {
    pub fn new() -> Self {
        Self {
            status: TabStatus::Idle,
            pending: None,
            task: None,
            term: None,
            term_size: TermSize {
                cols: 90,
                lines: 30,
            },
            processor: alacritty_terminal::vte::ansi::Processor::new(),
            ssh_tx: None,
            term_events_rx: None,

            cursor_show: true,
            last_output: Instant::now(),
            blink_task: None,
        }
    }

    fn started(&self) -> bool {
        self.task.is_some()
    }

    fn init(&mut self, ssh_task: JoinHandle<()>, ssh_tx: mpsc::UnboundedSender<SshInput>) {
        self.status = TabStatus::Connecting;
        self.task = Some(ssh_task);
        self.ssh_tx = Some(ssh_tx);
    }

    fn finish(&mut self, status: TabStatus, cx: &mut Context<Self>) {
        self.status = status;
        self.pending = None;
        self.ssh_tx = None;
        self.task = None;
        cx.notify();
    }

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

    fn input(&mut self, req: SshInput, _cx: &mut Context<Self>) {
        println!("{:?}", req);
        if let Some(tx) = &self.ssh_tx {
            if let Err(err) = tx.send(req) {
                log::warn!("Не удалось отправить данные UI -> Ssh: {}", err)
            }
        }
    }

    pub fn resize(&mut self, cols: usize, lines: usize, cx: &mut Context<Self>) {
        if cols == self.term_size.cols && lines == self.term_size.lines {
            return;
        }

        let size = TermSize {
            cols: cols.max(1),
            lines: lines.max(1),
        };

        self.term_size = size;
        if let Some(term) = &mut self.term {
            term.resize(size);
        }
        self.input(
            SshInput::Resize {
                cols: size.cols.min(u16::MAX as usize) as u16,
                lines: size.lines.min(u16::MAX as usize) as u16,
            },
            cx,
        );
        self.drain_term_events(cx);
        cx.notify();
    }

    /// Обрабатывает события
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
                Event::Title(t) => {}
                Event::ResetTitle => {}
                Event::Bell => {}
                Event::Wakeup | Event::MouseCursorDirty => {}
                Event::Exit | Event::ChildExit(_) => {}
            }
        }
    }

    fn submit_interactive(&mut self, cx: &mut Context<Self>) {
        if let Some(PendingRequest::Interactive(req)) = self.pending.take() {
            let answers = req.fields.iter().map(|f| f.input.read(cx).text()).collect();
            if let Err(user_input) = req.resp_tx.send(answers) {
                log::warn!("Не удалось отправить ввод пользователя: {:?}", user_input);
            }
            cx.notify();
        }
    }

    fn cancel_interactive(&mut self, cx: &mut Context<Self>) {
        if let Some(PendingRequest::Interactive(InteractiveRequest { resp_tx, .. })) =
            self.pending.take()
        {
            drop(resp_tx);
            cx.notify();
        }
    }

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

    fn render_terminal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.tab.clone();
        let keydown_tab = self.tab.clone();
        let view = cx.entity();
        let focus_handle = self.focus_handle.clone();

        div()
            .size_full()
            .track_focus(&self.focus_handle)
            .on_key_down(move |ev, window, cx| {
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
            .p(px(5.0))
            .child(
                gpui::canvas(
                    move |b, w, cx| build_layout(&tab, b, w, cx),
                    move |bounds, layout, window, cx| {
                        window.handle_input(
                            &focus_handle,
                            gpui::ElementInputHandler::new(bounds, view.clone()),
                            cx,
                        );
                        paint_layout(bounds, layout, window, cx);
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
            .flex_1()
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

pub fn ensure_session(
    tb: &Entity<Workspace>,
    i: usize,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    let tab = tb.read(cx).tabs[i].tab.clone();
    if tab.read(cx).started() {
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
        columns: 90,
        lines: 30,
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
            while let Some(ev) = rx.recv().await {
                let mut events_stack = Vec::new();
                events_stack.push(ev);

                while let Ok(ev) = rx.try_recv() {
                    events_stack.push(ev);
                }

                let tab = weak_ref.clone();
                let ok = cx
                    .update(move |_window, cx| {
                        tab.update(cx, |t, cx| t.apply(events_stack, cx)).is_ok()
                    })
                    .is_ok();
                if !ok {
                    break; // Окно закрыто
                }
            }
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::index::{Column, Line};
    use gpui::VisualContext;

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
        let tab = cx.new(|_cx| {
            let mut t = TerminalTab::new();
            t.status = TabStatus::Connecting;
            t.ssh_tx = Some(unbounded_tx);
            t
        });

        (tab, ssh_rx)
    }

    #[gpui::test]
    fn test_terminal_tab_apply_events(cx: &mut gpui::TestAppContext) {
        let tab = cx.new(|_cx| TerminalTab::new());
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
        let tab = cx.new(|_cx| TerminalTab::new());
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
        let tab = cx.new(|_cx| TerminalTab::new());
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
        let tab = cx.new(|_cx| TerminalTab::new());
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
        let focus_handle = view.read_with(&cx, |view, _| {
            view.focus_handle.clone()
        });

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
}
