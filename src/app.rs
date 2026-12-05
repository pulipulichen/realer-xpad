//! Application: single instance, CLI commands, note lifecycle.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::hypr::Hyprland;
use crate::manager::Manager;
use crate::note_window::{CleanupDialog, NoteWindow, SearchDialog};
use crate::store::{DEFAULT_SIZE, MAX_NOTE_SIZE, MIN_NOTE_SIZE, Note, NotePosition, NoteStore, default_data_dir};
use crate::{APP_ID, APP_NAME, VERSION, cli, theme, tray, xpad};

const GEOMETRY_POLL_S: u32 = 3;
const PLACE_RETRIES: u32 = 20;

/// An app action: name, handler and optional keyboard accelerator.
type ActionEntry = (&'static str, fn(&App), Option<&'static str>);

pub struct AppInner {
    app: adw::Application,
    initial_store: RefCell<Option<NoteStore>>,
    store: RefCell<Option<NoteStore>>,
    hypr: RefCell<Option<Hyprland>>,
    notes: RefCell<HashMap<String, Rc<RefCell<Note>>>>,
    windows: RefCell<HashMap<String, NoteWindow>>,
    manager: RefCell<Option<Manager>>,
    search_dialog: RefCell<Option<Rc<SearchDialog>>>,
    cleanup_dialog: RefCell<Option<Rc<CleanupDialog>>>,
    next_repeated_color: Cell<usize>,
    preferences: glib::WeakRef<adw::PreferencesWindow>,
    newest_note_window: glib::WeakRef<adw::ApplicationWindow>,
    /// Keeps the app running with every window closed, like xpad, until Quit.
    hold: RefCell<Option<gio::ApplicationHoldGuard>>,
    tray: RefCell<Option<tray::Tray>>,
    /// Where to look for xpad notes to import.
    xpad_dir: RefCell<PathBuf>,
    /// Note text size, 1.0 = 100 %.
    text_scale: Cell<f64>,
}

#[derive(Clone)]
pub struct App(pub(crate) Rc<AppInner>);

impl App {
    /// `unique: false` and `app_id: None` let tests run beside a real instance.
    pub fn new(store: Option<NoteStore>, unique: bool, app_id: Option<&str>) -> Self {
        let mut flags = gio::ApplicationFlags::HANDLES_COMMAND_LINE;
        if !unique {
            flags |= gio::ApplicationFlags::NON_UNIQUE;
        }
        let app = adw::Application::builder().flags(flags).build();
        if let Some(id) = app_id {
            app.set_application_id(Some(id));
        }
        let this = App(Rc::new(AppInner {
            app,
            initial_store: RefCell::new(store),
            store: RefCell::default(),
            hypr: RefCell::default(),
            notes: RefCell::default(),
            windows: RefCell::default(),
            manager: RefCell::default(),
            search_dialog: RefCell::default(),
            cleanup_dialog: RefCell::default(),
            next_repeated_color: Cell::default(),
            preferences: glib::WeakRef::new(),
            newest_note_window: glib::WeakRef::new(),
            hold: RefCell::default(),
            tray: RefCell::default(),
            xpad_dir: RefCell::new(xpad::default_dir()),
            text_scale: Cell::new(1.0),
        }));
        let weak = Rc::downgrade(&this.0);
        this.0.app.connect_startup(move |_| {
            if let Some(inner) = weak.upgrade() {
                App(inner).startup();
            }
        });
        let weak = Rc::downgrade(&this.0);
        this.0.app.connect_command_line(move |_, cmdline| match weak.upgrade() {
            Some(inner) => App(inner).command_line(cmdline),
            None => glib::ExitCode::FAILURE,
        });
        this
    }

    pub fn adw(&self) -> &adw::Application {
        &self.0.app
    }

    pub(crate) fn search_dialog(&self) -> Rc<SearchDialog> {
        self.0.search_dialog.borrow_mut().get_or_insert_with(|| SearchDialog::new(self)).clone()
    }

    pub(crate) fn existing_search_dialog(&self) -> Option<Rc<SearchDialog>> {
        self.0.search_dialog.borrow().clone()
    }

    pub(crate) fn cleanup_dialog(&self) -> Rc<CleanupDialog> {
        self.0.cleanup_dialog.borrow_mut().get_or_insert_with(|| CleanupDialog::new(self)).clone()
    }

    pub(crate) fn existing_cleanup_dialog(&self) -> Option<Rc<CleanupDialog>> {
        self.0.cleanup_dialog.borrow().clone()
    }

    pub fn hypr(&self) -> Option<Hyprland> {
        self.0.hypr.borrow().clone()
    }

    pub fn run(&self, args: &[String]) -> glib::ExitCode {
        self.0.app.run_with_args(args)
    }

    /// Register without running the main loop (runs startup). Used by tests.
    pub fn register(&self) {
        self.0.app.register(gio::Cancellable::NONE).expect("register application");
    }

    // -- lifecycle ------------------------------------------------------

