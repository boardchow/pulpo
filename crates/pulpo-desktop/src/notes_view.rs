use std::collections::HashMap;
use std::{fs, io};

use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::{App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Task, Window, div};
use pulpo_server::chats;

use crate::model::Model;

pub struct NotesView {
    model: Entity<Model>,
    focus: FocusHandle,
    notes: HashMap<u64, (Entity<EditorState>, Subscription)>,
    shown: Option<u64>,
    failed: Option<(u64, SharedString)>,
    _save: Option<Task<()>>,
    _model: Subscription,
}

impl NotesView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let _model = cx.observe(&model, |this, model, cx| {
            let m = model.read(cx);
            // A new workspace can take a deleted one's id.
            this.notes.retain(|id, _| m.workspaces.iter().any(|ws| ws.id == *id));
            if this.shown != m.current {
                this.shown = m.current;
                cx.notify();
            }
        });
        let shown = model.read(cx).current;
        Self { model, focus: cx.focus_handle(), notes: HashMap::new(), shown, failed: None, _save: None, _model }
    }

    pub fn focus_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(state) = self.note(window, cx) {
            state.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    fn note(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<EditorState>> {
        let id = self.model.read(cx).current?;
        if let Some((state, _)) = self.notes.get(&id) {
            return Some(state.clone());
        }
        let text = match fs::read_to_string(chats::notes_path(id)) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                self.failed = Some((id, format!("The notes can't be read: {e}").into()));
                return None;
            }
        };
        let state = cx.new(|cx| EditorState::new(window, cx).language("markdown").line_number(false).soft_wrap(true).placeholder("Notes and to-dos for this workspace, in Markdown").default_value(text));
        let change = cx.subscribe(&state, move |this, state, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.save(id, state.read(cx).value().to_string(), cx);
            }
        });
        self.notes.insert(id, (state.clone(), change));
        Some(state)
    }

    fn save(&mut self, id: u64, text: String, cx: &mut Context<Self>) {
        let previous = self._save.take();
        self._save = Some(cx.spawn(async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let result = cx.background_spawn(async move { chats::save_notes(id, &text) }).await;
            this.update(cx, |this, cx| {
                let failed = result.err().map(|e| (id, SharedString::from(format!("The notes can't be saved: {e}"))));
                if this.failed != failed {
                    this.failed = failed;
                    cx.notify();
                }
            })
            .ok();
        }));
    }
}

impl Focusable for NotesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for NotesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = self.note(window, cx);
        let failed = self.failed.as_ref().filter(|(id, _)| Some(*id) == self.shown).map(|(_, text)| text.clone());
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .children(failed.map(|text| div().px_3().py_2().text_size(crate::theme::text()).text_color(cx.theme().danger).child(text)))
            .children(note.map(|note| div().flex_1().min_h_0().p_1().child(Editor::new(&note).bordered(false).h_full().cursor_text().font_family(cx.theme().font_family.clone()).text_size(crate::theme::text()))))
    }
}
