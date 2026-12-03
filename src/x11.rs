//! X11 helpers for keep-above and initial note placement.

use std::ffi::{c_int, c_long, c_uchar, c_ulong, c_void};

use gtk::{gdk, glib::translate::ToGlibPtr};

use crate::store::NotePosition;

#[repr(C)]
struct ClientMessage {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut c_void,
    window: c_ulong,
    message_type: c_ulong,
    format: c_int,
    data: [c_long; 5],
}

// Xlib defines XEvent as a union with space for 24 longs.
#[repr(C)]
union XEvent {
    client: std::mem::ManuallyDrop<ClientMessage>,
    padding: [c_long; 24],
}

#[link(name = "gtk-4")]
unsafe extern "C" {
    fn gdk_x11_display_get_xdisplay(display: *mut gdk::ffi::GdkDisplay) -> *mut c_void;
    fn gdk_x11_display_get_xrootwindow(display: *mut gdk::ffi::GdkDisplay) -> c_ulong;
    fn gdk_x11_surface_get_xid(surface: *mut gdk::ffi::GdkSurface) -> c_ulong;
}

#[link(name = "X11")]
unsafe extern "C" {
    fn XInternAtom(display: *mut c_void, name: *const std::ffi::c_char, only_if_exists: c_int) -> c_ulong;
    fn XSendEvent(display: *mut c_void, window: c_ulong, propagate: c_int, mask: c_long, event: *mut XEvent) -> c_int;
    fn XFlush(display: *mut c_void) -> c_int;
    fn XGetWindowProperty(
        display: *mut c_void,
        window: c_ulong,
        property: c_ulong,
        long_offset: c_long,
        long_length: c_long,
        delete: c_int,
        req_type: c_ulong,
        actual_type_return: *mut c_ulong,
        actual_format_return: *mut c_int,
        nitems_return: *mut c_ulong,
        bytes_after_return: *mut c_ulong,
        prop_return: *mut *mut c_uchar,
    ) -> c_int;
    fn XFree(data: *mut c_void) -> c_int;
}

pub fn supports(display: &gdk::Display) -> bool {
    use gtk::prelude::*;
    display.type_().name() == "GdkX11Display"
}

unsafe fn cardinal_property(
    display: *mut c_void,
    window: c_ulong,
    name: *const std::ffi::c_char,
) -> Option<Vec<c_ulong>> {
    let atom = unsafe { XInternAtom(display, name, 0) };
    let mut actual_type = 0;
    let mut actual_format = 0;
    let mut item_count = 0;
    let mut bytes_after = 0;
    let mut data: *mut c_uchar = std::ptr::null_mut();
    let status = unsafe {
        XGetWindowProperty(
            display,
            window,
            atom,
            0,
            4096,
            0,
            0,
            &mut actual_type,
            &mut actual_format,
            &mut item_count,
            &mut bytes_after,
            &mut data,
        )
    };
    if status != 0 || actual_format != 32 || data.is_null() {
        if !data.is_null() {
            unsafe { XFree(data.cast()) };
        }
        return None;
    }
    let values = unsafe { std::slice::from_raw_parts(data.cast::<c_ulong>(), item_count as usize).to_vec() };
    unsafe { XFree(data.cast()) };
    Some(values)
}

