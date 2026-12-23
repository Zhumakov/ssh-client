mod elems;
mod keymap;
mod known_hosts;
mod ssh;
mod terminal;
mod terminal_layout;
mod terminal_mouse;

use gpui::{prelude::*, *};

use std::io::Write;

use crate::terminal::{TerminalTab, TerminalTabView, ensure_session};

const JET_BRAINS: &[u8] = include_bytes!("../assets/JetBrainsMono-Regular.ttf");
const NOTO_CJK: &[u8] = include_bytes!("../assets/NotoSansCJK-VF.ttf.ttc");
const NOTO_EMOJI: &[u8] = include_bytes!("../assets/NotoColorEmoji-Regular.ttf");

struct TabInfo {
    title: SharedString,
    tab: Entity<TerminalTab>,
}

struct Workspace {
    tabs: Vec<TabInfo>,
    active_tab: usize,
}

impl Workspace {
    fn new(cx: &mut App) -> Self {
        let titles = ["server-1", "server-2"];
        let tabs = titles
            .iter()
            .map(|title| TabInfo {
                title: SharedString::from(*title),
                tab: cx.new(|cx| TerminalTab::new(14.0, "JetBrains Mono", cx)),
            })
            .collect();
        Self {
            tabs,
            active_tab: 0,
        }
    }
}

// --------------- Views ---------------
struct TopBarView {
    workspace: Entity<Workspace>,
}

impl Render for TopBarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws_handle = self.workspace.clone();
        let ws = self.workspace.read(cx);

        div()
            .h(px(48.0))
            .bg(rgb(0x2d2d2d))
            .flex()
            .items_center()
            .px(px(8.0))
            .gap(px(4.0))
            .children(ws.tabs.iter().enumerate().map(|(i, info)| {
                let is_acitve = i == ws.active_tab;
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
                            w.active_tab = i;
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
            }))
    }
}

struct ContentArea {
    workspace: Entity<Workspace>,
    tab_views: Vec<Entity<TerminalTabView>>,
}

impl Render for ContentArea {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = self.workspace.read(cx);
        self.tab_views[ws.active_tab].clone()
    }
}

struct WorkspaceView {
    top_bar: Entity<TopBarView>,
    content_area: Entity<ContentArea>,
}

impl Render for WorkspaceView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(0x1e1e1e)) // Темный фон
            .flex()
            .flex_col()
            .child(self.top_bar.clone())
            .child(self.content_area.clone())
    }
}
#[tokio::main]
async fn main() {
    let mut builder = env_logger::Builder::new();

    builder
        .filter_level(log::LevelFilter::Warn)
        .format(|buf, record| {
            writeln!(
                buf,
                "[{}] [{}] {}",
                buf.timestamp_millis(),
                record.level(),
                record.args()
            )
        });

    builder.init();

    Application::new().run(|cx: &mut App| {
        cx.text_system()
            .add_fonts(vec![
                std::borrow::Cow::Borrowed(JET_BRAINS),
                // std::borrow::Cow::Borrowed(NOTO_CJK),
                // std::borrow::Cow::Borrowed(NOTO_EMOJI),
            ])
            .unwrap();
        // TESTS:
        // English: Hello World
        // Русский: Привет мир
        // Accents: é è ê ñ ü å
        // Combining: e\u{0301} a\u{0308}
        // Japanese: こんにちは
        // Chinese: 你好世界
        // Korean: 안녕하세요
        // Emoji: 😀 🚀 ❤️ 🌍
        // ZWJ: 👨‍👩‍👧‍👦

        let workspace = cx.new(|cx| Workspace::new(cx));

        let tab_handles: Vec<Entity<TerminalTab>> = workspace
            .read(cx)
            .tabs
            .iter()
            .map(|info| info.tab.clone())
            .collect();

        let tab_views: Vec<Entity<TerminalTabView>> = tab_handles
            .into_iter()
            .map(|tab| cx.new(|cx| TerminalTabView::new(tab, cx)))
            .collect();

        let top_bar_view = cx.new(|_| TopBarView {
            workspace: workspace.clone(),
        });
        let content_area_view = cx.new(|_| ContentArea {
            workspace: workspace.clone(),
            tab_views,
        });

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
                    move |_window, cx| {
                        let top_bar = top_bar_view.clone();
                        let content_area = content_area_view.clone();
                        cx.new(|_| WorkspaceView {
                            top_bar,
                            content_area,
                        })
                    }
                },
            )
            .unwrap();

        window
            .update(cx, |_view, window, cx| {
                let ws = workspace.clone();
                ensure_session(&ws, 0, window, cx);
            })
            .unwrap()
    });
}