    fn startup(&self) {
        theme::load_css();
        gtk::Window::set_default_icon_name(APP_ID);
        let store = self.0.initial_store.borrow_mut().take();
        let store = store.unwrap_or_else(|| NoteStore::new(default_data_dir()).expect("create data directory"));
        *self.0.hypr.borrow_mut() = Hyprland::detect();
        self.load_notes(store);

        let actions: [ActionEntry; 9] = [
            ("new-note", App::new_note, Some("<Ctrl>n")),
            ("show-all", App::show_all, None),
            ("hide-all", App::hide_all, None),
            ("manager", App::open_manager, None),
            ("import-xpad", App::import_xpad_and_report, None),
            ("open-folder", App::open_folder, None),
            ("preferences", App::open_preferences, None),
            ("about", App::about, None),
            ("quit", App::quit_app, Some("<Ctrl>q")),
        ];
        for (name, f, accel) in actions {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(&self.0);
            action.connect_activate(move |_, _| {
                if let Some(inner) = weak.upgrade() {
                    f(&App(inner));
                }
            });
            self.0.app.add_action(&action);
            if let Some(accel) = accel {
                self.0.app.set_accels_for_action(&format!("app.{name}"), &[accel]);
            }
        }
        let zoom: [(&str, f64, &[&str]); 3] = [
            ("text-larger", 1.0, &["<Ctrl>plus", "<Ctrl>equal", "<Ctrl>KP_Add"]),
            ("text-smaller", -1.0, &["<Ctrl>minus", "<Ctrl>KP_Subtract"]),
            ("text-reset", 0.0, &["<Ctrl>0", "<Ctrl>KP_0"]),
        ];
        for (name, dir, accels) in zoom {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(&self.0);
            action.connect_activate(move |_, _| {
                if let Some(inner) = weak.upgrade() {
                    let app = App(inner);
                    let scale = if dir == 0.0 { 1.0 } else { theme::step_text_scale(app.text_scale(), dir > 0.0) };
                    app.set_text_scale(scale);
                }
            });
            self.0.app.add_action(&action);
            self.0.app.set_accels_for_action(&format!("app.{name}"), accels);
        }
        *self.0.hold.borrow_mut() = Some(self.0.app.hold());
        self.start_tray();
        if self.hypr().is_some() {
            let weak = Rc::downgrade(&self.0);
            glib::timeout_add_seconds_local(GEOMETRY_POLL_S, move || match weak.upgrade() {
                Some(inner) => {
                    App(inner).poll_geometry();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            });
        }
    }

    fn command_line(&self, cmdline: &gio::ApplicationCommandLine) -> glib::ExitCode {
        let args: Vec<String> = cmdline.arguments().iter().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
        let cmd = match args.first() {
            Some(cmd) => cmd.as_str(),
            None if cmdline.is_remote() => "show",
            None => return glib::ExitCode::SUCCESS,
        };
        // Answered without starting the app: if this process just became the
        // running instance for it, don't stay in the background afterwards.
        let answer = |code| {
            if !cmdline.is_remote() {
                self.quit_app();
            }
            code
        };
        match cmd {
            "-h" | "--help" | "help" => {
                cmdline.print_literal(&cli::usage());
                return answer(glib::ExitCode::SUCCESS);
            }
            "-v" | "--version" => {
                cmdline.print_literal(&format!("{APP_NAME} {VERSION}\n"));
                return answer(glib::ExitCode::SUCCESS);
            }
            _ if !cli::COMMANDS.iter().any(|(c, _)| *c == cmd) => {
                cmdline.printerr_literal(&format!("Unknown command: {cmd}\n\n{}", cli::usage()));
                return answer(glib::ExitCode::FAILURE);
            }
            _ => {}
        }
        if cmd == "import-xpad" {
            let dir = self.xpad_dir();
            match self.import_xpad() {
                Ok(n) => {
                    let notes = if n == 1 { "note" } else { "notes" };
                    cmdline.print_literal(&format!("Imported {n} {notes} from {}\n", dir.display()));
                }
                Err(err) => {
                    cmdline.printerr_literal(&format!("Could not import from {}: {err}\n", dir.display()));
                    return glib::ExitCode::FAILURE;
                }
            }
            self.run_command("show");
            return glib::ExitCode::SUCCESS;
        }
        self.run_command(cmd);
        glib::ExitCode::SUCCESS
    }

    pub fn run_command(&self, cmd: &str) {
        match cmd {
            "new" => self.new_note(),
            "toggle" if self.any_visible() => self.hide_all(),
            "toggle" => self.show_all(),
            "hide" => self.hide_all(),
            "manager" => self.open_manager(),
            "quit" => self.quit_app(),
            _ => {
                self.show_all();
                if !self.any_visible() {
                    if self.0.notes.borrow().is_empty() {
                        if !self.offer_xpad_import() {
                            self.new_note();
                        }
                    } else {
                        self.open_manager();
                    }
                }
            }
        }
    }

    pub fn quit_app(&self) {
        let windows = self.windows();
        self.sync_visible_geometry(&windows);
        for win in windows {
            win.close_search(false);
            win.close_cleanup();
            win.save_now();
        }
        self.0.tray.borrow_mut().take();
        self.0.hold.borrow_mut().take();
        self.0.app.quit();
    }

    /// The tray icon, unless REALER_XPAD_NO_TRAY is set or there's no session bus.
    fn start_tray(&self) {
        if std::env::var_os("REALER_XPAD_NO_TRAY").is_some() {
            return;
        }
        let Ok(connection) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else { return };
        let weak = Rc::downgrade(&self.0);
        let on_action = move |action: tray::Action, token: Option<&str>| {
            let Some(inner) = weak.upgrade() else { return };
            if let (tray::Action::NewNote, Some(token)) = (action, token) {
                App(inner).new_note_with_token(Some(token));
            } else {
                inner.app.activate_action(action.name(), None);
            }
        };
        match tray::start(&connection, on_action) {
            Ok(tray) => *self.0.tray.borrow_mut() = Some(tray),
            Err(err) => eprintln!("realer-xpad: no tray icon: {err}"),
        }
    }

    // -- notes ----------------------------------------------------------

    /// (Re)load all notes from `store`, closing any open windows.
    pub fn load_notes(&self, store: NoteStore) {
        for win in self.windows() {
            win.close_search(false);
            win.close_cleanup();
            win.window.destroy();
        }
        self.0.windows.borrow_mut().clear();
        self.0.next_repeated_color.set(0);
        let notes = store.load_all().into_iter().map(|n| (n.id.clone(), Rc::new(RefCell::new(n)))).collect();
        *self.0.notes.borrow_mut() = notes;
        let scale = store.setting("text-scale").and_then(|v| v.parse::<f64>().ok()).filter(|s| s.is_finite());
        *self.0.store.borrow_mut() = Some(store);
        self.apply_text_scale(scale.unwrap_or(1.0));
    }

    pub fn text_scale(&self) -> f64 {
        self.0.text_scale.get()
    }

    /// Resize the text of every note (Ctrl+plus / Ctrl+minus) and remember it.
    pub fn set_text_scale(&self, scale: f64) {
        let scale = self.apply_text_scale(scale);
        if let Some(store) = self.0.store.borrow().as_ref()
            && let Err(err) = store.set_setting("text-scale", &format!("{scale}"))
        {
            eprintln!("realer-xpad: could not save the text size: {err}");
        }
    }

    fn apply_text_scale(&self, scale: f64) -> f64 {
        let (lo, hi) = (theme::TEXT_SCALES[0], theme::TEXT_SCALES[theme::TEXT_SCALES.len() - 1]);
        let scale = scale.clamp(lo, hi);
        self.0.text_scale.set(scale);
        theme::set_text_scale(scale);
        scale
    }

    pub fn store_dir(&self) -> std::path::PathBuf {
        self.0.store.borrow().as_ref().map(|s| s.dir.clone()).unwrap_or_default()
    }

    pub fn load_note_from_disk(&self, id: &str) -> Option<Note> {
        self.0.store.borrow().as_ref()?.load(id)
    }

    /// All notes, oldest first.
    pub fn notes(&self) -> Vec<Rc<RefCell<Note>>> {
        let mut notes: Vec<_> = self.0.notes.borrow().values().cloned().collect();
        notes.sort_by(|a, b| a.borrow().created.total_cmp(&b.borrow().created));
        notes
    }

    /// Open note windows, oldest note first.
    pub fn windows(&self) -> Vec<NoteWindow> {
        let mut wins: Vec<_> = self.0.windows.borrow().values().cloned().collect();
        wins.sort_by(|a, b| a.note.borrow().created.total_cmp(&b.note.borrow().created));
        wins
    }

    pub fn window_for(&self, id: &str) -> Option<NoteWindow> {
        self.window_for_with_position(id, None)
    }

    fn window_for_with_position(
        &self,
        id: &str,
        new_note_position: Option<(NotePosition, Option<String>)>,
    ) -> Option<NoteWindow> {
        if let Some(win) = self.0.windows.borrow().get(id) {
            return Some(win.clone());
        }
        let note = self.0.notes.borrow().get(id).cloned()?;
        let win = NoteWindow::new(self, note);
        let weak = Rc::downgrade(&self.0);
        let id_owned = id.to_string();
        let startup = new_note_position.map(|(position, source)| {
            let activation =
                if self.hypr().is_none() && crate::x11::supports(&gtk::prelude::WidgetExt::display(&win.window)) {
                    gtk::prelude::WidgetExt::realize(&win.window);
                    win.window.surface().as_ref().map(crate::x11::Activation::capture)
                } else {
                    None
                };
            (position, activation, source)
        });
        let initial_position = RefCell::new(startup);
        win.window.connect_map(move |_| {
            if let Some(inner) = weak.upgrade() {
                App(inner).on_note_mapped(&id_owned, initial_position.borrow_mut().take());
            }
        });
        self.0.windows.borrow_mut().insert(id.into(), win.clone());
        Some(win)
    }

    pub fn new_note(&self) {
        self.new_note_from(None, None);
    }

    fn new_note_with_token(&self, token: Option<&str>) {
        self.new_note_from(token, None);
    }

    pub fn new_note_beside(&self, source: &NoteWindow) {
        self.new_note_from(None, Some(source.id()));
    }

    fn new_note_from(&self, token: Option<&str>, source: Option<String>) {
        let (width, height) = self.new_note_size();
        let position = self.new_note_position();
        let pinned = self.0.store.borrow().as_ref().is_none_or(NoteStore::pin_new_notes);
        let color = self.new_note_color();
        let note = Note { width, height, pinned, color: color.into(), ..Note::default() };
        let id = note.id.clone();
        let note = Rc::new(RefCell::new(note));
        self.0.notes.borrow_mut().insert(id.clone(), note.clone());
        self.save_note(&note);
        if let Some(win) = self.window_for_with_position(&id, Some((position, source))) {
            self.0.newest_note_window.set(Some(&win.window));
            if let Some(token) = token
                && !crate::x11::supports(&gtk::prelude::WidgetExt::display(&win.window))
            {
                win.window.set_startup_id(token);
            }
            if self.hypr().is_none() {
                win.request_normal_startup_size(width, height);
            }
            win.editor.show_edit(None);
            gtk::prelude::GtkWindowExt::set_focus(&win.window, Some(&win.editor.edit_view));
            win.show_note();
        }
        self.changed();
    }

    fn new_note_color(&self) -> &'static str {
        let hypr = self.hypr().and_then(|hypr| {
            let workspace = hypr.active_workspace()?;
            Some((workspace, hypr.clients()))
        });
        let colors: Vec<_> = self
            .windows()
            .into_iter()
            .filter(|note| {
                note.window.is_visible()
                    && note.window.surface().is_none_or(|surface| {
                        use gtk::gdk::{Toplevel, ToplevelState, prelude::ToplevelExt};

                        if crate::x11::supports(&surface.display()) {
                            return crate::x11::on_current_desktop(&surface);
                        }
                        if let Some((workspace, clients)) = &hypr
                            && let Some(client) = Hyprland::find_in(clients, &note.initial_title(), None)
                        {
                            return client["workspace"]["id"].as_i64() == Some(*workspace) || client["pinned"] == true;
                        }
                        surface.downcast::<Toplevel>().is_ok_and(|top| {
                            !top.state().intersects(ToplevelState::MINIMIZED | ToplevelState::SUSPENDED)
                        })
                    })
            })
            .map(|note| note.note.borrow().color.clone())
            .collect();
        let mut next_repeated = self.0.next_repeated_color.get();
        let color = theme::next_note_color(colors.iter().map(String::as_str), &mut next_repeated);
        self.0.next_repeated_color.set(next_repeated);
        color
    }