fn intersect(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> Option<(i32, i32, i32, i32)> {
    let left = a.0.max(b.0);
    let top = a.1.max(b.1);
    let right = a.0.saturating_add(a.2).min(b.0.saturating_add(b.2));
    let bottom = a.1.saturating_add(a.3).min(b.1.saturating_add(b.3));
    (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
}

unsafe fn ewmh_work_area(display: *mut c_void, root: c_ulong) -> Option<(i32, i32, i32, i32)> {
    let desktop = unsafe { cardinal_property(display, root, c"_NET_CURRENT_DESKTOP".as_ptr()) }
        .and_then(|values| values.first().copied())
        .unwrap_or(0) as usize;
    let values = unsafe { cardinal_property(display, root, c"_NET_WORKAREA".as_ptr()) }?;
    let start = desktop.checked_mul(4)?;
    if values.len() < start + 4 {
        return None;
    }
    let coordinate = |index: usize| values[start + index] as u32 as i32;
    let area = (coordinate(0), coordinate(1), coordinate(2), coordinate(3));
    (area.2 > 0 && area.3 > 0).then_some(area)
}

/// Place a newly created note in the selected monitor's usable work area.
/// EWMH work area accounts for panels such as KDE Plasma's taskbar.
pub fn place_new_note(surface: &gdk::Surface, position: NotePosition, width: i32, height: i32) -> bool {
    use gtk::prelude::*;

    if surface.is_destroyed() {
        return false;
    }
    let display = surface.display();
    if !supports(&display) {
        return false;
    }
    let Some(monitor) = display.monitor_at_surface(surface) else { return false };
    let geometry = monitor.geometry();
    let monitor_area = (geometry.x(), geometry.y(), geometry.width(), geometry.height());

    unsafe {
        let xdisplay = gdk_x11_display_get_xdisplay(display.to_glib_none().0);
        let root = gdk_x11_display_get_xrootwindow(display.to_glib_none().0);
        let area = ewmh_work_area(xdisplay, root)
            .and_then(|work_area| intersect(work_area, monitor_area))
            // Older/non-EWMH window managers: keep a conservative bottom inset
            // for the common bottom-panel layout.
            .unwrap_or((monitor_area.0, monitor_area.1, monitor_area.2, monitor_area.3.saturating_sub(56).max(1)));
        let (x, y) = position.coordinates(area, width, height, 16);
        let xid = gdk_x11_surface_get_xid(surface.to_glib_none().0);
        let moveresize = XInternAtom(xdisplay, c"_NET_MOVERESIZE_WINDOW".as_ptr(), 0);
        if moveresize == 0 {
            return false;
        }
        let mut event = XEvent { padding: [0; 24] };
        event.client = std::mem::ManuallyDrop::new(ClientMessage {
            kind: 33, // ClientMessage
            serial: 0,
            send_event: 0,
            display: xdisplay,
            window: xid,
            message_type: moveresize,
            format: 32,
            // Static gravity; position fields supplied by an application request.
            data: [c_long::from(10 | (1 << 8) | (1 << 9) | (1 << 12)), c_long::from(x), c_long::from(y), 0, 0],
        });
        let root_mask = (1 << 19) | (1 << 20); // SubstructureNotifyMask | SubstructureRedirectMask
        let sent = XSendEvent(xdisplay, root, 0, root_mask, &mut event);
        XFlush(xdisplay);
        sent != 0
    }
}

pub fn set_above(surface: &gdk::Surface, above: bool) {
    use gtk::prelude::*;
    let display = surface.display();
    if !supports(&display) || surface.is_destroyed() {
        return;
    }
    // The surface owns a live XID on this X11 display. EWMH asks the window
    // manager to change _NET_WM_STATE on the root window when changing state.
    unsafe {
        let xdisplay = gdk_x11_display_get_xdisplay(display.to_glib_none().0);
        let root = gdk_x11_display_get_xrootwindow(display.to_glib_none().0);
        let xid = gdk_x11_surface_get_xid(surface.to_glib_none().0);
        let state = XInternAtom(xdisplay, c"_NET_WM_STATE".as_ptr(), 0);
        let above_atom = XInternAtom(xdisplay, c"_NET_WM_STATE_ABOVE".as_ptr(), 0);
        let mut event = XEvent { padding: [0; 24] };
        event.client = std::mem::ManuallyDrop::new(ClientMessage {
            kind: 33, // ClientMessage
            serial: 0,
            send_event: 0,
            display: xdisplay,
            window: xid,
            message_type: state,
            format: 32,
            data: [c_long::from(above), above_atom as c_long, 0, 1, 0],
        });
        let root_mask = (1 << 19) | (1 << 20); // SubstructureNotifyMask | SubstructureRedirectMask
        XSendEvent(xdisplay, root, 0, root_mask, &mut event);
        XFlush(xdisplay);
    }
}
