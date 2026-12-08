mod elems;
mod ssh;
mod known_hosts;

use gpui::{prelude::*, *};
use tokio::task::JoinHandle;

use ssh::{SshEvent, SshParams, HostKeyStatus};
use elems::{TextInput, button, modal_shell};

/// Состояние TerminalTab
#[derive(Debug)]
enum Status {
    Idle,
    Connecting,
    Connected,
    Closed,
    Failed(String),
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

struct TerminalTab {
    status: Status,
    task: Option<JoinHandle<()>>,
    pending: Option<PendingRequest>,
}

impl TerminalTab {
    fn new() -> Self {
        Self {
            status: Status::Idle,
            task: None,
            pending: None,
        }
    }

    fn started(&self) -> bool {
        self.task.is_some()
    }

    /// Обрабатывает события и возвращает true, если изменилось то, что видно в ui
    fn apply(&mut self, ev: SshEvent, cx: &mut Context<Self>) -> bool {
        match ev {
            SshEvent::Connected => {
                self.status = Status::Connected;
                true
            }
            SshEvent::Verification {
                host,
                port,
                key_type,
                fingerprint,
                status,
                resp_tx,
            } => {
                println!("{:?}", status);
                self.pending = Some(PendingRequest::Verification(VerificationRequest {
                    host,
                    port,
                    key_type,
                    fingerprint,
                    status,
                    resp_tx,
                }));
                true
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
                true
            }
            SshEvent::Output(bytes) => {
                println!("[tab] {} bytes", bytes.len());
                false
            }
            SshEvent::ExitStatus(code) => {
                self.status = Status::Closed;
                true
            }
            SshEvent::ExitSignal { signal, message } => {
                self.status = Status::Closed;
                true
            }
            SshEvent::Close => {
                self.status = Status::Closed;
                true
            }
            SshEvent::Error(err) => {
                self.status = Status::Failed(err);
                true
            }
        }
    }

    fn submit_interactive(&mut self, cx: &mut Context<Self>) {
        if let Some(PendingRequest::Interactive(InteractiveRequest { resp_tx, .. })) =
            self.pending.take()
        {
            let _ = resp_tx.send(vec!["123".to_string()]);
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
            let _ = req.resp_tx.send(accept);
            cx.notify();
        }
    }
}

struct TabInfo {
    title: SharedString,
    tab: Entity<TerminalTab>,
}

struct Workspace {
    tabs: Vec<TabInfo>,
    active: usize,
}

impl Workspace {
    fn new(cx: &mut App) -> Self {
        let titles = ["server-1", "server-2"];
        let tabs = titles
            .iter()
            .map(|title| TabInfo {
                title: SharedString::from(*title),
                tab: cx.new(|_| TerminalTab::new()),
            })
            .collect();
        Self { tabs, active: 0 }
    }
}

// --------------- Views ---------------

struct TerminalTabView {
    tab: Entity<TerminalTab>,
}

impl TerminalTabView {
    fn render_verification_modal(&self, req: &VerificationRequest) -> AnyElement {
        let accept_tab = self.tab.clone();
        let reject_tab = self.tab.clone();

        let status_text = match &req.status {
            HostKeyStatus::NewHost => "новый хост".to_string(),
            HostKeyStatus::Certificate => "сертификат".to_string(),
            HostKeyStatus::KeyChanged => "ключ изменен!".to_string(),
            HostKeyStatus::Error(err) => format!("Ошибка проверки хоста: {err}"),
        };
        
        modal_shell(
            div().flex().flex_col().gap(px(12.0))
                .child(div().text_xl().text_color(rgb(0xffffff)).child("Проверка ключа хоста"))
                .child(div().text_sm().text_color(rgb(0xcccccc)).child(format!("Хост: {}:{}", req.host, req.port)))
                .child(div().text_sm().text_color(rgb(0xcccccc)).child(format!("Тип ключа: {} ({})", req.key_type, status_text)))
                .child(div()
                .p(px(10.0))
                    .rounded(px(6.0))
                    .bg(rgb(0x1e1e1e))
                    .font_family("monospace")
                    .text_sm()
                    .text_color(rgb(0xffffff))
                    .child(req.fingerprint.clone())
                )
                .child(div().text_sm().text_color(rgb(0xcccccc)).child("Доверять этому ключу?"))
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
    
    fn render_interactive_modal(&self, req: &InteractiveRequest) -> AnyElement {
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
}

impl Render for TerminalTabView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.tab.read(cx);
        let status_text = match &tab.status {
            Status::Idle => "не подключено".to_string(),
            Status::Connecting => "подключение…".to_string(),
            Status::Connected => "подключено".to_string(),
            Status::Closed => "соединение закрыто".to_string(),
            Status::Failed(e) => format!("ошибка: {e}"),
        };

        let modal = match &tab.pending {
            Some(PendingRequest::Interactive(req)) => Some(self.render_interactive_modal(req)),
            Some(PendingRequest::Verification(req)) => Some(self.render_verification_modal(req)),
            _ => None,
        };

        div()
            .relative()
            .flex_1()
            .child(
                div()
                    .p(px(20.0))
                    .child(div().text_color(rgb(0xffffff)).text_xl().child(status_text)),
            )
            .children(modal)
    }
}

struct WorkspaceView {
    workspace: Entity<Workspace>,
    tab_views: Vec<Entity<TerminalTabView>>,
}

impl Render for WorkspaceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws_handle = self.workspace.clone();
        let ws = self.workspace.read(cx);
        let active = ws.active;