    pub fn show_note(&self, id: &str) {
        if let Some(win) = self.window_for(id) {
            win.show_note();
        }
        self.changed();
    }

    /// Hide the note if it's on screen, otherwise show it.
    pub fn toggle_note(&self, id: &str) {
        let shown = self.is_shown(id);
        if let Some(win) = self.window_for(id) {
            if shown { win.hide_note() } else { win.show_note() }
        }
        self.changed();
    }

    /// Whether note `id` is on screen. After Hide All, notes are still marked
    /// visible (they come back with the next show) but aren't shown.
    pub fn is_shown(&self, id: &str) -> bool {
        self.0.windows.borrow().get(id).is_some_and(|w| w.window.is_visible())
    }

    pub fn show_all(&self) {
        for note in self.notes() {
            let (id, visible) = (note.borrow().id.clone(), note.borrow().visible);
            if visible && let Some(win) = self.window_for(&id) {
                win.window.present();
            }
        }
        self.changed();
    }

    /// Temporarily hide windows; notes stay "open" for the next show/toggle.
    pub fn hide_all(&self) {
        let windows: Vec<_> = self.windows().into_iter().filter(|w| w.window.is_visible()).collect();
        self.sync_visible_geometry(&windows);
        for win in windows {
            win.close_search(false);
            win.close_cleanup();
            win.save_now();
            win.window.set_visible(false);
        }
        self.changed();
    }

