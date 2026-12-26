//! GTK3 client-side decorations for the main Linux window only.

use crate::settings::ThemePreference;
use gtk::prelude::*;
use gtk::{gdk, glib};
use tauri::Manager;

const HEADER_CLASS: &str = "float-main-header";

/// Called on the GTK thread just after Tauri installs the app menu.
pub(super) fn mount_menu<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    let Some(main) = app.get_webview_window("main") else {
        return;
    };
    let (Ok(window), Ok(content)) = (main.gtk_window(), main.default_vbox()) else {
        return;
    };

    // Muda mounts the new bar directly in Tao's default box. Move the actual
    // widget: Muda retains ownership, including its GtkWindow accelerator group
    // and menu event wiring. On replacement Muda destroys that same widget in
    // its current parent and puts a fresh bar back in the default box.
    let Some(menu) = content
        .children()
        .into_iter()
        .find_map(|child| child.downcast::<gtk::MenuBar>().ok())
    else {
        return;
    };
    let Some(header) = current_header(&window).or_else(|| create_header(&window)) else {
        return;
    };
    content.remove(&menu);
    header.pack_start(&menu);
    menu.show();
}

fn current_header(window: &gtk::ApplicationWindow) -> Option<gtk::HeaderBar> {
    window
        .titlebar()?
        .downcast::<gtk::EventBox>()
        .ok()?
        .child()?
        .downcast::<gtk::HeaderBar>()
        .ok()
        .filter(|header| header.style_context().has_class(HEADER_CLASS))
}

/// Tao's configure event includes the CSD chrome, but its resize request uses
/// GTK's client dimensions. Persist the matching client size to avoid growth
/// across restarts.
pub(super) fn client_size<R: tauri::Runtime>(
    main: &tauri::WebviewWindow<R>,
) -> Option<tauri::LogicalSize<f64>> {
    let window = main.gtk_window().ok()?;
    current_header(&window)?;
    let (width, height) = window.size();
    Some(tauri::LogicalSize::new(f64::from(width), f64::from(height)))
}