        div()
            .size_full()
            .bg(rgb(0x1e1e1e)) // Темный фон
            .flex()
            .flex_col()
            .child(
                // Панель вкладок
                div()
                    .h(px(48.0))
                    .bg(rgb(0x2d2d2d))
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .gap(px(4.0))
                    .children(ws.tabs.iter().enumerate().map(|(i, info)| {
                        let is_acitve = i == active;
                        let ws = ws_handle.clone();
                        let title = info.title.clone();
                        div()
                            .id(("tab", i))
                            .px(px(16.0))
                            .py(px(8.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .when(is_acitve, |d| d.bg(rgb(0x3d3d3d)))
                            .when(!is_acitve, |d| d.bg(rgb(0x2d2d2d)))
                            .hover(|h| h.bg(rgb(0x353535)))
                            .on_click(move |_, window, cx| {
                                ws.update(cx, |w, cx| {
                                    w.active = i;
                                    cx.notify();
                                });
                                ensure_session(&ws, i, window, cx);
                            })
                            .child(div().text_color(if is_acitve {
                                rgb(0xffffff)
                            } else {
                                rgb(0xcccccc)
                            }))
                            .text_sm()
                            .child(title)
                    })),
            )
            .child(self.tab_views[active].clone())
    }
}

fn ensure_session(ws: &Entity<Workspace>, i: usize, window: &mut Window, cx: &mut App) {
    let tab = ws.read(cx).tabs[i].tab.clone();
    if tab.read(cx).started() {
        return;
    }

    let (tx, mut rx) = tokio::sync::mpsc::channel::<SshEvent>(1024 * 10);
    let params = SshParams {
        host: "192.168.0.127".to_string(),
        port: 22,
        user: "user".to_string(),
        // password: Some("123".to_string()),
        password: None,
        private_key_path: None,
        private_key_passphrase: None,
    };
    let task = ssh::spawn_session(params, tx);

    tab.update(cx, |t, cx| {
        t.status = Status::Connecting;
        t.task = Some(task);
        cx.notify();
    });

    // Создаём foreground-задачу для получения данных от сервера
    let weak_ref = tab.downgrade();
    window
        .spawn(cx, async move |cx| {
            while let Some(ev) = rx.recv().await {
                let tab = weak_ref.clone();

                let ok = cx
                    .update(move |_window, cx| {
                        tab.update(cx, |t, cx| {
                            if t.apply(ev, cx) {
                                cx.notify();
                            }
                        })
                        .is_ok()
                    })
                    .is_ok();
                if !ok {
                    break; // Окно закрыто
                }
            }
        })
        .detach();
}

#[tokio::main]
async fn main() {
    Application::new().run(|cx: &mut App| {
        let workspace = cx.new(|cx| Workspace::new(cx));

        let tab_handles: Vec<Entity<TerminalTab>> = workspace
            .read(cx)
            .tabs
            .iter()
            .map(|info| info.tab.clone())
            .collect();

        let tab_views: Vec<Entity<TerminalTabView>> = tab_handles
            .into_iter()
            .map(|tab| cx.new(|_| TerminalTabView { tab }))
            .collect();

        let bounds = Bounds::centered(None, size(px(800.0), px(600.0)), cx);
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Rust SSH".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                {
                    let workspace = workspace.clone();
                    move |_window, cx| {
                        cx.new(|_| WorkspaceView {
                            workspace: workspace.clone(),
                            tab_views: tab_views.clone(),
                        })
                    }
                },
            )
            .unwrap();

        window
            .update(cx, |view, window, cx| {
                let ws = view.workspace.clone();
                ensure_session(&ws, 0, window, cx);
            })
            .unwrap()
    });
}