    pub fn any_visible(&self) -> bool {
        self.windows().iter().any(|w| w.window.is_visible())
    }

    pub fn delete_note(&self, id: &str) {
        if let Some(store) = self.0.store.borrow().as_ref()
            && let Err(err) = store.delete(id)
        {
            // Keep showing it: it would come back on the next start anyway.
            eprintln!("realer-xpad: could not delete note {id}: {err}");
            return;
        }
        self.0.notes.borrow_mut().remove(id);
        let win = self.0.windows.borrow_mut().remove(id);
        if let Some(win) = win {
            win.close_search(false);
            win.close_cleanup();
            win.window.destroy();
        }
        self.changed();
    }

    /// Delete a note, asking first unless it's empty. The question appears over
    /// `parent`, the window the user asked from (the note or the notes manager).
    pub fn confirm_delete(&self, id: &str, parent: &gtk::Widget) {
        let Some(empty) = self.0.notes.borrow().get(id).map(|n| n.borrow().is_empty()) else { return };
        if empty {
            self.delete_note(id);
            return;
        }
        let dialog = adw::AlertDialog::new(Some("Delete Note?"), Some("The note will be moved to the trash folder."));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("delete", "Delete");
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        let (id, app) = (id.to_string(), Rc::downgrade(&self.0));
        dialog.connect_response(None, move |_, response| {
            if response == "delete"
                && let Some(app) = app.upgrade()
            {
                App(app).delete_note(&id);
            }
        });
        dialog.present(Some(parent));
    }