fn create_header(window: &gtk::ApplicationWindow) -> Option<gtk::HeaderBar> {
    // Tauri creates main hidden. Never unrealize a live toplevel (WebKit and
    // the compositor may already hold its native handle). Tao's initial Wayland
    // titlebar is an EventBox; leave any other custom titlebar undisturbed.
    if window.is_realized()
        || !window.is_decorated()
        || std::env::var_os("GTK_CSD").is_some_and(|value| value == "0")
        || window
            .titlebar()
            .is_some_and(|bar| !bar.is::<gtk::EventBox>())
    {
        return None;
    }

    let header = gtk::HeaderBar::new();
    header.style_context().add_class(HEADER_CLASS);
    header.set_show_close_button(true); // GTK uses the desktop's decoration layout.
    header.set_has_subtitle(false);
    let title = gtk::Label::new(None);
    title.style_context().add_class("title");
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.set_max_width_chars(45);
    // Keep the actual GtkWindow title (including any later updates) as the source
    // of truth. Ellipsizing affects only this label, not the WM/taskbar title.
    window
        .bind_property("title", &title, "label")
        .sync_create()
        .build();
    window
        .bind_property("title", &title, "tooltip-text")
        .sync_create()
        .build();
    title.show();
    header.set_custom_title(Some(&title));
    // Route blank-area events through a child input window. For events
    // targeting the toplevel, Tao stops the button/motion signals before GTK
    // gets to its native titlebar gestures. Keep menu and button input above
    // this event box so they handle their own events as usual.
    let surface = gtk::EventBox::new();
    surface.add(&header);
    // Installing an EventBox (not a HeaderBar) leaves the GtkWindow title
    // intact. Keep the theme's titlebar styling on the actual header.
    window.set_titlebar(Some(&surface));
    surface.style_context().remove_class("titlebar");
    header.style_context().add_class("titlebar");
    if current_header(window).as_ref() != Some(&header) {
        return None;
    }
    window.connect_event(resize_from_csd_handle);
    let css = gtk::CssProvider::new();
    if css
        .load_from_data(include_bytes!("linux_header.css"))
        .is_ok()
        && let Some(screen) = gtk::prelude::WidgetExt::screen(window)
    {
        gtk::StyleContext::add_provider_for_screen(
            &screen,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    header.show();
    surface.show();
    Some(header)
}

fn resize_from_csd_handle(
    window: &gtk::ApplicationWindow,
    event: &gdk::Event,
) -> glib::Propagation {
    use gdk::WindowEdge::{East, North, NorthEast, NorthWest, South, SouthEast, SouthWest, West};

    // GtkWindow owns eight input-only resize handles. Unlike the titlebar,
    // these still target the toplevel, so handle them on the generic event
    // signal before Tao consumes the more specific button-press-event.
    let Some(button) = event.downcast_ref::<gdk::EventButton>() else {
        return glib::Propagation::Proceed;
    };
    if button.event_type() != gdk::EventType::ButtonPress || button.button() != 1 {
        return glib::Propagation::Proceed;
    }
    let (Some(frame), Some(handle), Some(device)) =
        (window.window(), event.window(), event.device())
    else {
        return glib::Propagation::Proceed;
    };
    if !handle.is_input_only()
        || handle.parent().as_ref() != Some(&frame)
        || gtk::event_widget(&mut event.clone()).as_ref() != Some(window.upcast_ref())
    {
        return glib::Propagation::Proceed;
    }
    // Use the actual shaped handle GTK hit-tested, rather than guessing a
    // resize margin (which depends on the theme, scale and window state).
    let (x, y, width, height) = handle.geometry();
    let side = |start, size, middle| {
        if start + size <= middle {
            -1
        } else if start >= middle {
            1
        } else {
            0
        }
    };
    let edge = match (
        side(x, width, frame.width() / 2),
        side(y, height, frame.height() / 2),
    ) {
        (-1, -1) => NorthWest,
        (0, -1) => North,
        (1, -1) => NorthEast,
        (-1, 0) => West,
        (1, 0) => East,
        (-1, 1) => SouthWest,
        (0, 1) => South,
        (1, 1) => SouthEast,
        _ => return glib::Propagation::Proceed,
    };
    let (root_x, root_y) = button.root();
    frame.begin_resize_drag_for_device(
        edge,
        &device,
        1,
        root_x as i32,
        root_y as i32,
        button.time(),
    );
    glib::Propagation::Stop
}

/// Explicit preferences match Float's web palette; System retains the GTK theme.
pub(super) fn apply_theme<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    preference: ThemePreference,
) {
    let Some(header) = app
        .get_webview_window("main")
        .and_then(|main| main.gtk_window().ok())
        .and_then(|window| current_header(&window))
    else {
        return;
    };
    let style = header.style_context();
    style.remove_class("float-light");
    style.remove_class("float-dark");
    match preference {
        ThemePreference::Light => style.add_class("float-light"),
        ThemePreference::Dark => style.add_class("float-dark"),
        ThemePreference::System => (),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::menu::{Menu, MenuItem, Submenu};

    #[test]
    #[ignore = "requires a GTK display with CSD available"]
    fn installs_and_replaces_the_live_tauri_menu_without_changing_accelerators() {
        let app = tauri::Builder::<tauri::Wry>::default()
            .any_thread()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let make_window = |label| {
            tauri::WebviewWindowBuilder::new(&app, label, tauri::WebviewUrl::default())
                .visible(false)
                .title("Float DAW")
                .inner_size(960.0, 640.0)
                .build()
                .unwrap()
        };
        let main = make_window("main");
        let other = make_window("other");
        let window = main.gtk_window().unwrap();
        let content = main.default_vbox().unwrap();
        let other_window = other.gtk_window().unwrap();
        let system_titlebar = other_window.titlebar();
        let other_content = other.default_vbox().unwrap();
        gtk::CssProvider::new()
            .load_from_data(include_bytes!("linux_header.css"))
            .unwrap();
        let menu_bars = |children: Vec<gtk::Widget>| {
            children
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::MenuBar>().ok())
                .collect::<Vec<_>>()
        };

        for (index, labels) in [
            ["File", "Edit", "Transport", "View", "Window", "Help"],
            [
                "ファイル",
                "編集",
                "トランスポート",
                "表示",
                "ウインドウ",
                "ヘルプ",
            ],
            ["File", "Edit", "Transport", "View", "Window", "Help"],
        ]
        .into_iter()
        .enumerate()
        {
            let item = MenuItem::with_id(&app, "file.new", "New", true, Some("Ctrl+N")).unwrap();
            let menu = Menu::new(&app).unwrap();
            for label in labels {
                let submenu = Submenu::new(&app, label, true).unwrap();
                if label == labels[0] {
                    submenu.append(&item).unwrap();
                }
                menu.append(&submenu).unwrap();
            }
            crate::install_native_menu(app.handle(), menu).unwrap();
            let header = current_header(&window).expect("main must have an integrated header");
            let surface = window
                .titlebar()
                .unwrap()
                .downcast::<gtk::EventBox>()
                .unwrap();
            assert!(surface.is_visible_window());
            assert!(!surface.is_above_child());
            assert!(header.shows_close_button());
            assert!(menu_bars(content.children()).is_empty());
            let bars = menu_bars(header.children());
            assert_eq!(bars.len(), 1);
            let actual: Vec<_> = bars[0]
                .children()
                .into_iter()
                .map(|child| {
                    // Muda puts a boxed label inside each top-level submenu item.
                    child
                        .downcast::<gtk::MenuItem>()
                        .unwrap()
                        .child()
                        .unwrap()
                        .downcast::<gtk::Box>()
                        .unwrap()
                        .children()
                        .into_iter()
                        .find_map(|widget| widget.downcast::<gtk::Label>().ok())
                        .unwrap()
                        .text()
                })
                .collect();
            assert_eq!(actual, labels);
            assert_eq!(gtk::accel_groups_from_object(&window).len(), 1);
            assert_eq!(gtk::accel_groups_from_object(&other_window).len(), 1);
            assert_eq!(other_window.titlebar(), system_titlebar);
            assert_eq!(menu_bars(other_content.children()).len(), 1);
            if index == 0 {
                assert_eq!(window.title().as_deref(), Some("Float DAW"));
            }
            let long_title = "長いプロジェクト名".repeat(60);
            window.set_title(&long_title);
            let title = header
                .custom_title()
                .unwrap()
                .downcast::<gtk::Label>()
                .unwrap();
            assert_eq!(title.text(), long_title);
            assert_eq!(title.ellipsize(), gtk::pango::EllipsizeMode::End);
            assert!(header.preferred_width().0 < 960);

            if index == 0 {
                // Realized windows can't accept a *new* titlebar, but an existing
                // one must still receive later menu replacements. Other remains
                // on the original titlebar and with its own ordinary menu.
                window.show_all();
                other_window.realize();
                assert!(create_header(&other_window).is_none());
                assert_eq!(
                    client_size(&main),
                    Some(tauri::LogicalSize::new(960.0, 640.0))
                );
                assert!(client_size(&other).is_none());
            }
            assert!(gtk::accel_groups_activate(
                &window,
                *gtk::gdk::keys::constants::n,
                gtk::gdk::ModifierType::CONTROL_MASK,
            ));
        }
        apply_theme(app.handle(), ThemePreference::Dark);
        let style = current_header(&window).unwrap().style_context();
        assert!(style.has_class("float-dark"));
        apply_theme(app.handle(), ThemePreference::Light);
        assert!(style.has_class("float-light"));
        assert!(!style.has_class("float-dark"));
        apply_theme(app.handle(), ThemePreference::System);
        assert!(!style.has_class("float-light"));
    }
}
