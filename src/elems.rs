use gpui::{
    ClickEvent, Context, Div, FocusHandle, Focusable, InteractiveElement, KeyDownEvent,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, rgb, rgba,
};

pub struct TextInput {
    focus_handle: FocusHandle,
    chars: Vec<char>,
    cursor: usize,
    placeholder: SharedString,
    masked: bool,
}

impl TextInput {
    pub fn new(cx: &mut Context<Self>, placeholder: impl Into<SharedString>, masked: bool) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            chars: Vec::new(),
            cursor: 0,
            placeholder: placeholder.into(),
            masked,
        }
    }

    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    fn insert_str(&mut self, text: &str) {
        for ch in text.chars() {
            self.chars.insert(self.cursor, ch);
            self.cursor += 1;
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;

        if (ks.modifiers.control || ks.modifiers.platform) && ks.key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                self.insert_str(&text.replace(['\n', '\r'], ""));
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }

        if ks.modifiers.control || ks.modifiers.platform {
            return;
        }

        match ks.key.as_str() {
            "backspace" => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.chars.remove(self.cursor);
                }
            }
            "delete" => {
                if self.cursor < self.chars.len() {
                    self.chars.remove(self.cursor);
                }
            }
            "left" => self.cursor = self.cursor.saturating_sub(1),
            "right" => self.cursor = (self.cursor + 1).min(self.chars.len()),
            "home" => self.cursor = 0,
            "end" => self.cursor = self.chars.len(),
            "enter" | "escape" | "tab" => return,
            _ => {
                if let Some(text) = &ks.key_char {
                    self.insert_str(text);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TextInput {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl gpui::prelude::IntoElement {
        let focused = self.focus_handle.is_focused(window);
        let display: Vec<char> = if self.masked {
            vec!['*'; self.chars.len()]
        } else {
            self.chars.clone()
        };
        let before: String = display[..self.cursor].iter().collect();
        let after: String = display[self.cursor..].iter().collect();

        let inner = if self.chars.is_empty() && !focused {
            div()
                .text_color(rgb(0x666666))
                .child(self.placeholder.clone())
        } else {
            div()
                .flex()
                .items_center()
                .when(!before.is_empty(), |d| d.child(before))
                .when(focused, |d| {
                    d.child(div().w(px(1.5)).h(px(16.0)).bg(rgb(0x4a9eff)))
                })
                .when(!after.is_empty(), |d| d.child(after))
        };

        let handle = self.focus_handle.clone();
        div()
            .track_focus(&self.focus_handle)
            .key_context("TextInput")
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, _| {
                window.focus(&handle);
            })
            .cursor(gpui::CursorStyle::IBeam)
            .w_full()
            .min_h(px(34.0))
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(6.0))
            .bg(rgb(0x1e1e1e))
            .border_1()
            .border_color(if focused {
                rgb(0x4a9eff)
            } else {
                rgb(0x3d3d3d)
            })
            .text_sm()
            .text_color(rgb(0xffffff))
            .child(inner)
    }
}

pub fn modal_shell(content: Div) -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .bg(rgba(0x00000099))
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w(px(480.0))
                .p(px(24.0))
                .rounded(px(10.0))
                .bg(rgb(0x2d2d2d))
                .border_1()
                .border_color(rgb(0x3d3d3d))
                .child(content),
        )
}

pub fn button(
    id: &'static str,
    label: &'static str,
    color: u32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl gpui::IntoElement {
    div()
        .id(id)
        .px(px(16.0))
        .py(px(8.0))
        .rounded(px(6.0))
        .bg(rgb(color))
        .cursor_pointer()
        .hover(|h| h.opacity(0.85))
        .on_click(on_click)
        .child(div().text_sm().text_color(rgb(0xffffff)).child(label))
}