    pub fn save_note(&self, note: &Rc<RefCell<Note>>) {
        let id = note.borrow().id.clone();
        if !self.0.notes.borrow().contains_key(&id) {
            return; // deleted meanwhile
        }
        let wrote = match self.0.store.borrow().as_ref().map(|store| store.save(&mut note.borrow_mut())) {
            Some(Ok(wrote)) => wrote,
            Some(Err(err)) => {
                eprintln!("realer-xpad: could not save note {id}: {err}");
                false
            }
            None => false,
        };
        if wrote {
            self.changed();
        }
    }

    fn changed(&self) {
        if let Some(m) = self.manager() {
            m.refresh();
        }
    }

    // -- xpad import ----------------------------------------------------

    pub fn xpad_dir(&self) -> PathBuf {
        self.0.xpad_dir.borrow().clone()
    }

    /// Look for xpad notes somewhere else. Used by tests.
    pub fn set_xpad_dir(&self, dir: &Path) {
        *self.0.xpad_dir.borrow_mut() = dir.to_path_buf();
    }

    /// Copy new xpad notes into the store and show the visible ones.
    /// Returns how many notes were imported.
    pub fn import_xpad(&self) -> std::io::Result<usize> {
        let notes = match self.0.store.borrow().as_ref() {
            Some(store) => xpad::import(store, &self.xpad_dir())?,
            None => return Ok(0),
        };
        for note in &notes {
            self.0.notes.borrow_mut().insert(note.id.clone(), Rc::new(RefCell::new(note.clone())));
        }
        for note in notes.iter().filter(|n| n.visible) {
            if let Some(win) = self.window_for(&note.id) {
                win.show_note();
            }
        }
        self.changed();
        Ok(notes.len())
    }

    /// The "Import from xpad" menu entry: import, then say what happened.
    fn import_xpad_and_report(&self) {
        let (heading, body) = match self.import_xpad() {
            Ok(0) => {
                ("No New xpad Notes".to_string(), format!("Nothing to import from {}.", self.xpad_dir().display()))
            }
            Ok(n) => (
                format!("Imported {n} Note{}", if n == 1 { "" } else { "s" }),
                "Your xpad notes are copied over. xpad itself is unchanged.".into(),
            ),
            Err(err) => ("Import Failed".into(), err.to_string()),
        };
        let dialog = adw::AlertDialog::new(Some(&heading), Some(&body));
        dialog.add_response("ok", "OK");
        dialog.present(self.dialog_parent().as_ref());
    }

    /// On a first start without notes, offer to import xpad's notes (once).
    /// Returns whether the offer was shown.
    pub fn offer_xpad_import(&self) -> bool {
        let count = match self.0.store.borrow().as_ref() {
            Some(store) if !xpad::was_offered(store) => xpad::pending(store, &self.xpad_dir()).len(),
            _ => 0,
        };
        if count == 0 {
            return false;
        }
        if let Some(store) = self.0.store.borrow().as_ref() {
            let _ = xpad::mark_offered(store);
        }
        let plural = if count == 1 { "" } else { "s" };
        let dialog = adw::AlertDialog::new(
            Some("Import Your xpad Notes?"),
            Some(&format!(
                "Found {count} note{plural} from xpad. They are copied over with their colours and sizes; xpad itself stays unchanged."
            )),
        );
        let import_label = format!("Import {count} Note{plural}");
        dialog.add_responses(&[("skip", "Start Fresh"), ("import", import_label.as_str())]);
        dialog.set_response_appearance("import", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("import"));
        dialog.set_close_response("skip");
        let weak = Rc::downgrade(&self.0);
        dialog.connect_response(None, move |_, response| {
            let Some(app) = weak.upgrade().map(App) else { return };
            let imported = response == "import" && app.import_xpad().is_ok_and(|n| n > 0);
            if !imported {
                app.new_note();
            }
        });
        // Over the (empty) notes manager, which then lists the imported notes.
        self.open_manager();
        dialog.present(self.dialog_parent().as_ref());
        true
    }

