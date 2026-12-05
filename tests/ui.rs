//! Widget-level tests. They need a Wayland/X display: run via
//! `tools/headless.sh cargo test --test ui`. Without a display they are skipped.
//!
//! GTK may only be used from one thread, so this is a custom harness
//! (`harness = false`) that runs every test sequentially on the main thread.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, gio, glib, graphene};
use realer_xpad::app::App;
use realer_xpad::drawing::Stroke;
use realer_xpad::editor::MarkdownEditor;
use realer_xpad::note_window::NoteWindow;
use realer_xpad::store::{DEFAULT_SIZE, Note, NotePosition, NoteStore};

/// Run the main loop for a little while.
fn pump(ms: u64) {
    let ctx = glib::MainContext::default();
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        ctx.iteration(false);
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Wayland focus arrives asynchronously from the compositor.
fn wait_for_focus(win: &NoteWindow) {
    let until = Instant::now() + Duration::from_secs(3);
    while !win.window.is_active() && Instant::now() < until {
        pump(10);
    }
    assert!(win.window.is_active(), "note did not receive keyboard focus");
}

fn tags_at(buffer: &gtk::TextBuffer, offset: i32) -> Vec<String> {
    buffer.iter_at_offset(offset).tags().iter().filter_map(|t| t.name()).map(String::from).collect()
}

fn read_text(ed: &MarkdownEditor) -> String {
    let buf = ed.read_view.buffer();
    let (a, b) = buf.bounds();
    buf.text(&a, &b, true).into()
}

/// Widget coordinates of the character at `offset` in a text view.
fn coords(view: &gtk::TextView, offset: i32) -> (f64, f64) {
    let (rect, _) = view.cursor_locations(Some(&view.buffer().iter_at_offset(offset)));
    let (x, y) = view.buffer_to_window_coords(gtk::TextWindowType::Widget, rect.x() + 2, rect.y() + rect.height() / 2);
    (x as f64, y as f64)
}

struct Ctx {
    app: App,
    _dir: tempfile::TempDir,
}

impl Ctx {
    fn new(app: &App) -> Self {
        let dir = tempfile::tempdir().unwrap();
        app.load_notes(NoteStore::new(dir.path()).unwrap());
        app.set_xpad_dir(&dir.path().join("no-xpad")); // never the real ~/.config/xpad
        Ctx { app: app.clone(), _dir: dir }
    }

    fn new_window(&self) -> NoteWindow {
        self.app.new_note();
        self.app.windows().last().unwrap().clone()
    }
}

// -- editor ------------------------------------------------------------------

fn editor_styles_source_live(_: &Ctx) {
    let ed = MarkdownEditor::new();
    ed.set_text("# Title\nsome **bold** text");
    assert!(tags_at(&ed.buffer, 3).contains(&"h1".into()));
    assert!(tags_at(&ed.buffer, 0).contains(&"marker".into()));
    let bold = ed.text().find("bold").unwrap() as i32;
    assert!(tags_at(&ed.buffer, bold).contains(&"bold".into()));
}

fn editor_restyles_after_typing(_: &Ctx) {
    let ed = MarkdownEditor::new();
    ed.set_text("hello");
    ed.buffer.insert(&mut ed.buffer.start_iter(), "## ");
    pump(50);
    assert!(tags_at(&ed.buffer, 4).contains(&"h2".into()));
}

fn read_view_renders_clean_text(_: &Ctx) {
    let ed = MarkdownEditor::new();
    ed.set_text("- [ ] task\n**b**");
    ed.show_read();
    assert_eq!(read_text(&ed), "☐ task\nb");
}

fn copying_from_the_read_view_gives_markdown(_: &Ctx) {
    let ed = MarkdownEditor::new();
    let src = "# Milestones\n- Tabs\n- **Lab** menu";
    ed.set_text(src);
    ed.show_read();
    let buf = ed.read_view.buffer();
    let (start, end) = buf.bounds();
    buf.select_range(&start, &end);
    ed.read_view.emit_copy_clipboard();
    let clipboard = ed.read_view.clipboard();
    let copied = glib::MainContext::default().block_on(clipboard.read_text_future()).unwrap();
    assert_eq!(copied.as_deref(), Some(src));
}

fn toggle_checkbox_is_undoable(_: &Ctx) {
    let ed = MarkdownEditor::new();
    ed.set_text("- [ ] a");
    ed.toggle_checkbox(0);
    assert_eq!(ed.text(), "- [x] a");
    ed.buffer.undo();
    assert_eq!(ed.text(), "- [ ] a");
}

fn list_continuation_and_exit(_: &Ctx) {
    let ed = MarkdownEditor::new();
    ed.set_text("- one");
    ed.buffer.place_cursor(&ed.buffer.end_iter());
    assert!(ed.continue_list());
    assert_eq!(ed.text(), "- one\n- ");
    assert!(ed.continue_list()); // Enter on the empty item ends the list
    assert_eq!(ed.text(), "- one\n");
}

fn wrap_selection_bold(_: &Ctx) {
    let ed = MarkdownEditor::new();
    ed.set_text("make this bold");
    ed.buffer.select_range(&ed.buffer.iter_at_offset(10), &ed.buffer.iter_at_offset(14));
    ed.wrap_selection("**");
    assert_eq!(ed.text(), "make this **bold**");
}

fn indent_list_item(_: &Ctx) {
    let ed = MarkdownEditor::new();
    ed.set_text("- item");
    ed.buffer.place_cursor(&ed.buffer.end_iter());
    assert!(ed.indent(false));
    assert_eq!(ed.text(), "  - item");
    assert!(ed.indent(true));
    assert_eq!(ed.text(), "- item");
    ed.set_text("plain");
    assert!(!ed.indent(false));
}

fn indent_selected_lines(_: &Ctx) {
    let ed = MarkdownEditor::new();
    ed.set_text("- one\n- two\n\nthree\n- four");
    let buf = &ed.buffer;
    // From inside "one" to inside "three": four lines, the blank one stays empty.
    buf.select_range(&buf.iter_at_offset(3), &buf.iter_at_offset(16));
    assert!(ed.indent(false));
    assert_eq!(ed.text(), "  - one\n  - two\n\n  three\n- four");
    // The lines stay selected, so pressing Tab again indents them again.
    let (a, b) = buf.selection_bounds().unwrap();
    assert_eq!(buf.text(&a, &b, true).as_str(), "  - one\n  - two\n\n  three");
    assert!(ed.indent(false));
    assert!(ed.indent(true));
    assert!(ed.indent(true));
    assert_eq!(ed.text(), "- one\n- two\n\nthree\n- four");
    assert!(ed.indent(true)); // nothing left to remove
    assert_eq!(ed.text(), "- one\n- two\n\nthree\n- four");
    // A selection that ends at the start of a line leaves that line alone.
    let two = buf.iter_at_line(1).unwrap();
    buf.select_range(&buf.start_iter(), &two);
    assert!(ed.indent(false));
    assert_eq!(ed.text(), "  - one\n- two\n\nthree\n- four");
    // One undo takes back a whole Tab.
    ed.set_text("- a\n- b");
    buf.select_range(&buf.start_iter(), &buf.end_iter());
    ed.indent(false);
    buf.undo();
    assert_eq!(ed.text(), "- a\n- b");
}

// -- note windows --------------------------------------------------------------

fn new_note_is_saved_and_shown(c: &Ctx) {
    let win = c.new_window();
    pump(50);
    assert!(win.window.is_visible());
    assert_eq!(c.app.notes().len(), 1);
    assert!(c.app.load_note_from_disk(&win.id()).is_some());
}

fn typing_saves_text(c: &Ctx) {
    let win = c.new_window();
    win.editor.buffer.set_text("# Saved");
    win.save_now();
    assert_eq!(c.app.load_note_from_disk(&win.id()).unwrap().text, "# Saved");
    assert_eq!(win.window.title().unwrap(), "Saved");
}

fn color_change(c: &Ctx) {
    let win = c.new_window();
    win.select_color("mint");
    assert_eq!(win.note.borrow().color, "mint");
    assert!(win.window.has_css_class("mint") && !win.window.has_css_class("yellow"));
}

fn tools_and_strokes(c: &Ctx) {
    let win = c.new_window();
    wait_for_focus(&win);
    assert_eq!(win.tool(), "text", "typing is the default");
    assert!(!win.canvas.area.can_target() && win.tool_bar.is_visible());
    assert!(!win.ink_btn.is_sensitive(), "ink only matters for drawing");
    win.select_tool("pen");
    assert_eq!(win.mode(), "draw");
    assert!(win.canvas.area.can_target() && win.tool_bar.is_visible() && win.ink_btn.is_sensitive());

    win.canvas.begin(0.0, 0.0, 1.0, false);
    win.canvas.update(20.0, 20.0, 0.5);
    win.canvas.update(40.0, 0.0, 1.0);
    win.canvas.end();
    assert_eq!(win.note.borrow().strokes.len(), 1);
    assert!(win.undo_btn.is_sensitive());
    win.canvas.undo();
    assert!(win.note.borrow().strokes.is_empty() && win.redo_btn.is_sensitive());

    win.select_tool("text");
    assert_eq!(win.mode(), "text");
    assert!(!win.canvas.area.can_target() && win.tool_bar.is_visible());
}

fn toolbar_follows_window_activation(c: &Ctx) {
    let first = c.new_window();
    wait_for_focus(&first);
    assert!(first.window.is_active() && first.tool_bar.is_visible());
    assert!(first.editor.edit_view.has_focus());

    let second = c.new_window();
    wait_for_focus(&second);
    assert!(second.window.is_active() && second.tool_bar.is_visible());
    assert!(second.editor.edit_view.has_focus());
    assert!(!first.window.is_active() && !first.tool_bar.is_visible());

    second.hide_note();
    wait_for_focus(&first);
    assert!(first.window.is_active() && first.tool_bar.is_visible());
    assert!(!second.window.is_active() && !second.tool_bar.is_visible());
}

fn x11_pin_action_updates_only_one_note(c: &Ctx) {
    let first = c.new_window();
    if !first.pin_btn.is_visible() {
        return;
    }
    let second = c.new_window();
    pump(100);
    assert!(first.pin_btn.is_active() && first.note.borrow().pinned);
    assert!(second.pin_btn.is_active() && second.note.borrow().pinned);
    gtk::prelude::WidgetExt::activate_action(&second.window, "win.pin-to-top", None).unwrap();
    pump(100);
    second.save_now();
    assert!(!second.pin_btn.is_active() && !second.note.borrow().pinned);
    assert!(first.pin_btn.is_active() && first.note.borrow().pinned);
    let id = second.id();
    let store = NoteStore::new(c.app.store_dir()).unwrap();
    assert!(store.pin_new_notes());
    c.app.load_notes(store);
    c.app.show_note(&id);
    let reopened = c.app.window_for(&id).unwrap();
    assert!(!reopened.pin_btn.is_active() && !reopened.note.borrow().pinned);
}

fn new_notes_cycle_visible_palette(c: &Ctx) {
    use realer_xpad::theme::PALETTE;

    let mut notes = Vec::new();
    for (color, ..) in PALETTE {
        let note = c.new_window();
        assert_eq!(note.note.borrow().color, color);
        assert_eq!(note.swatch_buttons.len(), 8);
        assert_eq!(c.app.load_note_from_disk(&note.id()).unwrap().color, color);
        notes.push(note);
    }
    let yellow = c.new_window();
    assert_eq!(yellow.note.borrow().color, "yellow");
    let peach = c.new_window();
    assert_eq!(peach.note.borrow().color, "peach");

    notes[2].hide_note();
    let red = c.new_window();
    assert_eq!(red.note.borrow().color, "red");
    notes[2].show_note();
    assert_eq!(notes[2].note.borrow().color, "red");

    notes[3].select_color("mint");
    assert_eq!(c.new_window().note.borrow().color, "pink");
}

fn default_size_applies_to_new_notes(c: &Ctx) {
    let check_size = |win: &NoteWindow, (width, height)| {
        wait_for_focus(win);
        // GTK's default size excludes decorations and shadows. Check the
        // allocation of the actual note content after the compositor maps it.
        let content = win.window.content().unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        while (content.width(), content.height()) != (width, height) && Instant::now() < until {
            pump(10);
        }
        assert!(win.window.is_mapped());
        assert!(!win.window.is_maximized() && !win.window.is_fullscreen());
        assert_eq!((content.width(), content.height()), (width, height));
    };
    let first = c.new_window();
    check_size(&first, DEFAULT_SIZE);
    let store = NoteStore::new(c.app.store_dir()).unwrap();
    store.set_new_note_size(420, 260).unwrap();
    let second = c.new_window();
    check_size(&second, (420, 260));
    assert_eq!(first.window.default_size(), DEFAULT_SIZE);
}

fn find_widget<T: IsA<gtk::Widget> + Clone + 'static>(root: &gtk::Widget, matches: &impl Fn(&T) -> bool) -> Option<T> {
    if let Ok(widget) = root.clone().downcast::<T>()
        && matches(&widget)
    {
        return Some(widget);
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_widget(&widget, matches) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn preferences_windows(c: &Ctx) -> Vec<adw::PreferencesWindow> {
    c.app.adw().windows().into_iter().filter_map(|window| window.downcast().ok()).collect()
}

fn preferences_are_shared_and_persist(c: &Ctx) {
    let store = NoteStore::new(c.app.store_dir()).unwrap();
    assert_eq!(store.new_note_size(), DEFAULT_SIZE);
    assert_eq!(store.new_note_position(), NotePosition::BottomRight);
    assert!(store.pin_new_notes());
    store.set_new_note_size(420, 260).unwrap();
    let first = c.new_window();
    assert!(first.note.borrow().pinned);
    let first_on_disk = store.load(&first.id()).unwrap();

    c.app.open_manager();
    let manager = c.app.manager().unwrap();
    pump(100);
    manager.menu_button.popup();
    pump(50);
    assert!(manager.menu_button.popover().unwrap().is_visible());
    let menu = manager.menu_button.menu_model().unwrap();
    let actions: Vec<String> = (0..menu.n_items())
        .flat_map(|i| {
            let section = menu.item_link(i, "section").unwrap();
            (0..section.n_items()).filter_map(move |j| {
                section.item_attribute_value(j, "action", None).and_then(|value| value.get::<String>())
            })
        })
        .collect();
    assert_eq!(
        actions,
        [
            "app.new-note",
            "app.show-all",
            "app.hide-all",
            "app.preferences",
            "app.import-xpad",
            "app.open-folder",
            "app.about",
            "app.quit"
        ]
    );
    manager.menu_button.popdown();
    gtk::prelude::WidgetExt::activate_action(&manager.menu_button, "app.preferences", None).unwrap();
    let preferences = preferences_windows(c).pop().unwrap();
    gtk::prelude::WidgetExt::activate_action(&first.window, "app.preferences", None).unwrap();
    assert_eq!(preferences_windows(c), vec![preferences.clone()]);
    let root = preferences.upcast_ref();
    let width = find_widget(root, &|r: &adw::SpinRow| r.title() == "Width").unwrap();
    let height = find_widget(root, &|r: &adw::SpinRow| r.title() == "Height").unwrap();
    let pin = find_widget(root, &|r: &adw::SwitchRow| r.title() == "Pin new notes to top").unwrap();
    let position = find_widget(root, &|r: &adw::ComboRow| r.title() == "Default note position").unwrap();
    assert_eq!((width.value(), height.value()), (420.0, 260.0));
    assert_eq!(position.selected(), NotePosition::BottomRight.index());
    if !c.app.can_position_notes() {
        assert!(position.subtitle().is_some_and(|text| text.contains("Wayland")));
    }
    assert!(pin.is_active());
    if !first.pin_btn.is_visible() {
        assert!(pin.subtitle().is_some_and(|text| text.starts_with("Pinning is unavailable")));
    }
    width.set_value(450.0);
    height.set_value(280.0);
    pin.set_active(false);
    position.set_selected(NotePosition::TopLeft.index());
    assert_eq!(store.new_note_size(), (450, 280));
    assert_eq!(store.new_note_position(), NotePosition::TopLeft);
    assert!(!store.pin_new_notes());
    assert_eq!(store.load(&first.id()).unwrap(), first_on_disk);

    preferences.close();
    manager.window.close();
    c.app.load_notes(store);
    c.app.run_command("new");
    let second = c.app.windows().pop().unwrap();
    assert_eq!((second.note.borrow().width, second.note.borrow().height), (450, 280));
    assert_eq!(c.app.new_note_position(), NotePosition::TopLeft);
    assert!(!second.note.borrow().pinned);
    assert!(c.app.load_note_from_disk(&first.id()).unwrap().pinned);
}

fn search_replace_and_reset_size(c: &Ctx) {
    let store = NoteStore::new(c.app.store_dir()).unwrap();
    let win = c.new_window();
    wait_for_focus(&win);
    win.editor.set_text("**中文** 中文 TEST test a.b");
    assert_eq!(win.editor.search_matches("中文", true).len(), 2);
    assert_eq!(win.editor.search_matches("test", false).len(), 2);
    assert_eq!(win.editor.search_matches("test", true).len(), 1);
    assert_eq!(win.editor.search_matches("a.b", true).len(), 1);
    assert!(win.editor.search_matches("", false).is_empty());
    let matches = win.editor.search_matches("中文", true);
    win.editor.replace_matches(&matches, "文字");
    assert_eq!(win.editor.text(), "**文字** 文字 TEST test a.b");
    win.editor.buffer.undo();
    assert_eq!(win.editor.text(), "**中文** 中文 TEST test a.b");
    gtk::prelude::WidgetExt::activate_action(&win.window, "win.find", None).unwrap();
    pump(50);
    let dialog = c.app.adw().windows().into_iter().find(|w| w.title().as_deref() == Some("Find and Replace")).unwrap();
    assert!(!dialog.is_modal());
    assert!(!dialog.is_maximized());
    assert!(!dialog.is_fullscreen());
    assert!(!dialog.is_resizable());
    assert_eq!(dialog.default_size(), (420, 220));
    assert_eq!(dialog.transient_for().as_ref(), Some(win.window.upcast_ref()));
    assert!(
        find_widget(win.window.upcast_ref(), &|e: &gtk::Entry| e.placeholder_text().as_deref() == Some("Find"))
            .is_none()
    );
    let query =
        find_widget(dialog.upcast_ref(), &|e: &gtk::Entry| e.placeholder_text().as_deref() == Some("Find")).unwrap();
    query.set_text("中文");
    pump(50);
    let count = find_widget(dialog.upcast_ref(), &|label: &gtk::Label| label.label() == "1/2").unwrap();
    assert!(count.is_visible());
    assert!(tags_at(&win.editor.buffer, 2).contains(&"search-current".into()));
    assert!(tags_at(&win.editor.buffer, 7).contains(&"search-hit".into()));
    gtk::prelude::WidgetExt::activate_action(&win.window, "win.find-next", None).unwrap();
    assert_eq!(count.label(), "2/2");
    gtk::prelude::WidgetExt::activate_action(&win.window, "win.find-next", None).unwrap();
    assert_eq!(count.label(), "1/2");
    gtk::prelude::WidgetExt::activate_action(&win.window, "win.find-close", None).unwrap();
    assert!(!dialog.is_visible());
    assert!(!tags_at(&win.editor.buffer, 2).contains(&"search-current".into()));
    store.set_new_note_size(420, 260).unwrap();
    gtk::prelude::WidgetExt::activate_action(&win.window, "win.reset-size", None).unwrap();
    wait_for("reset size", || win.window.content().is_some_and(|w| (w.width(), w.height()) == (420, 260)));
    win.save_now();
    assert_eq!(store.load(&win.id()).unwrap().width, 420);
    assert_eq!(win.editor.text(), "**中文** 中文 TEST test a.b");
}

fn text_cleanup_actions(c: &Ctx) {
    let other = c.new_window();
    other.editor.set_text("  untouched  ");
    let win = c.new_window();
    pump(100); // The action is invoked directly; compositor focus is not required.
    win.editor.set_text("\n  **中文**  \n \t\n");
    win.editor.show_edit(None);
    gtk::prelude::WidgetExt::activate_action(&win.window, "win.cleanup-open", None).unwrap();
    pump(50);

    let dialog = c.app.adw().windows().into_iter().find(|w| w.title().as_deref() == Some("Text Cleanup")).unwrap();
    assert!(!dialog.is_modal());
    let assert_attached = |note: &NoteWindow| {
        let parent = Some(note.window.upcast_ref());
        let until = Instant::now() + Duration::from_secs(3);
        while dialog.transient_for().as_ref() != parent && Instant::now() < until {
            pump(20);
        }
        assert_eq!(dialog.transient_for().as_ref(), parent);
    };
    assert_attached(&win);

    let blank = find_widget(dialog.upcast_ref(), &|b: &gtk::Button| b.label().as_deref() == Some("Remove Blank Lines"))
        .unwrap();
    let comments =
        find_widget(dialog.upcast_ref(), &|b: &gtk::Button| b.label().as_deref() == Some("Remove Comments")).unwrap();
    let trim =
        find_widget(dialog.upcast_ref(), &|b: &gtk::Button| b.label().as_deref() == Some("Trim Each Line")).unwrap();
    let syntax = find_widget(dialog.upcast_ref(), &|_: &gtk::DropDown| true).unwrap();
    let done = find_widget(dialog.upcast_ref(), &|b: &gtk::Button| b.label().as_deref() == Some("Done")).unwrap();

    // Wayland's present() requests activation. A real click in the note
    // would focus it directly, so use the headless compositor to do the same.
    let focus = |window: &gtk::Window, title: &str| {
        window.set_title(Some(title));
        pump(50);
        if std::env::var_os("SWAYSOCK").is_some() && std::env::var_os("WAYLAND_DISPLAY").is_some() {
            let reply = std::process::Command::new("swaymsg")
                .arg(format!(r#"[title="^{title}$"] focus"#))
                .output()
                .expect("focus test window via sway");
            assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
        } else {
            window.present();
        }
        let until = Instant::now() + Duration::from_secs(3);
        while !window.is_active() && Instant::now() < until {
            pump(10);
        }
        assert!(window.is_active(), "{title} did not receive keyboard focus");
    };
    focus(win.window.upcast_ref(), "Cleanup test note");
    win.editor.show_edit(Some(win.editor.text().chars().count()));
    win.editor.buffer.insert_at_cursor("  next  \n");
    let original = win.editor.text();
    focus(&dialog, "Text Cleanup");
    blank.emit_clicked();
    assert!(dialog.is_visible(), "cleanup dialog must remain open after an action");
    assert_eq!(win.editor.text(), "  **中文**  \n  next  \n");
    win.editor.buffer.undo();
    assert_eq!(win.editor.text(), original);
    win.editor.buffer.redo();
    assert_eq!(win.editor.text(), "  **中文**  \n  next  \n");

    let buf = &win.editor.buffer;
    buf.select_range(&buf.iter_at_offset(0), &buf.iter_at_offset(11));
    trim.emit_clicked();
    assert!(dialog.is_visible(), "cleanup dialog must remain open for consecutive actions");
    assert_eq!(win.editor.text(), "**中文**\n  next  \n");

    win.save_now();
    assert_eq!(c.app.load_note_from_disk(&win.id()).unwrap().text, win.editor.text());
    assert_eq!(other.editor.text(), "  untouched  ");

    win.editor.set_text("# comment\nx = 1 # end");
    buf.place_cursor(&buf.start_iter());
    syntax.set_selected(0);
    comments.emit_clicked();
    assert!(dialog.is_visible());
    assert_eq!(win.editor.text(), "\nx = 1 ");

    win.editor.set_text("const url = 'https://example.com'; // comment");
    syntax.set_selected(1);
    comments.emit_clicked();
    assert_eq!(win.editor.text(), "const url = 'https://example.com'; ");

    win.editor.set_text("<p>keep<!-- comment --></p>");
    syntax.set_selected(2);
    comments.emit_clicked();
    assert_eq!(win.editor.text(), "<p>keep</p>");

    gtk::prelude::WidgetExt::activate_action(&other.window, "win.cleanup-open", None).unwrap();
    let windows: Vec<_> =
        c.app.adw().windows().into_iter().filter(|w| w.title().as_deref() == Some("Text Cleanup")).collect();
    assert_eq!(windows.as_slice(), std::slice::from_ref(&dialog));
    assert_attached(&other);
    trim.emit_clicked();
    assert_eq!(other.editor.text(), "untouched");
    assert_eq!(win.editor.text(), "<p>keep</p>");
    done.emit_clicked();
    assert!(!dialog.is_visible());
}

fn search_dialog_shared_target_and_replace(c: &Ctx) {
    let first = c.new_window();
    wait_for_focus(&first);
    first.editor.set_text("alpha alpha");
    first.editor.show_edit(None);
    first.editor.buffer.select_range(&first.editor.buffer.iter_at_offset(0), &first.editor.buffer.iter_at_offset(5));
    let initial_size = (first.window.width(), first.window.height());
    gtk::prelude::WidgetExt::activate_action(&first.window, "win.find", None).unwrap();
    pump(100);
    let dialog = c.app.adw().windows().into_iter().find(|w| w.title().as_deref() == Some("Find and Replace")).unwrap();
    let query =
        find_widget(dialog.upcast_ref(), &|e: &gtk::Entry| e.placeholder_text().as_deref() == Some("Find")).unwrap();
    let replacement =
        find_widget(dialog.upcast_ref(), &|e: &gtk::Entry| e.placeholder_text().as_deref() == Some("Replace with"))
            .unwrap();
    let count = find_widget(dialog.upcast_ref(), &|l: &gtk::Label| l.label() == "1/2").unwrap();
    assert_eq!(query.text(), "alpha");
    assert_eq!((first.window.width(), first.window.height()), initial_size);
    assert!(!first.editor.reading());
    first.editor.set_text("alpha alpha alpha");
    pump(150);
    assert_eq!(count.label(), "1/3");
    assert!(tags_at(&first.editor.buffer, 12).contains(&"search-hit".into()));
    let second = c.new_window();
    wait_for_focus(&second);
    second.editor.set_text("alpha alpha");
    assert!(dialog.is_visible());
    assert_eq!(dialog.transient_for().as_ref(), Some(first.window.upcast_ref()));
    gtk::prelude::WidgetExt::activate_action(&second.window, "win.find", None).unwrap();
    pump(100);
    assert_eq!(dialog.transient_for().as_ref(), Some(second.window.upcast_ref()));
    assert_eq!(c.app.adw().windows().iter().filter(|w| w.title().as_deref() == Some("Find and Replace")).count(), 1);
    assert!(!tags_at(&first.editor.buffer, 0).contains(&"search-current".into()));
    query.set_text("alpha");
    replacement.set_text("beta");
    let replace = find_widget(dialog.upcast_ref(), &|b: &gtk::Button| b.label().as_deref() == Some("Replace")).unwrap();
    let all = find_widget(dialog.upcast_ref(), &|b: &gtk::Button| b.label().as_deref() == Some("Replace All")).unwrap();
    replace.emit_clicked();
    assert_eq!(second.editor.text(), "beta alpha");
    all.emit_clicked();
    assert_eq!(second.editor.text(), "beta beta");
    assert_eq!(first.editor.text(), "alpha alpha alpha");
    assert_eq!(count.label(), "0/0");
    assert!(!all.is_sensitive());
    second.editor.buffer.undo();
    pump(100);
    assert_eq!(second.editor.text(), "beta alpha");
    assert!(all.is_sensitive());
    query.set_text("");
    assert!(!replace.is_sensitive());
    second.hide_note();
    assert!(!dialog.is_visible());
    assert!(!tags_at(&second.editor.buffer, 5).contains(&"search-current".into()));
}

fn toolbar_zoom_changes_only_one_note(c: &Ctx) {
    let first = c.new_window();
    let second = c.new_window();
    pump(100);
    let size = |win: &NoteWindow| win.editor.edit_view.pango_context().font_description().unwrap().size();
    let base = size(&second);
    gtk::prelude::WidgetExt::activate_action(&second.window, "win.text-larger", None).unwrap();
    pump(100);
    assert!(size(&second) > base);
    assert_eq!(size(&first), base);
    second.save_now();
    assert_eq!(c.app.load_note_from_disk(&second.id()).unwrap().text_scale, Some(1.1));
    gtk::prelude::WidgetExt::activate_action(&second.window, "win.text-smaller", None).unwrap();
    pump(100);
    assert_eq!(size(&second), base);
}

fn shapes_are_drawn_by_dragging(c: &Ctx) {
    let win = c.new_window();
    win.select_tool("shape");
    assert_eq!(win.tool(), "shape");
    win.canvas.begin(10.0, 10.0, 1.0, false);
    win.canvas.update(30.0, 20.0, 1.0);
    win.canvas.update(80.0, 50.0, 1.0); // only the end point moves
    win.canvas.end();
    let stroke = win.note.borrow().strokes[0].clone();
    assert_eq!((stroke.tool.as_str(), stroke.points.len()), ("rect", 2), "rectangle by default");
    assert_eq!((stroke.points[1].0, stroke.points[1].1), (80.0, 50.0));

    win.shape_buttons.iter().find(|(s, _)| *s == "arrow").unwrap().1.emit_clicked();
    assert_eq!(win.tool(), "shape");
    win.canvas.begin(10.0, 80.0, 1.0, false);
    win.canvas.update(90.0, 80.0, 1.0);
    win.canvas.end();
    assert_eq!(win.note.borrow().strokes[1].tool, "arrow");

    win.canvas.begin(50.0, 50.0, 1.0, false); // a click, not a drag
    win.canvas.end();
    assert_eq!(win.note.borrow().strokes.len(), 2, "no tiny shapes from clicks");

    // Choosing a shape while typing switches to the shape tool.
    win.select_tool("text");
    win.select_tool("ellipse");
    assert_eq!(win.tool(), "shape");

    // Even when it's the shape already chosen, picked from the menu.
    win.select_tool("pen");
    win.shape_buttons.iter().find(|(s, _)| *s == "ellipse").unwrap().1.emit_clicked();
    assert_eq!(win.tool(), "shape");

    // An ellipse with no height would be invisible: it isn't added.
    win.canvas.begin(10.0, 10.0, 1.0, false);
    win.canvas.update(110.0, 11.0, 1.0);
    win.canvas.end();
    assert_eq!(win.note.borrow().strokes.len(), 2);
}

fn undo_follows_the_tool(c: &Ctx) {
    let win = c.new_window();
    win.editor.buffer.set_text("first");
    win.editor.buffer.insert(&mut win.editor.buffer.end_iter(), " second");
    pump(20);
    assert!(win.undo_btn.is_sensitive(), "text tool: undo edits the text");
    win.undo_btn.emit_clicked();
    assert_eq!(win.editor.text(), "first");
    win.select_tool("pen");
    assert!(!win.undo_btn.is_sensitive(), "pen: nothing drawn yet");
    win.canvas.begin(0.0, 0.0, 1.0, false);
    win.canvas.update(20.0, 20.0, 1.0);
    win.canvas.end();
    win.undo_btn.emit_clicked();
    assert!(win.note.borrow().strokes.is_empty());
    assert_eq!(win.editor.text(), "first", "and leaves the text alone");
}

fn tool_keys_only_while_drawing(c: &Ctx) {
    let win = c.new_window();
    use gtk::glib::translate::IntoGlib;
    let key = |k: gtk::gdk::Key, mods: gtk::gdk::ModifierType| {
        let keys = win.window.observe_controllers();
        let controller =
            (0..keys.n_items()).filter_map(|i| keys.item(i).and_downcast::<gtk::EventControllerKey>()).next().unwrap();
        controller.emit_by_name::<bool>("key-pressed", &[&k.into_glib(), &0u32, &mods])
    };
    assert!(!key(gtk::gdk::Key::p, gtk::gdk::ModifierType::empty()), "in the text tool, P types");
    assert_eq!(win.tool(), "text");
    assert!(key(gtk::gdk::Key::d, gtk::gdk::ModifierType::CONTROL_MASK));
    assert_eq!(win.tool(), "pen", "Ctrl+D draws");
    assert!(key(gtk::gdk::Key::s, gtk::gdk::ModifierType::empty()));
    assert_eq!(win.tool(), "shape");
    assert!(key(gtk::gdk::Key::Escape, gtk::gdk::ModifierType::empty()));
    assert_eq!(win.tool(), "text");
    assert!(key(gtk::gdk::Key::d, gtk::gdk::ModifierType::CONTROL_MASK));
    assert_eq!(win.tool(), "shape", "Ctrl+D returns to the last drawing tool");

    // With a dialog open, keys are the dialog's: Esc must not switch tools.
    win.editor.buffer.set_text("keep me");
    win.confirm_delete();
    pump(20);
    assert!(win.window.visible_dialog().is_some());
    assert!(!key(gtk::gdk::Key::Escape, gtk::gdk::ModifierType::empty()));
    assert!(!key(gtk::gdk::Key::w, gtk::gdk::ModifierType::CONTROL_MASK));
    assert_eq!(win.tool(), "shape");
    assert!(win.window.is_visible());
    win.window.visible_dialog().unwrap().close();
    pump(20);
}

fn note_saved_in_draw_mode_reopens_in_draw_mode(c: &Ctx) {
    let note = Note { mode: "draw".into(), ..Default::default() };
    let id = note.id.clone();
    let win = NoteWindow::new(&c.app, Rc::new(RefCell::new(note)));
    assert!(win.tool() == "pen" && win.canvas.area.can_target());
    assert_eq!(win.id(), id);
    win.window.destroy();
}

fn canvas_pointer_erasing(c: &Ctx) {
    let win = c.new_window();
    win.select_tool("pen");
    let canvas = &win.canvas;
    canvas.begin(10.0, 10.0, 1.0, false);
    for i in 1..=10 {
        canvas.update(10.0 + i as f64 * 8.0, 10.0 + i as f64 * 2.0, 1.0);
    }
    canvas.end();
    assert_eq!(win.note.borrow().strokes[0].points.len(), 11);

    win.select_tool("eraser");
    canvas.begin(50.0, 52.0, 1.0, false); // far from the stroke: nothing erased
    canvas.end();
    assert_eq!(win.note.borrow().strokes.len(), 1);
    canvas.begin(10.0, 10.0, 1.0, false);
    canvas.update(40.0, 10.0, 1.0);
    canvas.end();
    assert!(win.note.borrow().strokes.is_empty());
    canvas.undo();
    assert_eq!(win.note.borrow().strokes.len(), 1);

    win.select_tool("pen"); // the stylus' eraser tip erases with any tool
    canvas.begin(10.0, 10.0, 1.0, true);
    canvas.end();
    assert!(win.note.borrow().strokes.is_empty());
}

fn canvas_renders(c: &Ctx) {
    let win = c.new_window();
    win.canvas.drawing.borrow_mut().add(Stroke::new(
        "highlighter",
        "#e5484d",
        4.0,
        vec![(10., 10., 1.), (100., 10., 1.)],
    ));
    win.canvas.drawing.borrow_mut().add(Stroke::new(
        "pen",
        "ink",
        2.0,
        vec![(10., 40., 0.2), (50., 60., 0.9), (90., 40., 0.5)],
    ));
    win.canvas.area.queue_draw();
    pump(200);
    let (w, h) = (win.window.width() as f32, win.window.height() as f32);
    let snap = gtk::Snapshot::new();
    gtk::WidgetPaintable::new(Some(&win.canvas.area)).snapshot(&snap, w as f64, h as f64);
    let node = snap.to_node().expect("canvas produced render nodes");
    let texture = win.window.renderer().unwrap().render_texture(node, Some(&graphene::Rect::new(0., 0., w, h)));
    assert!(texture.width() > 0);
}

// -- pictures ------------------------------------------------------------------

/// A plain red picture.
fn texture(w: i32, h: i32) -> gdk::Texture {
    let bytes = glib::Bytes::from_owned([220u8, 30, 30, 255].repeat((w * h) as usize));
    gdk::MemoryTexture::new(w, h, gdk::MemoryFormat::R8g8b8a8, &bytes, (w * 4) as usize).upcast()
}

/// Press a key in a note window, as its key handler sees it; true if it was used.
fn key(win: &NoteWindow, k: gdk::Key, mods: gdk::ModifierType) -> bool {
    use gtk::glib::translate::IntoGlib;
    let keys = win.window.observe_controllers();
    let controller =
        (0..keys.n_items()).filter_map(|i| keys.item(i).and_downcast::<gtk::EventControllerKey>()).next().unwrap();
    controller.emit_by_name::<bool>("key-pressed", &[&k.into_glib(), &0u32, &mods])
}

fn wait_for(what: &str, ok: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(3);
    while !ok() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        pump(10);
    }
}

fn shown_window(c: &Ctx) -> NoteWindow {
    let win = c.new_window();
    wait_for("the note to be laid out", || win.canvas.area.width() > 200);
    win
}

const CTRL: gdk::ModifierType = gdk::ModifierType::CONTROL_MASK;

fn pasting_an_image_adds_a_picture(c: &Ctx) {
    let win = shown_window(c);
    win.editor.buffer.set_text("keep");
    win.select_tool("pen");
    win.window.clipboard().set_texture(&texture(40, 30));
    assert!(key(&win, gdk::Key::v, CTRL));
    wait_for("the picture", || win.note.borrow().pictures.len() == 1);
    let p = win.note.borrow().pictures[0].clone();
    assert_eq!((p.width, p.height), (40.0, 30.0), "small pictures keep their size");
    assert!(p.x >= 20.0 && p.y >= 15.0, "on the note: {p:?}"); // centred, but sway may retile it meanwhile
    assert!(c.app.store_dir().join(&p.file).is_file());
    assert_eq!(win.tool(), "text", "ready to be moved");
    assert_eq!(win.canvas.selected().map(|s| s.id), Some(p.id));
    assert_eq!(win.editor.text(), "keep", "no text pasted");

    assert!(win.undo_btn.is_sensitive());
    assert!(key(&win, gdk::Key::z, CTRL), "Ctrl+Z undoes the paste");
    assert!(win.note.borrow().pictures.is_empty() && win.canvas.selected().is_none());
    assert_eq!(win.editor.text(), "keep");

    win.window.clipboard().set_text("words");
    assert!(!key(&win, gdk::Key::v, CTRL), "text is pasted as usual");

    win.window.clipboard().set_texture(&texture(2000, 1000));
    assert!(key(&win, gdk::Key::v, CTRL));
    wait_for("the big picture", || win.note.borrow().pictures.len() == 1);
    let p = win.note.borrow().pictures[0].clone();
    assert!(p.width <= win.canvas.area.width() as f64 * 0.8 + 0.01, "shrunk to fit: {p:?}");
    assert!((p.width / p.height - 2.0).abs() < 1e-6);
}

fn pictures_move_resize_and_rotate_with_handles(c: &Ctx) {
    let win = shown_window(c);
    assert!(win.add_picture(&texture(100, 50), Some((100.0, 100.0))));
    let canvas = &win.canvas;
    let pic = || win.note.borrow().pictures[0].clone();
    let drag = |from: (f64, f64), to: (f64, f64)| {
        canvas.begin(from.0, from.1, 1.0, false);
        canvas.update(to.0, to.1, 1.0);
        canvas.end();
    };

    // Over a picture, the drawing layer takes the pointer; elsewhere the text does.
    let motions = win.body.observe_controllers();
    let motion = (0..motions.n_items())
        .filter_map(|i| motions.item(i).and_downcast::<gtk::EventControllerMotion>())
        .next()
        .unwrap();
    motion.emit_by_name::<()>("motion", &[&100.0f64, &100.0f64]);
    assert!(canvas.area.can_target());
    assert_eq!(canvas.area.cursor().and_then(|c| c.name()).as_deref(), Some("move"));
    motion.emit_by_name::<()>("motion", &[&200.0f64, &190.0f64]);
    assert!(!canvas.area.can_target());

    drag((100.0, 100.0), (120.0, 110.0));
    assert_eq!((pic().x, pic().y), (120.0, 110.0), "dragged");
    let top_left = pic().corners()[0];
    drag(pic().corners()[2], (220.0, 160.0));
    assert_eq!((pic().width, pic().height), (150.0, 75.0), "resized from the corner");
    assert_eq!(pic().corners()[0], top_left, "the opposite corner stays");
    let (x, y) = (pic().x, pic().y);
    let handle = pic().rotate_handle();
    drag(handle, (x + (y - handle.1), y));
    assert!((pic().angle - 90.0).abs() < 1e-6, "rotated: {}", pic().angle);

    for _ in 0..3 {
        win.undo_btn.emit_clicked();
    }
    assert_eq!((pic().x, pic().y, pic().width, pic().angle), (100.0, 100.0, 100.0, 0.0), "one undo step each");

    drag((10.0, 10.0), (10.0, 10.0));
    assert!(canvas.selected().is_none(), "a click beside it unselects");
    win.select_tool("pen");
    drag((100.0, 100.0), (130.0, 120.0));
    assert_eq!(win.note.borrow().strokes.len(), 1, "the pen draws on pictures");
    assert_eq!((pic().x, pic().y), (100.0, 100.0));
}

fn picture_keys_and_menu(c: &Ctx) {
    let win = shown_window(c);
    assert!(win.add_picture(&texture(60, 40), Some((100.0, 100.0))));
    assert!(key(&win, gdk::Key::Escape, gdk::ModifierType::empty()));
    assert!(win.canvas.selected().is_none(), "Esc unselects");

    win.canvas.begin(100.0, 100.0, 1.0, false);
    win.canvas.end();
    assert!(win.canvas.selected().is_some(), "a click selects");
    win.window.clipboard().set_text("not a picture");
    assert!(key(&win, gdk::Key::c, CTRL));
    assert!(win.window.clipboard().formats().contains_type(gdk::Texture::static_type()), "Ctrl+C copies it");

    let p = win.canvas.selected().unwrap();
    win.canvas.drawing.borrow_mut().set_picture(realer_xpad::drawing::Picture { angle: 30.0, width: 12.0, ..p });
    assert!(WidgetExt::activate_action(&win.window, "win.reset-image", None).is_ok());
    let p = win.note.borrow().pictures[0].clone();
    assert_eq!((p.angle, p.width, p.height), (0.0, 60.0, 40.0), "the menu resets it");
    assert!(key(&win, gdk::Key::Delete, gdk::ModifierType::empty()));
    assert!(win.note.borrow().pictures.is_empty());
    assert!(win.undo_btn.is_sensitive());
    assert!(key(&win, gdk::Key::z, CTRL), "Ctrl+Z brings it back, though it's no longer selected");
    assert_eq!(win.note.borrow().pictures.len(), 1);

    win.canvas.begin(100.0, 100.0, 1.0, false);
    win.canvas.end();
    win.editor.buffer.insert(&mut win.editor.buffer.end_iter(), "x");
    assert!(win.canvas.selected().is_none(), "typing goes to the text");
    assert!(!key(&win, gdk::Key::Delete, gdk::ModifierType::empty()), "and so do keys");
    assert_eq!(win.note.borrow().pictures.len(), 1);
}

fn image_files_become_pictures(c: &Ctx) {
    let win = shown_window(c);
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("a.png");
    texture(30, 20).save_to_png(&png).unwrap();
    let txt = dir.path().join("b.txt");
    std::fs::write(&txt, "hello").unwrap();
    let files = [gio::File::for_path(&png), gio::File::for_path(&txt)];
    assert!(win.add_picture_files(&files, Some((60.0, 70.0))));
    let pictures = win.note.borrow().pictures.clone();
    assert_eq!(pictures.len(), 1, "only the image");
    assert_eq!((pictures[0].x, pictures[0].y, pictures[0].width), (60.0, 70.0, 30.0), "where it was dropped");
    assert!(!win.add_picture_files(&files[1..], None));
}

fn pictures_are_saved_and_drawn(c: &Ctx) {
    let win = shown_window(c);
    assert!(win.add_picture(&texture(80, 60), Some((100.0, 100.0))));
    win.canvas.select(None);
    win.save_now();
    let loaded = NoteStore::new(c.app.store_dir()).unwrap().load(&win.id()).unwrap();
    assert_eq!(loaded.pictures, win.note.borrow().pictures);

    // Under the strokes, and a missing file doesn't break drawing.
    let missing = realer_xpad::drawing::Picture::new("images/gone.png", (200.0, 150.0), (40.0, 40.0));
    win.canvas.drawing.borrow_mut().add_picture(missing);
    win.canvas.drawing.borrow_mut().add(Stroke::new("pen", "#3e63dd", 8.0, vec![(60., 120., 1.), (140., 120., 1.)]));
    win.canvas.area.queue_draw();
    pump(100);
    let (w, h) = (win.canvas.area.width(), win.canvas.area.height());
    let snap = gtk::Snapshot::new();
    gtk::WidgetPaintable::new(Some(&win.canvas.area)).snapshot(&snap, w as f64, h as f64);
    let node = snap.to_node().expect("canvas produced render nodes");
    let texture =
        win.window.renderer().unwrap().render_texture(node, Some(&graphene::Rect::new(0., 0., w as f32, h as f32)));
    let stride = texture.width() as usize * 4;
    let mut pixels = vec![0u8; stride * texture.height() as usize];
    texture.download(&mut pixels, stride);
    let px = |x: usize, y: usize| {
        let i = y * stride + x * 4;
        (pixels[i + 2], pixels[i + 1], pixels[i]) // BGRA
    };
    let (r, g, b) = px(100, 90);
    assert!(r > 180 && g < 80 && b < 80, "the picture: {:?}", (r, g, b));
    let (r, _, b) = px(100, 120);
    assert!(b > r, "the stroke on top: {:?}", px(100, 120));
}

fn placeholder_lines_up_with_the_cursor(c: &Ctx) {
    let win = c.new_window();
    assert!(win.placeholder.is_visible() && !win.editor.reading());
    pump(150);
    // Where the cursor of the empty note is drawn vs. where the hint starts,
    // both in window coordinates.
    let view = &win.editor.edit_view;
    let rect = view.iter_location(&view.buffer().start_iter());
    let (bx, by) = view.buffer_to_window_coords(gtk::TextWindowType::Widget, rect.x(), rect.y());
    let caret = view.compute_point(&win.window, &graphene::Point::new(bx as f32, by as f32)).unwrap();
    let hint = win.placeholder.compute_point(&win.window, &graphene::Point::new(0.0, 0.0)).unwrap();
    assert!(
        (caret.x() - hint.x()).abs() <= 1.0 && (caret.y() - hint.y()).abs() <= 1.0,
        "cursor at {:?}, placeholder at {:?}",
        (caret.x(), caret.y()),
        (hint.x(), hint.y())
    );
}

fn bundled_icons_are_available(_: &Ctx) {
    let theme = gtk::IconTheme::for_display(&gtk::gdk::Display::default().unwrap());
    for icon in [
        "rx-pen-symbolic",
        "rx-highlighter-symbolic",
        "rx-eraser-symbolic",
        "rx-font-size-less-symbolic",
        "rx-font-size-more-symbolic",
        "rx-line-symbolic",
        "rx-arrow-symbolic",
        "rx-rect-symbolic",
        "rx-ellipse-symbolic",
        "rx-text-symbolic",
        "rx-pin-symbolic",
        realer_xpad::APP_ID,
    ] {
        assert!(theme.has_icon(icon), "missing icon {icon}");
    }
}

fn hide_and_show(c: &Ctx) {
    let win = c.new_window();
    win.hide_note();
    assert!(!win.window.is_visible() && !win.note.borrow().visible);
    assert!(!c.app.load_note_from_disk(&win.id()).unwrap().visible);
    c.app.toggle_note(&win.id());
    assert!(win.window.is_visible() && win.note.borrow().visible);
}

fn toggle_command_hides_and_restores(c: &Ctx) {
    c.app.new_note();
    c.app.new_note();
    c.app.run_command("toggle");
    assert!(!c.app.any_visible());
    assert!(c.app.notes().iter().all(|n| n.borrow().visible)); // still "open", just hidden
    c.app.run_command("toggle");
    assert!(c.app.windows().iter().all(|w| w.window.is_visible()));
}

fn manager_shows_notes_hidden_by_hide_all(c: &Ctx) {
    let win = c.new_window();
    win.editor.buffer.set_text("hidden for now");
    c.app.hide_all();
    c.app.open_manager();
    let m = c.app.manager().unwrap();
    let eye = m.toggle_button(&win.id()).unwrap();
    assert_eq!(eye.tooltip_text().as_deref(), Some("Show"), "not on screen, so the button shows it");
    eye.emit_clicked();
    pump(20);
    assert!(win.window.is_visible(), "shown, not hidden for good");
    assert!(win.note.borrow().visible);
    assert_eq!(m.toggle_button(&win.id()).unwrap().tooltip_text().as_deref(), Some("Hide"));
    m.window.close();
}

fn ctrl_plus_and_minus_resize_the_text(c: &Ctx) {
    let win = c.new_window();
    win.editor.set_text("hello");
    pump(100);
    let size = |view: &gtk::TextView| view.pango_context().font_description().map_or(0, |f| f.size());
    let base = size(&win.editor.edit_view);
    assert!(base > 0);
    let app = c.app.adw();
    app.activate_action("text-larger", None);
    app.activate_action("text-larger", None);
    pump(100);
    assert!((c.app.text_scale() - 1.25).abs() < 1e-9);
    let larger = size(&win.editor.edit_view);
    assert!(larger > base, "{larger} > {base}");
    win.editor.show_read(); // a hidden view is restyled when it's shown
    pump(100);
    assert_eq!(size(&win.editor.read_view), larger, "both views follow");
    // Kept beside the notes, and read back when the notes are loaded.
    let store = NoteStore::new(c.app.store_dir()).unwrap();
    assert_eq!(store.setting("text-scale").as_deref(), Some("1.25"));
    c.app.set_text_scale(1.0);
    c.app.load_notes(store);
    assert!((c.app.text_scale() - 1.0).abs() < 1e-9);
    app.activate_action("text-smaller", None);
    pump(100);
    let win = c.new_window();
    pump(100);
    assert!(size(&win.editor.edit_view) < base, "new notes use it too");
    app.activate_action("text-reset", None);
    pump(100);
    assert_eq!(size(&win.editor.edit_view), base);
    let accels = app.accels_for_action("app.text-larger");
    assert!(accels.iter().any(|a| a == "<Control>plus"), "{accels:?}");
}

fn delete_empty_note_skips_confirmation(c: &Ctx) {
    let win = c.new_window();
    let id = win.id();
    win.confirm_delete();
    assert!(c.app.notes().is_empty());
    assert!(c.app.store_dir().join("trash").join(format!("{id}.json")).exists());
}

fn existing_notes_open_on_show(c: &Ctx) {
    let dir = tempfile::tempdir().unwrap();
    let store = NoteStore::new(dir.path()).unwrap();
    store.save(&mut Note { text: "open".into(), ..Default::default() }).unwrap();
    store.save(&mut Note { text: "closed".into(), visible: false, ..Default::default() }).unwrap();
    c.app.load_notes(store);
    c.app.run_command("show");
    let shown: Vec<String> =
        c.app.windows().iter().filter(|w| w.window.is_visible()).map(|w| w.note.borrow().text.clone()).collect();
    assert_eq!(shown, ["open"]);
}

fn read_view_checkbox_click(c: &Ctx) {
    let win = c.new_window();
    win.editor.set_text("- [ ] call mom\n- [ ] buy milk");
    win.editor.show_read();
    pump(200);
    let offset = read_text(&win.editor).find("buy").map(|b| read_text(&win.editor)[..b].chars().count()).unwrap();
    let (x, y) = coords(&win.editor.read_view, offset as i32);
    win.editor.read_click(x - 16.0, y);
    assert_eq!(win.editor.text(), "- [ ] call mom\n- [x] buy milk");
    assert!(win.editor.reading()); // toggling does not leave the read view
}

fn checkbox_click_area_covers_the_box(c: &Ctx) {
    let win = c.new_window();
    let ed = &win.editor;
    ed.set_text("- [ ] buy milk");
    ed.show_read();
    pump(200);
    let view = &ed.read_view;
    let buf = view.buffer();
    let (text, _) = view.cursor_locations(Some(&buf.iter_at_offset(2)));
    let at = |bx: i32, by: i32| {
        let (x, y) = view.buffer_to_window_coords(gtk::TextWindowType::Widget, bx, by);
        (x as f64, y as f64)
    };
    let mid = text.y() + text.height() / 2;
    let hits = [(text.x() - 24, mid), (text.x() - 8, mid), (text.x() - 1, mid), (text.x() - 15, text.y() - 2)];
    for (n, (bx, by)) in hits.into_iter().enumerate() {
        let (x, y) = at(bx, by);
        ed.read_click(x, y);
        let want = if n % 2 == 0 { "- [x] buy milk" } else { "- [ ] buy milk" };
        assert_eq!(ed.text(), want, "click {n} at ({bx}, {by})");
        assert!(ed.reading());
    }
    // The text after it is for editing.
    let (x, y) = at(text.x() + text.width() + 2, mid);
    ed.read_click(x, y);
    assert_eq!(ed.text(), "- [ ] buy milk");
    assert!(!ed.reading());
}

fn checklist_edit_layout_and_preedit(c: &Ctx) {
    let win = c.new_window();
    let ed = &win.editor;
    ed.set_text("- [ ] PBS\n  - [x] 完成");
    ed.show_read();
    pump(70);
    let first_read = coords(&ed.read_view, 2);
    let second_read = coords(&ed.read_view, 10);
    ed.show_edit(Some(0));
    pump(70);
    assert_eq!(first_read, coords(&ed.edit_view, 6));
    assert_eq!(second_read, coords(&ed.edit_view, 18));
    assert_eq!(ed.buffer.cursor_position(), 6);
    ed.show_edit(Some(8));
    ed.edit_view.emit_by_name::<()>("move-cursor", &[&gtk::MovementStep::DisplayLineEnds, &-1_i32, &false]);
    assert_eq!(ed.buffer.cursor_position(), 6);
    assert_eq!(ed.buffer.text(&ed.buffer.start_iter(), &ed.buffer.end_iter(), false), "PBS\n  完成");

    ed.edit_view.emit_by_name::<()>("preedit-changed", &[&"zhong"]);
    ed.buffer.insert_at_cursor("中");
    let cursor = ed.buffer.cursor_position();
    pump(50);
    assert_eq!(ed.rendered_text(), "☐ PBS\n  ☑ 完成");
    assert_eq!(ed.buffer.cursor_position(), cursor);
    ed.edit_view.emit_by_name::<()>("preedit-changed", &[&""]);
    pump(50);
    assert_eq!(ed.text(), "- [ ] 中PBS\n  - [x] 完成");
    assert_eq!(ed.rendered_text(), "☐ 中PBS\n  ☑ 完成");
    ed.buffer.undo();
    assert_eq!(ed.text(), "- [ ] PBS\n  - [x] 完成");
    ed.buffer.redo();
    assert_eq!(ed.text(), "- [ ] 中PBS\n  - [x] 完成");
    win.save_now();
    assert_eq!(c.app.load_note_from_disk(&win.id()).unwrap().text, ed.text());
}

fn empty_checkboxes_paint_and_accept_input(c: &Ctx) {
    let win = c.new_window();
    let ed = &win.editor;
    // Paint both states at EOF and mid-note. Inspect the gutter pixels so a
    // hidden prefix and an invisible drawing cannot pass this test.
    ed.set_text("- [ ]\n- [x]");
    ed.show_edit(None);
    let swatch = realer_xpad::theme::swatch("yellow", false);
    ed.set_swatch(&swatch);
    let ink = gdk::RGBA::parse(swatch.accent).unwrap();
    let gutter_ink = |view: &gtk::TextView, offset| {
        pump(100);
        let (x, y) = coords(view, offset);
        let snap = gtk::Snapshot::new();
        gtk::WidgetPaintable::new(Some(view)).snapshot(&snap, view.width().into(), view.height().into());
        let node = snap.to_node().unwrap();
        let region = graphene::Rect::new(x as f32 - 24.0, y as f32 - 8.0, 16.0, 16.0);
        let texture = win.window.renderer().unwrap().render_texture(node, Some(&region));
        let mut download = gdk::TextureDownloader::new(&texture);
        download.set_format(gdk::MemoryFormat::R8g8b8a8);
        let (pixels, stride) = download.download_bytes();
        pixels
            .as_ref()
            .chunks_exact(stride)
            .flat_map(|row| row[..16 * 4].as_chunks::<4>().0)
            .filter(|pixel| {
                pixel[3] > 200
                    && [ink.red(), ink.green(), ink.blue()]
                        .iter()
                        .zip(pixel.iter())
                        .all(|(channel, byte)| (channel * 255.0 - f32::from(*byte)).abs() < 30.0)
            })
            .count()
    };
    let unchecked = gutter_ink(&ed.edit_view, 5);
    let checked = gutter_ink(&ed.edit_view, 11);
    assert!(unchecked > 20 && checked > unchecked, "edit view ink: {unchecked}, {checked}");
    ed.show_read();
    let unchecked = gutter_ink(&ed.read_view, 2);
    let checked = gutter_ink(&ed.read_view, 5);
    assert!(unchecked > 20 && checked > unchecked, "read view ink: {unchecked}, {checked}");

    ed.show_edit(Some(11));
    ed.buffer.begin_user_action();
    ed.buffer.insert_at_cursor("測試 English！");
    ed.buffer.end_user_action();
    pump(50);
    assert_eq!(ed.text(), "- [ ]\n- [x] 測試 English！");
    assert_eq!(ed.rendered_text(), "☐ \n☑ 測試 English！");
    ed.buffer.undo();
    assert_eq!(ed.text(), "- [ ]\n- [x]");
    ed.buffer.redo();
    assert_eq!(ed.text(), "- [ ]\n- [x] 測試 English！");

    ed.set_text("```\n- [ ]");
    ed.show_edit(Some(9));
    ed.buffer.begin_user_action();
    ed.buffer.insert_at_cursor("literal");
    ed.buffer.end_user_action();
    assert_eq!(ed.text(), "```\n- [ ]literal");
}

fn read_view_text_click_enters_edit_at_position(c: &Ctx) {
    let win = c.new_window();
    win.editor.set_text("**hello** world");
    win.editor.show_read();
    pump(200);
    let (x, y) = coords(&win.editor.read_view, 6); // "w"
    win.editor.read_click(x, y);
    assert!(!win.editor.reading());
    let cursor = win.editor.buffer.iter_at_mark(&win.editor.buffer.get_insert()).offset() as usize;
    assert_eq!(win.editor.text().chars().nth(cursor), Some('w'));
}

fn editing_from_the_read_view_replaces_the_selection(c: &Ctx) {
    let win = c.new_window();
    win.editor.set_text("- one\n- **two** three");
    win.editor.show_read();
    pump(100);
    // "two" in "• one\n• two three"
    let buf = win.editor.read_view.buffer();
    buf.select_range(&buf.iter_at_offset(8), &buf.iter_at_offset(11));
    win.editor.edit_from_read();
    assert!(!win.editor.reading());
    let ed = &win.editor;
    let (a, b) = ed.buffer.selection_bounds().unwrap();
    assert_eq!(ed.buffer.text(&a, &b, true).as_str(), "**two**");
    ed.buffer.delete_selection(true, true);
    assert_eq!(ed.text(), "- one\n-  three");

    // Pasting while reading pastes over the selection.
    ed.read_view.clipboard().set_text("pasted");
    ed.set_text("- one\n- two");
    ed.show_read();
    let buf = ed.read_view.buffer();
    buf.select_range(&buf.iter_at_offset(8), &buf.end_iter()); // "two"
    ed.paste_in_read();
    let until = Instant::now() + Duration::from_secs(2);
    while ed.text() != "- one\n- pasted" && Instant::now() < until {
        pump(20);
    }
    assert!(!ed.reading());
    assert_eq!(ed.text(), "- one\n- pasted");
}

fn manager_lists_and_filters(c: &Ctx) {
    let a = c.new_window();
    let b = c.new_window();
    a.editor.buffer.set_text("# Groceries\n- milk");
    b.editor.buffer.set_text("# Work");
    c.app.open_manager();
    let m = c.app.manager().unwrap();
    assert_eq!(m.row_ids().len(), 2);
    m.search.set_text("milk");
    m.refresh();
    assert_eq!(m.row_ids(), [a.id()]);
    m.search.set_text("nothing-matches");
    m.refresh();
    assert_eq!(m.stack.visible_child_name().unwrap(), "empty");
    m.window.close();
    pump(20);
    assert!(c.app.manager().is_none(), "a closed manager is forgotten");
    c.app.open_manager();
    let reopened = c.app.manager().unwrap();
    assert!(reopened.window.is_visible());
    assert_eq!(reopened.row_ids().len(), 2, "and a fresh one lists the notes");
    reopened.window.close();
}

// -- xpad import ---------------------------------------------------------------

/// Two xpad notes: a visible one in xpad's default yellow, a hidden light blue one.
fn xpad_dir_with_notes() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let pads = [
        ("AAAAAA", "Buy milk", "follow_color 1\nhidden 0"),
        ("BBBBBB", "Old idea", "follow_color 0\nback rgb(150,200,255)\nhidden 1"),
    ];
    for (id, text, info) in pads {
        std::fs::write(dir.path().join(format!("content-{id}")), text).unwrap();
        let info = format!("width 320\nheight 240\n{info}\ncontent content-{id}\n");
        std::fs::write(dir.path().join(format!("info-{id}")), info).unwrap();
    }
    dir
}

fn visible_texts(app: &App) -> Vec<String> {
    app.windows().iter().filter(|w| w.window.is_visible()).map(|w| w.note.borrow().text.clone()).collect()
}

fn import_xpad_shows_imported_notes(c: &Ctx) {
    let xpad = xpad_dir_with_notes();
    c.app.set_xpad_dir(xpad.path());
    assert_eq!(c.app.import_xpad().unwrap(), 2);
    assert_eq!(visible_texts(&c.app), ["Buy milk"]);
    let mut notes: Vec<(String, String, bool, i32)> = c
        .app
        .notes()
        .iter()
        .map(|n| {
            let n = n.borrow();
            (n.text.clone(), n.color.clone(), n.visible, n.width)
        })
        .collect();
    notes.sort();
    assert_eq!(notes, [("Buy milk".into(), "yellow".into(), true, 320), ("Old idea".into(), "sky".into(), false, 320)]);
    assert_eq!(c.app.import_xpad().unwrap(), 0, "importing again adds nothing");
}

/// The offer shown on a first start, as a dialog over the notes manager.
fn xpad_offer(app: &App) -> adw::AlertDialog {
    let manager = app.manager().expect("the notes manager opens behind the offer");
    manager.window.visible_dialog().expect("the import offer is shown").downcast().unwrap()
}

fn first_start_offers_xpad_import(c: &Ctx) {
    let xpad = xpad_dir_with_notes();
    c.app.set_xpad_dir(xpad.path());
    c.app.run_command("show");
    pump(50);
    let dialog = xpad_offer(&c.app);
    assert!(c.app.windows().is_empty(), "no blank note behind the offer");
    dialog.emit_by_name::<()>("response", &[&"import"]);
    pump(50);
    assert_eq!(c.app.notes().len(), 2);
    assert_eq!(visible_texts(&c.app), ["Buy milk"]);
    let manager = c.app.manager().unwrap();
    assert_eq!(manager.row_ids().len(), 2, "the manager lists the imported notes");
    manager.window.destroy();
}

fn declining_xpad_import_starts_fresh_and_never_asks_again(c: &Ctx) {
    let xpad = xpad_dir_with_notes();
    c.app.set_xpad_dir(xpad.path());
    c.app.run_command("show");
    pump(50);
    xpad_offer(&c.app).emit_by_name::<()>("response", &[&"skip"]);
    pump(50);
    assert_eq!(visible_texts(&c.app), [""], "a blank note to start with");
    c.app.manager().unwrap().window.destroy();
    pump(20);

    let id = c.app.windows()[0].id();
    c.app.delete_note(&id);
    c.app.run_command("show");
    pump(50);
    assert!(c.app.manager().is_none(), "not offered a second time");
    assert_eq!(visible_texts(&c.app), [""]);
}

fn deleting_a_hidden_note_from_the_manager_asks_there(c: &Ctx) {
    let dir = tempfile::tempdir().unwrap();
    let store = NoteStore::new(dir.path()).unwrap();
    let mut note = Note { text: "Old shopping list".into(), visible: false, ..Default::default() };
    store.save(&mut note).unwrap();
    c.app.load_notes(store);
    c.app.open_manager();
    let m = c.app.manager().unwrap();
    m.delete_button(&note.id).expect("a delete button").emit_clicked();
    pump(50);
    let dialog: adw::AlertDialog =
        m.window.visible_dialog().expect("the question appears over the manager").downcast().unwrap();
    assert!(c.app.windows().is_empty(), "no hidden note window was opened to ask");
    dialog.emit_by_name::<()>("response", &[&"delete"]);
    pump(50);
    assert!(c.app.notes().is_empty());
    assert!(m.row_ids().is_empty());
    assert!(dir.path().join("trash").join(format!("{}.md", note.id)).exists());
    m.window.close();
}

// -- tray icon -----------------------------------------------------------------

/// Call a D-Bus method without blocking the main loop (the app answers on it).
fn dbus_call(
    conn: &gio::DBusConnection,
    dest: &str,
    path: &str,
    iface: &str,
    method: &str,
    args: glib::Variant,
) -> glib::Variant {
    let result = Rc::new(RefCell::new(None));
    let slot = result.clone();
    conn.call(
        Some(dest),
        path,
        iface,
        method,
        Some(&args),
        None,
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
        move |r| *slot.borrow_mut() = Some(r),
    );
    let until = Instant::now() + Duration::from_secs(3);
    while result.borrow().is_none() && Instant::now() < until {
        pump(10);
    }
    let reply = result.borrow_mut().take().expect("a D-Bus reply in time");
    reply.unwrap_or_else(|e| panic!("{iface}.{method}: {e}"))
}

fn tray_icon_registers_and_works(c: &Ctx) {
    let conn = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).expect("a session bus");
    // A stand-in for the tray (Waybar, KDE...): the watcher items register with.
    let node = gio::DBusNodeInfo::for_xml(
        r#"<node><interface name="org.kde.StatusNotifierWatcher"><method name="RegisterStatusNotifierItem">
           <arg type="s" direction="in"/></method></interface></node>"#,
    )
    .unwrap();
    let registered = Rc::new(RefCell::new(None::<String>));
    let slot = registered.clone();
    let watcher = conn
        .register_object("/StatusNotifierWatcher", &node.lookup_interface("org.kde.StatusNotifierWatcher").unwrap())
        .method_call(move |_, _, _, _, _, params, invocation| {
            *slot.borrow_mut() = params.child_value(0).str().map(String::from);
            invocation.return_value(None);
        })
        .build()
        .unwrap();
    let owner = gio::bus_own_name_on_connection(
        &conn,
        "org.kde.StatusNotifierWatcher",
        gio::BusNameOwnerFlags::NONE,
        |_, _| {},
        |_, _| {},
    );
    let until = Instant::now() + Duration::from_secs(3);
    while registered.borrow().is_none() && Instant::now() < until {
        pump(10);
    }
    let item = registered.borrow().clone().expect("the app registers its tray icon");
    assert_eq!(Some(item.clone()), conn.unique_name().map(String::from), "registered under the app's bus name");

    let get = |prop: &str| {
        let reply = dbus_call(
            &conn,
            &item,
            "/StatusNotifierItem",
            "org.freedesktop.DBus.Properties",
            "Get",
            ("org.kde.StatusNotifierItem", prop).to_variant(),
        );
        reply.child_value(0).as_variant().unwrap()
    };
    assert_eq!(get("Title").str(), Some("Realer Xpad"));
    let pixmaps = get("IconPixmap").get::<Vec<(i32, i32, Vec<u8>)>>().unwrap();
    assert!(!pixmaps.is_empty(), "the logo, as pixels");
    assert_eq!(get("IconName").str(), Some(""), "pixels only, so no tray can fail to look the name up");
    for (w, h, data) in &pixmaps {
        assert_eq!(data.len(), (*w * *h * 4) as usize);
        assert!(data.chunks(4).any(|p| p[0] > 0), "not fully transparent");
    }

    let old_note = c.new_window();
    c.app.hide_all();
    let send = |method: &str| {
        dbus_call(&conn, &item, "/StatusNotifierItem", "org.kde.StatusNotifierItem", method, (0i32, 0i32).to_variant())
    };
    let store = NoteStore::new(c.app.store_dir()).unwrap();
    store.set_new_note_size(420, 260).unwrap();
    store.set_pin_new_notes(false).unwrap();
    send("Activate");
    assert_eq!(c.app.notes().len(), 2);
    let new_note = c.app.windows().pop().unwrap();
    wait_for_focus(&new_note);
    assert_eq!((new_note.note.borrow().width, new_note.note.borrow().height), (420, 260));
    assert!(!new_note.note.borrow().pinned);
    assert!(new_note.editor.edit_view.has_focus());
    assert!(!old_note.window.is_visible());

    send("SecondaryActivate");
    assert_eq!(c.app.notes().len(), 3);
    send("ContextMenu");
    assert_eq!(c.app.notes().len(), 3);
    assert!(!old_note.window.is_visible());
    assert!(!get("ItemIsMenu").get::<bool>().unwrap());
    assert_eq!(get("Menu").str(), Some("/MenuBar"));

    // KDE reads the exported menu to present it on right click.
    let reply = dbus_call(
        &conn,
        &item,
        "/MenuBar",
        "com.canonical.dbusmenu",
        "GetLayout",
        (0i32, -1i32, Vec::<String>::new()).to_variant(),
    );
    assert_eq!(reply.type_().as_str(), "(u(ia{sv}av))");
    assert_eq!(reply.child_value(1).child_value(2).n_children(), 7);

    let choose = |id: i32| {
        let event = (id, "clicked", glib::Variant::from_variant(&"".to_variant()), 0u32).to_variant();
        dbus_call(&conn, &item, "/MenuBar", "com.canonical.dbusmenu", "Event", event);
    };
    choose(1);
    assert_eq!(c.app.notes().len(), 4);
    choose(2);
    assert!(old_note.window.is_visible());
    choose(3);
    assert!(!c.app.any_visible());
    choose(4);
    let manager = c.app.manager().unwrap();
    choose(7);
    let preferences = preferences_windows(c).pop().unwrap();
    gtk::prelude::WidgetExt::activate_action(&manager.menu_button, "app.preferences", None).unwrap();
    assert_eq!(preferences_windows(c), vec![preferences.clone()]);
    preferences.close();
    manager.window.close();

    gio::bus_unown_name(owner);
    conn.unregister_object(watcher).unwrap();
}

/// A named UI test.
type UiTest = (&'static str, fn(&Ctx));

fn main() {
    // Only inside tools/headless.sh: in a desktop session the tests would open
    // notes and tray icons there.
    if std::env::var_os("REALER_XPAD_HEADLESS").is_none() {
        println!("skipped: run with tools/headless.sh");
        return;
    }
    let data = tempfile::tempdir().unwrap();
    // SAFETY: set before any other thread exists.
    unsafe {
        std::env::set_var("REALER_XPAD_NO_HYPR", "1");
        std::env::set_var("REALER_XPAD_DATA", data.path());
    }
    // Match the floating-window rule in tools/headless.sh on every GTK version.
    let app = App::new(None, false, Some(realer_xpad::APP_ID));
    app.register(); // runs startup on this thread

    let tests: &[UiTest] = &[
        ("editor_styles_source_live", editor_styles_source_live),
        ("editor_restyles_after_typing", editor_restyles_after_typing),
        ("read_view_renders_clean_text", read_view_renders_clean_text),
        ("copying_from_the_read_view_gives_markdown", copying_from_the_read_view_gives_markdown),
        ("editing_from_the_read_view_replaces_the_selection", editing_from_the_read_view_replaces_the_selection),
        ("toggle_checkbox_is_undoable", toggle_checkbox_is_undoable),
        ("list_continuation_and_exit", list_continuation_and_exit),
        ("wrap_selection_bold", wrap_selection_bold),
        ("indent_list_item", indent_list_item),
        ("indent_selected_lines", indent_selected_lines),
        ("new_note_is_saved_and_shown", new_note_is_saved_and_shown),
        ("typing_saves_text", typing_saves_text),
        ("color_change", color_change),
        ("tools_and_strokes", tools_and_strokes),
        ("toolbar_follows_window_activation", toolbar_follows_window_activation),
        ("x11_pin_action_updates_only_one_note", x11_pin_action_updates_only_one_note),
        ("new_notes_cycle_visible_palette", new_notes_cycle_visible_palette),
        ("default_size_applies_to_new_notes", default_size_applies_to_new_notes),
        ("preferences_are_shared_and_persist", preferences_are_shared_and_persist),
        ("search_replace_and_reset_size", search_replace_and_reset_size),
        ("search_dialog_shared_target_and_replace", search_dialog_shared_target_and_replace),
        ("text_cleanup_actions", text_cleanup_actions),
        ("toolbar_zoom_changes_only_one_note", toolbar_zoom_changes_only_one_note),
        ("shapes_are_drawn_by_dragging", shapes_are_drawn_by_dragging),
        ("undo_follows_the_tool", undo_follows_the_tool),
        ("tool_keys_only_while_drawing", tool_keys_only_while_drawing),
        ("note_saved_in_draw_mode_reopens_in_draw_mode", note_saved_in_draw_mode_reopens_in_draw_mode),
        ("canvas_pointer_erasing", canvas_pointer_erasing),
        ("canvas_renders", canvas_renders),
        ("pasting_an_image_adds_a_picture", pasting_an_image_adds_a_picture),
        ("pictures_move_resize_and_rotate_with_handles", pictures_move_resize_and_rotate_with_handles),
        ("picture_keys_and_menu", picture_keys_and_menu),
        ("image_files_become_pictures", image_files_become_pictures),
        ("pictures_are_saved_and_drawn", pictures_are_saved_and_drawn),
        ("placeholder_lines_up_with_the_cursor", placeholder_lines_up_with_the_cursor),
        ("bundled_icons_are_available", bundled_icons_are_available),
        ("hide_and_show", hide_and_show),
        ("toggle_command_hides_and_restores", toggle_command_hides_and_restores),
        ("manager_shows_notes_hidden_by_hide_all", manager_shows_notes_hidden_by_hide_all),
        ("ctrl_plus_and_minus_resize_the_text", ctrl_plus_and_minus_resize_the_text),
        ("delete_empty_note_skips_confirmation", delete_empty_note_skips_confirmation),
        ("existing_notes_open_on_show", existing_notes_open_on_show),
        ("read_view_checkbox_click", read_view_checkbox_click),
        ("checklist_edit_layout_and_preedit", checklist_edit_layout_and_preedit),
        ("empty_checkboxes_paint_and_accept_input", empty_checkboxes_paint_and_accept_input),
        ("checkbox_click_area_covers_the_box", checkbox_click_area_covers_the_box),
        ("read_view_text_click_enters_edit_at_position", read_view_text_click_enters_edit_at_position),
        ("manager_lists_and_filters", manager_lists_and_filters),
        ("deleting_a_hidden_note_from_the_manager_asks_there", deleting_a_hidden_note_from_the_manager_asks_there),
        ("tray_icon_registers_and_works", tray_icon_registers_and_works),
        ("import_xpad_shows_imported_notes", import_xpad_shows_imported_notes),
        ("first_start_offers_xpad_import", first_start_offers_xpad_import),
        (
            "declining_xpad_import_starts_fresh_and_never_asks_again",
            declining_xpad_import_starts_fresh_and_never_asks_again,
        ),
    ];
    let mut failed = Vec::new();
    for (name, test) in tests {
        let ctx = Ctx::new(&app);
        let ok = catch_unwind(AssertUnwindSafe(|| test(&ctx))).is_ok();
        println!("test {name} ... {}", if ok { "ok" } else { "FAILED" });
        if !ok {
            failed.push(*name);
        }
        drop(ctx);
        pump(20);
    }
    println!("\nui tests: {} passed, {} failed", tests.len() - failed.len(), failed.len());
    if !failed.is_empty() {
        println!("failures: {}", failed.join(", "));
        std::process::exit(1);
    }
}