    fn dialog_parent(&self) -> Option<gtk::Widget> {
        self.manager()
            .map(|m| m.window.clone().upcast::<gtk::Widget>())
            .or_else(|| self.0.app.active_window().map(|w| w.upcast::<gtk::Widget>()))
    }

    // -- manager & misc -------------------------------------------------

    /// The open notes manager. Closing its window destroys it, which detaches it
    /// from the application; our own reference would otherwise keep it around.
    pub fn manager(&self) -> Option<Manager> {
        let manager = self.0.manager.borrow().clone()?;
        if manager.window.application().is_none() {
            self.0.manager.borrow_mut().take();
            return None;
        }
        Some(manager)
    }

    pub fn open_manager(&self) {
        let existing = self.manager();
        let manager = existing.unwrap_or_else(|| {
            let m = Manager::new(self);
            *self.0.manager.borrow_mut() = Some(m.clone());
            m
        });
        manager.refresh();
        manager.window.present();
    }

    pub fn avoid_overlap(&self) -> bool {
        self.0.store.borrow().as_ref().is_none_or(NoteStore::avoid_overlap)
    }

    pub fn rich_copy(&self) -> bool {
        self.0.store.borrow().as_ref().is_none_or(NoteStore::rich_copy)
    }

    pub fn new_note_size(&self) -> (i32, i32) {
        self.0.store.borrow().as_ref().map_or(DEFAULT_SIZE, NoteStore::new_note_size)
    }

    pub fn new_note_position(&self) -> NotePosition {
        self.0.store.borrow().as_ref().map_or(NotePosition::default(), NoteStore::new_note_position)
    }

    pub fn can_pin(&self) -> bool {
        self.hypr().is_some() || gtk::gdk::Display::default().is_some_and(|display| crate::x11::supports(&display))
    }

    pub fn can_position_notes(&self) -> bool {
        self.hypr().is_some() || gtk::gdk::Display::default().is_some_and(|display| crate::x11::supports(&display))
    }

    fn open_preferences(&self) {
        if let Some(window) = self.0.preferences.upgrade().filter(|window| window.application().is_some()) {
            window.present();
            return;
        }

        let window = adw::PreferencesWindow::builder()
            .application(&self.0.app)
            .title("Preferences")
            .default_width(460)
            .default_height(480)
            .search_enabled(false)
            .build();
        let page = adw::PreferencesPage::builder().title("New Notes").build();
        let group = adw::PreferencesGroup::builder().title("Default note size").build();
        let (width, height) = self.new_note_size();
        for (title, min, value, is_width) in
            [("Width", MIN_NOTE_SIZE.0, width, true), ("Height", MIN_NOTE_SIZE.1, height, false)]
        {
            let row = adw::SpinRow::with_range(min.into(), MAX_NOTE_SIZE.into(), 1.0);
            row.set_title(title);
            row.set_subtitle("Pixels");
            row.set_value(value.into());
            let weak = Rc::downgrade(&self.0);
            row.connect_value_notify(move |row| {
                let Some(inner) = weak.upgrade() else { return };
                let store = inner.store.borrow();
                let Some(store) = store.as_ref() else { return };
                let (width, height) = store.new_note_size();
                let old = if is_width { width } else { height };
                let value = row.value().round() as i32;
                if value != old {
                    let (width, height) = if is_width { (value, height) } else { (width, value) };
                    if let Err(err) = store.set_new_note_size(width, height) {
                        row.set_value(old.into());
                        App(inner.clone()).preferences_save_error(&err);
                    }
                }
            });
            group.add(&row);
        }
        page.add(&group);

        let group = adw::PreferencesGroup::new();
        let model = gtk::StringList::new(&["Top left", "Top right", "Bottom left", "Bottom right", "Center"]);
        let position = adw::ComboRow::builder().title("Default note position").model(&model).build();
        position.set_selected(self.new_note_position().index());
        if !self.can_position_notes() {
            position.set_subtitle(
                "This Wayland session does not allow applications to position their own windows. The setting applies on X11 or Hyprland.",
            );
        }
        let weak = Rc::downgrade(&self.0);
        position.connect_selected_notify(move |row| {
            let Some(inner) = weak.upgrade() else { return };
            let Some(position) = NotePosition::from_index(row.selected()) else { return };
            let store = inner.store.borrow();
            let Some(store) = store.as_ref() else { return };
            let old = store.new_note_position();
            if position != old
                && let Err(err) = store.set_new_note_position(position)
            {
                row.set_selected(old.index());
                App(inner.clone()).preferences_save_error(&err);
            }
        });
        group.add(&position);
        let avoid = adw::SwitchRow::builder().title("Automatically avoid overlapping notes").build();
        avoid.set_active(self.avoid_overlap());
        if !self.can_position_notes() {
            avoid.set_subtitle("Unavailable on this Wayland compositor.");
        }
        let weak = Rc::downgrade(&self.0);
        avoid.connect_active_notify(move |row| {
            let Some(inner) = weak.upgrade() else { return };
            let store = inner.store.borrow();
            let Some(store) = store.as_ref() else { return };
            if let Err(err) = store.set_setting("avoid-note-overlap", &row.is_active().to_string()) {
                App(inner.clone()).preferences_save_error(&err);
            }
        });
        group.add(&avoid);
        page.add(&group);

        let group = adw::PreferencesGroup::new();
        let formats = gtk::StringList::new(&["Rich text", "Plain text"]);
        let copy = adw::ComboRow::builder().title("Copy all format").model(&formats).build();
        copy.set_selected(u32::from(!self.rich_copy()));
        let weak = Rc::downgrade(&self.0);
        copy.connect_selected_notify(move |row| {
            let Some(inner) = weak.upgrade() else { return };
            let store = inner.store.borrow();
            let Some(store) = store.as_ref() else { return };
            let format = if row.selected() == 0 { "rich" } else { "plain" };
            if let Err(err) = store.set_setting("copy-all-format", format) {
                App(inner.clone()).preferences_save_error(&err);
            }
        });
        group.add(&copy);
        page.add(&group);

        let group = adw::PreferencesGroup::new();
        let pin = adw::SwitchRow::builder().title("Pin new notes to top").build();
        pin.set_active(self.0.store.borrow().as_ref().is_none_or(NoteStore::pin_new_notes));
        if !self.can_pin() {
            pin.set_subtitle("Pinning is unavailable in this session. This setting applies on X11 or Hyprland.");
        }
        let weak = Rc::downgrade(&self.0);
        pin.connect_active_notify(move |pin| {
            let Some(inner) = weak.upgrade() else { return };
            let store = inner.store.borrow();
            let Some(store) = store.as_ref() else { return };
            let old = store.pin_new_notes();
            if pin.is_active() != old
                && let Err(err) = store.set_pin_new_notes(pin.is_active())
            {
                pin.set_active(old);
                App(inner.clone()).preferences_save_error(&err);
            }
        });
        group.add(&pin);
        page.add(&group);
        window.add(&page);
        self.0.preferences.set(Some(&window));
        window.present();
    }

    fn preferences_save_error(&self, err: &std::io::Error) {
        let error = adw::AlertDialog::builder().heading("Could Not Save Preferences").body(err.to_string()).build();
        error.add_response("close", "Close");
        if let Some(window) = self.0.preferences.upgrade() {
            error.present(Some(&window));
        }
    }

    fn open_folder(&self) {
        let file = gio::File::for_path(self.store_dir());
        let parent = self.manager().map(|m| m.window.clone().upcast::<gtk::Window>());
        gtk::FileLauncher::new(Some(&file)).launch(parent.as_ref(), gio::Cancellable::NONE, |_| {});
    }

    fn about(&self) {
        let about = adw::AboutDialog::builder()
            .application_name(APP_NAME)
            .version(VERSION)
            .developer_name("giosuel")
            .application_icon(APP_ID)
            .license_type(gtk::License::Agpl30)
            .website("https://realer-xpad.giosuel.ch/")
            .issue_url("https://github.com/giosuel/realer-xpad/issues")
            .comments("Sticky notes with Markdown and drawing.\nPowered by Rust 🦀")
            .build();
        about.present(self.dialog_parent().as_ref());
    }

    // -- Hyprland -------------------------------------------------------

    fn on_note_mapped(
        &self,
        id: &str,
        startup: Option<(NotePosition, Option<crate::x11::Activation>, Option<String>)>,
    ) {
        let Some(win) = self.0.windows.borrow().get(id).cloned() else { return };
        let Some(hypr) = self.hypr() else {
            if let Some((position, Some(activation), source)) = startup
                && let Some(surface) = win.window.surface()
            {
                let window = win.window.downgrade();
                let app = Rc::downgrade(&self.0);
                let mut placement = crate::x11::Placement::default();
                let mut attempts = 0;
                glib::timeout_add_local(Duration::from_millis(25), move || {
                    let Some(window) = window.upgrade() else { return glib::ControlFlow::Break };
                    if !window.is_mapped() || surface.is_destroyed() {
                        return glib::ControlFlow::Break;
                    }
                    attempts += 1;
                    // KWin's initial size hints are temporarily fixed by
                    // request_normal_startup_size. Wait until resizing is enabled.
                    let (others, source_surface) = app.upgrade().map_or_else(
                        || (Vec::new(), None),
                        |inner| {
                            let app = App(inner);
                            if !app.avoid_overlap() {
                                return (Vec::new(), None);
                            }
                            let others = app
                                .windows()
                                .into_iter()
                                .filter_map(|w| {
                                    (w.window != window && w.window.is_mapped()).then(|| w.window.surface()).flatten()
                                })
                                .collect();
                            let origin = source
                                .as_ref()
                                .and_then(|id| app.0.windows.borrow().get(id).cloned())
                                .and_then(|w| w.window.surface());
                            (others, origin)
                        },
                    );
                    let placed = window.is_resizable()
                        && placement.advance_smart(&surface, position, &others, source_surface.as_ref(), true);
                    if !placed && attempts < 2 * PLACE_RETRIES {
                        return glib::ControlFlow::Continue;
                    }
                    if !placed {
                        eprintln!("realer-xpad: could not verify the new note position on X11");
                    }
                    if !window.is_active()
                        && app.upgrade().is_some_and(|app| app.newest_note_window.upgrade().as_ref() == Some(&window))
                    {
                        activation.finish(&surface);
                    }
                    glib::ControlFlow::Break
                });
            }
            if win.note.borrow().pinned {
                self.apply_pin(&win);
            }
            return;
        };
        let (new_note_position, source) =
            startup.map_or((None, None), |(position, _, source)| (Some(position), source));
        let title = win.initial_title();
        let app = self.clone();
        let mut attempts = 0;
        glib::timeout_add_local(Duration::from_millis(50), move || {
            attempts += 1;
            let Some(client) = hypr.find(&title, None) else {
                return if attempts < PLACE_RETRIES { glib::ControlFlow::Continue } else { glib::ControlFlow::Break };
            };
            let note = win.note.borrow().clone();
            let address = client["address"].as_str().unwrap_or_default();
            let saved_position = note.x.zip(note.y);
            let position = saved_position.or_else(|| {
                new_note_position.and_then(|position| {
                    if !app.avoid_overlap() {
                        return hypr.default_position(&client, position, note.width, note.height);
                    }
                    let clients = hypr.clients();
                    let visible = app.windows();
                    let origin = source.as_ref().and_then(|id| {
                        visible
                            .iter()
                            .find(|w| w.id() == *id)
                            .and_then(|w| Hyprland::find_in(&clients, &w.initial_title(), None))
                    });
                    let obstacles: Vec<_> = visible
                        .iter()
                        .filter(|w| w.id() != note.id && w.window.is_mapped())
                        .filter_map(|w| Hyprland::find_in(&clients, &w.initial_title(), None))
                        .filter(|other| {
                            other["workspace"]["id"] == client["workspace"]["id"] || other["pinned"] == true
                        })
                        .map(Hyprland::geometry)
                        .collect();
                    hypr.smart_position(
                        origin.unwrap_or(&client),
                        position,
                        note.width,
                        note.height,
                        &obstacles,
                        origin.map(Hyprland::geometry),
                    )
                })
            });
            if saved_position.is_none()
                && let Some((x, y)) = position
            {
                let mut current = win.note.borrow_mut();
                current.x = Some(x);
                current.y = Some(y);
                drop(current);
                app.save_note(&win.note);
            } else if new_note_position.is_some() && position.is_none() {
                eprintln!("realer-xpad: could not determine the new note's Hyprland work area");
            }
            hypr.place(address, position, note.width, note.height);
            if note.pinned {
                let mut floating = client.clone();
                floating["floating"] = true.into();
                hypr.set_pinned(&floating, true);
            }
            win.window.set_title(Some(&note.title()));
            glib::ControlFlow::Break
        });
    }

    pub fn apply_pin(&self, win: &NoteWindow) {
        let pinned = win.note.borrow().pinned;
        if let Some(hypr) = self.hypr() {
            if let Some(client) = hypr.find(&win.initial_title(), None) {
                hypr.set_pinned(&client, pinned);
            }
        } else if let Some(surface) = win.window.surface() {
            crate::x11::set_above(&surface, pinned);
        }
    }

    /// Copy the window's compositor geometry into its note.
    pub fn sync_geometry(&self, win: &NoteWindow) {
        self.sync_visible_geometry(std::slice::from_ref(win));
    }

    /// Copy the compositor geometry of the visible `windows` into their notes,
    /// with one request to Hyprland. Returns the windows that changed.
    fn sync_visible_geometry<'a>(&self, windows: &'a [NoteWindow]) -> Vec<&'a NoteWindow> {
        let Some(hypr) = self.hypr() else { return Vec::new() };
        let visible: Vec<_> = windows.iter().filter(|w| w.window.is_visible()).collect();
        if visible.is_empty() {
            return Vec::new();
        }
        let clients = hypr.clients();
        visible
            .into_iter()
            .filter(|win| {
                let Some(client) = Hyprland::find_in(&clients, &win.initial_title(), None) else { return false };
                let (x, y, w, h) = Hyprland::geometry(client);
                let mut note = win.note.borrow_mut();
                if w <= 0 || h <= 0 || (note.x, note.y, note.width, note.height) == (Some(x), Some(y), w, h) {
                    return false;
                }
                (note.x, note.y, note.width, note.height) = (Some(x), Some(y), w, h);
                true
            })
            .collect()
    }

    fn poll_geometry(&self) {
        let windows = self.windows();
        for win in self.sync_visible_geometry(&windows) {
            self.save_note(&win.note);
        }
    }
}

pub fn run() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    App::new(None, true, Some(APP_ID)).run(&args)
}
