//! X11 helpers for keep-above and initial note placement.

use std::ffi::{c_int, c_long, c_uchar, c_uint, c_ulong, c_void};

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
    fn gdk_x11_display_error_trap_push(display: *mut gdk::ffi::GdkDisplay);
    fn gdk_x11_display_error_trap_pop_ignored(display: *mut gdk::ffi::GdkDisplay);
    fn gdk_x11_get_server_time(surface: *mut gdk::ffi::GdkSurface) -> u32;
    fn gdk_x11_surface_set_user_time(surface: *mut gdk::ffi::GdkSurface, time: u32);
    fn gdk_x11_surface_get_xid(surface: *mut gdk::ffi::GdkSurface) -> c_ulong;
}

#[link(name = "X11")]
unsafe extern "C" {
    fn XInternAtom(display: *mut c_void, name: *const std::ffi::c_char, only_if_exists: c_int) -> c_ulong;
    fn XSendEvent(display: *mut c_void, window: c_ulong, propagate: c_int, mask: c_long, event: *mut XEvent) -> c_int;
    fn XGetGeometry(
        display: *mut c_void,
        drawable: c_ulong,
        root: *mut c_ulong,
        x: *mut c_int,
        y: *mut c_int,
        width: *mut c_uint,
        height: *mut c_uint,
        border: *mut c_uint,
        depth: *mut c_uint,
    ) -> c_int;
    fn XTranslateCoordinates(
        display: *mut c_void,
        source: c_ulong,
        dest: c_ulong,
        source_x: c_int,
        source_y: c_int,
        dest_x: *mut c_int,
        dest_y: *mut c_int,
        child: *mut c_ulong,
    ) -> c_int;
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

pub fn on_current_desktop(surface: &gdk::Surface) -> bool {
    use gtk::prelude::*;

    let display = surface.display();
    let display = display.to_glib_none().0;
    unsafe {
        let raw = gdk_x11_display_get_xdisplay(display);
        gdk_x11_display_error_trap_push(display);
        let root = gdk_x11_display_get_xrootwindow(display);
        let current = property(raw, root, c"_NET_CURRENT_DESKTOP".as_ptr()).and_then(|v| v.first().copied());
        let window = gdk_x11_surface_get_xid(surface.to_glib_none().0);
        let desktop = property(raw, window, c"_NET_WM_DESKTOP".as_ptr()).and_then(|v| v.first().copied());
        let hidden = property(raw, window, c"_NET_WM_STATE".as_ptr())
            .is_some_and(|v| v.contains(&XInternAtom(raw, c"_NET_WM_STATE_HIDDEN".as_ptr(), 0)));
        gdk_x11_display_error_trap_pop_ignored(display);
        !hidden
            && desktop.zip(current).is_none_or(|(desktop, current)| desktop == current || desktop as u32 == u32::MAX)
    }
}

unsafe fn property(display: *mut c_void, window: c_ulong, name: *const std::ffi::c_char) -> Option<Vec<c_ulong>> {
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

type Rect = (i32, i32, i32, i32);
type Position = (i32, i32);
type PositionScore = (i64, i64, usize, i64);
type ScoredPosition = (PositionScore, Position);

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let left = a.0.max(b.0);
    let top = a.1.max(b.1);
    let right = a.0.saturating_add(a.2).min(b.0.saturating_add(b.2));
    let bottom = a.1.saturating_add(a.3).min(b.1.saturating_add(b.3));
    (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
}

unsafe fn geometry(display: *mut c_void, xid: c_ulong) -> Option<Rect> {
    let (mut root, mut x, mut y, mut width, mut height, mut border, mut depth) = (0, 0, 0, 0, 0, 0, 0);
    if unsafe {
        XGetGeometry(display, xid, &mut root, &mut x, &mut y, &mut width, &mut height, &mut border, &mut depth)
    } == 0
    {
        return None;
    }
    let mut child = 0;
    if xid != root && unsafe { XTranslateCoordinates(display, xid, root, 0, 0, &mut x, &mut y, &mut child) } == 0 {
        return None;
    }
    Some((x, y, width as i32, height as i32))
}

fn device_rect(rect: &gdk::Rectangle, scale: i32) -> Rect {
    (rect.x() * scale, rect.y() * scale, rect.width() * scale, rect.height() * scale)
}

/// EWMH struts are in root pixels, and their spans include both endpoints.
fn reserve_panels(monitor: Rect, root: Rect, struts: &[[i32; 12]]) -> Option<Rect> {
    let (_, _, rw, rh) = root;
    let (mx, my, mw, mh) = monitor;
    let (mut left, mut top, mut right, mut bottom) = (mx, my, mx + mw, my + mh);
    for &[l, r, t, b, ly0, ly1, ry0, ry1, tx0, tx1, bx0, bx1] in struts {
        for (edge, reservation) in [
            (0, (0, ly0, l, ly1 - ly0 + 1)),
            (1, (rw - r, ry0, r, ry1 - ry0 + 1)),
            (2, (tx0, 0, tx1 - tx0 + 1, t)),
            (3, (bx0, rh - b, bx1 - bx0 + 1, b)),
        ] {
            if let Some((x, y, w, h)) = intersect(monitor, reservation) {
                match edge {
                    0 => left = left.max(x + w),
                    1 => right = right.min(x),
                    2 => top = top.max(y + h),
                    _ => bottom = bottom.min(y),
                }
            }
        }
    }
    (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
}

unsafe fn work_area(display: *mut c_void, root: c_ulong, monitor: Rect) -> Rect {
    let desktop = unsafe { property(display, root, c"_NET_CURRENT_DESKTOP".as_ptr()) }
        .and_then(|values| values.first().copied())
        .unwrap_or(0);
    if let Some(root_rect) = unsafe { geometry(display, root) } {
        let (_, _, rw, rh) = root_rect;
        let struts: Vec<_> = unsafe { property(display, root, c"_NET_CLIENT_LIST".as_ptr()) }
            .unwrap_or_default()
            .into_iter()
            .filter_map(|xid| unsafe {
                if property(display, xid, c"_NET_WM_DESKTOP".as_ptr())
                    .and_then(|v| v.first().copied())
                    .is_some_and(|value| value != desktop && value as u32 != u32::MAX)
                {
                    return None;
                }
                if let Some(values) = property(display, xid, c"_NET_WM_STRUT_PARTIAL".as_ptr())
                    && values.len() >= 12
                {
                    let limits = [rw, rw, rh, rh, rh - 1, rh - 1, rh - 1, rh - 1, rw - 1, rw - 1, rw - 1, rw - 1];
                    return Some(std::array::from_fn(|i| values[i].min(limits[i] as c_ulong) as i32));
                }
                let values = property(display, xid, c"_NET_WM_STRUT".as_ptr())?;
                let [l, r, t, b] = values.get(..4)? else { return None };
                let bounded = |v: c_ulong, limit: i32| v.min(limit as c_ulong) as i32;
                Some([
                    bounded(*l, rw),
                    bounded(*r, rw),
                    bounded(*t, rh),
                    bounded(*b, rh),
                    0,
                    rh - 1,
                    0,
                    rh - 1,
                    0,
                    rw - 1,
                    0,
                    rw - 1,
                ])
            })
            .collect();
        if !struts.is_empty()
            && let Some(area) = reserve_panels(monitor, root_rect, &struts)
        {
            return area;
        }
    }
    unsafe { property(display, root, c"_NET_WORKAREA".as_ptr()) }
        .and_then(|values| {
            let start = (desktop as usize).checked_mul(4)?;
            let [x, y, w, h] = values.get(start..start.checked_add(4)?)? else { return None };
            intersect(monitor, (*x as i32, *y as i32, *w as i32, *h as i32))
        })
        .unwrap_or(monitor)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WindowBounds {
    client: Rect,
    // Positive for server decorations, negative for shadows inside a GTK client.
    frame: [i32; 4],
}

impl WindowBounds {
    fn outer(self) -> Rect {
        let (x, y, w, h) = self.client;
        let [left, right, top, bottom] = self.frame;
        (x - left, y - top, w + left + right, h + top + bottom)
    }

    fn target(self, area: Rect, position: NotePosition, margin: i32) -> Rect {
        let (_, _, w, h) = self.outer();
        let [left, right, top, bottom] = self.frame;
        let w = w.min(area.2);
        let h = h.min(area.3);
        let (x, y) = position.coordinates(area, w, h, margin);
        (x + left, y + top, (w - left - right).max(1), (h - top - bottom).max(1))
    }
}

/// Place a tool window beside its source note using the established right/left/bottom/top order.
fn adjacent_tool_position(area: Rect, size: (i32, i32), source: Rect, obstacles: &[Rect], gap: i32) -> (i32, i32) {
    let (ax, ay, aw, ah) = area;
    let (w, h) = (size.0.min(aw), size.1.min(ah));
    let max_x = ax.saturating_add(aw).saturating_sub(w).max(ax);
    let max_y = ay.saturating_add(ah).saturating_sub(h).max(ay);
    let clamp_x = |x: i32| x.clamp(ax, max_x);
    let clamp_y = |y: i32| y.clamp(ay, max_y);
    let (sx, sy, sw, sh) = source;
    let candidates = [
        (sx.saturating_add(sw).saturating_add(gap), sy),
        (sx.saturating_sub(w).saturating_sub(gap), sy),
        (sx, sy.saturating_add(sh).saturating_add(gap)),
        (sx, sy.saturating_sub(h).saturating_sub(gap)),
    ];
    let overlap = |(x, y): (i32, i32), padding: i32| -> i64 {
        obstacles
            .iter()
            .map(|&(ox, oy, ow, oh)| {
                let dx = ((x + w).min(ox + ow + padding) - x.max(ox - padding)).max(0);
                let dy = ((y + h).min(oy + oh + padding) - y.max(oy - padding)).max(0);
                i64::from(dx) * i64::from(dy)
            })
            .sum()
    };
    let mut best: Option<ScoredPosition> = None;
    for (priority, (x, y)) in candidates.into_iter().enumerate() {
        let candidate = (clamp_x(x), clamp_y(y));
        let covered = overlap(candidate, 0);
        let padded = if covered == 0 { overlap(candidate, gap) } else { 0 };
        let dx = i64::from(candidate.0 + w / 2 - (sx + sw / 2));
        let dy = i64::from(candidate.1 + h / 2 - (sy + sh / 2));
        let score = (covered, padded, priority, dx * dx + dy * dy);
        if best.as_ref().is_none_or(|(current, _)| score < *current) {
            best = Some((score, candidate));
        }
    }
    best.map_or((clamp_x(sx), clamp_y(sy)), |(_, position)| position)
}

/// Place a new note above its source when possible, then use the shared work-area search.
fn adjacent_note_position(area: Rect, size: (i32, i32), source: Rect, obstacles: &[Rect], gap: i32) -> (i32, i32) {
    let anchor = (source.0, source.1.saturating_sub(size.1).saturating_sub(gap));
    crate::store::smart_position(area, size, anchor, obstacles, gap, Some(source))
}

unsafe fn send(display: *mut c_void, root: c_ulong, xid: c_ulong, name: &std::ffi::CStr, data: [c_long; 5]) {
    let mut event = XEvent { padding: [0; 24] };
    event.client = std::mem::ManuallyDrop::new(ClientMessage {
        kind: 33, // ClientMessage
        serial: 0,
        send_event: 0,
        display,
        window: xid,
        message_type: unsafe { XInternAtom(display, name.as_ptr(), 0) },
        format: 32,
        data,
    });
    let root_mask = (1 << 19) | (1 << 20); // SubstructureNotifyMask | SubstructureRedirectMask
    unsafe {
        XSendEvent(display, root, 0, root_mask, &mut event);
        XFlush(display);
    }
}

pub(crate) struct Activation {
    previous: c_ulong,
    time: u32,
}

impl Activation {
    pub(crate) fn capture(surface: &gdk::Surface) -> Self {
        use gtk::prelude::*;
        let display = surface.display();
        unsafe {
            let raw = gdk_x11_display_get_xdisplay(display.to_glib_none().0);
            let root = gdk_x11_display_get_xrootwindow(display.to_glib_none().0);
            // SNI tray actions arrive over D-Bus without an X11 event time.
            // Use the server time at the new-note action, including for the
            // follow-up request, so KWin can reject it after newer user input.
            let time = gdk_x11_get_server_time(surface.to_glib_none().0);
            gdk_x11_surface_set_user_time(surface.to_glib_none().0, time);
            Self { previous: active_window(raw, root), time }
        }
    }

    pub(crate) fn finish(&self, surface: &gdk::Surface) {
        use gtk::prelude::*;
        let display = surface.display();
        unsafe {
            let raw = gdk_x11_display_get_xdisplay(display.to_glib_none().0);
            let root = gdk_x11_display_get_xrootwindow(display.to_glib_none().0);
            let xid = gdk_x11_surface_get_xid(surface.to_glib_none().0);
            let active = active_window(raw, root);
            if active == self.previous && active != xid {
                send(raw, root, xid, c"_NET_ACTIVE_WINDOW", [1, self.time as c_long, active as c_long, 0, 0]);
            }
        }
    }
}

unsafe fn active_window(display: *mut c_void, root: c_ulong) -> c_ulong {
    unsafe { property(display, root, c"_NET_ACTIVE_WINDOW".as_ptr()) }
        .and_then(|values| values.first().copied())
        .unwrap_or(0)
}

#[derive(Default)]
pub(crate) struct Placement {
    sampled: Option<WindowBounds>,
    requested: Option<Rect>,
    area: Option<(Rect, i32)>,
    corrected: bool,
}

impl Placement {
    /// Wait for the WM to manage the window, then verify its actual bounds after the move.
    pub(crate) fn advance_smart(
        &mut self,
        surface: &gdk::Surface,
        position: NotePosition,
        others: &[gdk::Surface],
        source: Option<&gdk::Surface>,
        prefer_above_source: bool,
    ) -> bool {
        use gtk::prelude::*;

        let display = surface.display();
        unsafe {
            let raw = gdk_x11_display_get_xdisplay(display.to_glib_none().0);
            let root = gdk_x11_display_get_xrootwindow(display.to_glib_none().0);
            let xid = gdk_x11_surface_get_xid(surface.to_glib_none().0);
            if self.requested.is_none() && property(raw, xid, c"WM_STATE".as_ptr()).is_none() {
                return false;
            }
            let Some(client) = geometry(raw, xid) else { return false };
            let extents = |name: &std::ffi::CStr| {
                property(raw, xid, name.as_ptr())
                    .filter(|values| values.len() >= 4)
                    .map(|values| std::array::from_fn(|i| values[i].min(32767) as i32))
            };
            let frame = match extents(c"_NET_FRAME_EXTENTS") {
                Some(frame) if frame != [0; 4] => frame,
                _ => extents(c"_GTK_FRAME_EXTENTS")
                    .filter(|&[l, r, t, b]| l + r < client.2 && t + b < client.3)
                    .map_or([0; 4], |frame| frame.map(|extent| -extent)),
            };
            let bounds = WindowBounds { client, frame };
            let (area, scale) = match self.area {
                Some(area) => area,
                None => {
                    let Some(monitor) = display.monitor_at_surface(source.unwrap_or(surface)) else { return false };
                    let scale = monitor.scale_factor().max(1);
                    // A panel can disappear after we read the WM's client list.
                    gdk_x11_display_error_trap_push(display.to_glib_none().0);
                    let area = work_area(raw, root, device_rect(&monitor.geometry(), scale));
                    gdk_x11_display_error_trap_pop_ignored(display.to_glib_none().0);
                    self.area = Some((area, scale));
                    (area, scale)
                }
            };
            let stable = self.sampled.replace(bounds) == Some(bounds);
            if !stable {
                return false;
            }

            if let Some(target) = self.requested {
                let outer = bounds.outer();
                if intersect(area, outer) == Some(outer) && client == target {
                    return true;
                }
                // KWin may initially center a transient over its parent and
                // override the first move request. Retry once, then stop so we
                // do not keep fighting a later user or compositor move.
                if self.corrected {
                    return false;
                }
                self.corrected = true;
            }

            let mut target = bounds.target(area, position, 16 * scale);
            if !others.is_empty() {
                let desktop =
                    property(raw, root, c"_NET_CURRENT_DESKTOP".as_ptr()).and_then(|values| values.first().copied());
                let read_outer = |other: &gdk::Surface, check_desktop: bool| {
                    let other_xid = gdk_x11_surface_get_xid(other.to_glib_none().0);
                    if check_desktop {
                        let other_desktop = property(raw, other_xid, c"_NET_WM_DESKTOP".as_ptr())
                            .and_then(|values| values.first().copied());
                        if other_desktop
                            .is_some_and(|d| desktop.is_some_and(|current| d != current) && d as u32 != u32::MAX)
                        {
                            return None;
                        }
                    }
                    let client = geometry(raw, other_xid)?;
                    let extents = |name: &std::ffi::CStr| {
                        property(raw, other_xid, name.as_ptr())
                            .filter(|v| v.len() >= 4)
                            .map(|v| std::array::from_fn(|i| v[i].min(32767) as i32))
                    };
                    let frame = match extents(c"_NET_FRAME_EXTENTS") {
                        Some(frame) if frame != [0; 4] => frame,
                        _ => extents(c"_GTK_FRAME_EXTENTS").map_or([0; 4], |f| f.map(|n| -n)),
                    };
                    Some(WindowBounds { client, frame }.outer())
                };
                gdk_x11_display_error_trap_push(display.to_glib_none().0);
                let mut obstacles: Vec<_> = others.iter().filter_map(|other| read_outer(other, true)).collect();
                // The source note must always be an obstacle, even if a WM
                // reports it on another desktop or as sticky on all desktops.
                let origin = source.and_then(|other| read_outer(other, false));
                if let Some(origin) = origin
                    && !obstacles.contains(&origin)
                {
                    obstacles.push(origin);
                }
                gdk_x11_display_error_trap_pop_ignored(display.to_glib_none().0);
                let [left, right, top, bottom] = bounds.frame;
                let size = (target.2 + left + right, target.3 + top + bottom);
                let (x, y) = if let Some(origin) = origin {
                    if prefer_above_source {
                        adjacent_note_position(area, size, origin, &obstacles, 8 * scale)
                    } else {
                        adjacent_tool_position(area, size, origin, &obstacles, 16 * scale)
                    }
                } else {
                    let anchor = (target.0 - left, target.1 - top);
                    crate::store::smart_position(area, size, anchor, &obstacles, 8 * scale, None)
                };
                target.0 = x + left;
                target.1 = y + top;
            }
            if client == target {
                return true;
            }
            let (x, y, width, height) = target;
            // StaticGravity takes the client origin, so add any server-side
            // borders to the desired outer origin before sending the request.
            let mut flags = 10 | (1 << 8) | (1 << 9) | (1 << 12);
            if width != client.2 {
                flags |= 1 << 10;
            }
            if height != client.3 {
                flags |= 1 << 11;
            }
            send(raw, root, xid, c"_NET_MOVERESIZE_WINDOW", [flags, x.into(), y.into(), width.into(), height.into()]);
            self.requested = Some(target);
            false
        }
    }
}

pub(crate) fn resize_to_fit(surface: &gdk::Surface, width: i32, height: i32, current: (i32, i32)) {
    use gtk::prelude::*;
    let display = surface.display();
    if !supports(&display) {
        return;
    }
    unsafe {
        let raw = gdk_x11_display_get_xdisplay(display.to_glib_none().0);
        let root = gdk_x11_display_get_xrootwindow(display.to_glib_none().0);
        let xid = gdk_x11_surface_get_xid(surface.to_glib_none().0);
        let Some((x, y, cw, ch)) = geometry(raw, xid) else { return };
        let Some(monitor) = display.monitor_at_surface(surface) else { return };
        let scale = surface.scale_factor().max(1);
        gdk_x11_display_error_trap_push(display.to_glib_none().0);
        let area = work_area(raw, root, device_rect(&monitor.geometry(), monitor.scale_factor().max(1)));
        gdk_x11_display_error_trap_pop_ignored(display.to_glib_none().0);
        let extents = |name: &std::ffi::CStr| {
            property(raw, xid, name.as_ptr())
                .filter(|v| v.len() >= 4)
                .map(|v| std::array::from_fn(|i| v[i].min(32767) as i32))
        };
        let [left, right, top, bottom] = match extents(c"_NET_FRAME_EXTENTS") {
            Some(frame) if frame != [0; 4] => frame,
            _ => extents(c"_GTK_FRAME_EXTENTS")
                .filter(|&[l, r, t, b]| l + r < cw && t + b < ch)
                .map_or([0; 4], |f| f.map(|n| -n)),
        };
        let w = (width * scale + cw - current.0 * scale).max(1).min((area.2 - left - right).max(1));
        let h = (height * scale + ch - current.1 * scale).max(1).min((area.3 - top - bottom).max(1));
        let min_x = area.0 + left;
        let min_y = area.1 + top;
        let x = x.clamp(min_x, (area.0 + area.2 - w - right).max(min_x));
        let y = y.clamp(min_y, (area.1 + area.3 - h - bottom).max(min_y));
        let flags = 10 | (1 << 8) | (1 << 9) | (1 << 10) | (1 << 11) | (1 << 12);
        send(raw, root, xid, c"_NET_MOVERESIZE_WINDOW", [flags, x.into(), y.into(), w.into(), h.into()]);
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
        let above_atom = XInternAtom(xdisplay, c"_NET_WM_STATE_ABOVE".as_ptr(), 0);
        send(xdisplay, root, xid, c"_NET_WM_STATE", [c_long::from(above), above_atom as c_long, 0, 1, 0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_monitor_uses_root_pixels_for_origin_and_size() {
        assert_eq!(device_rect(&gdk::Rectangle::new(960, 100, 960, 540), 2), (1920, 200, 1920, 1080));
    }

    #[test]
    fn adjacent_tool_window_prefers_right_of_note_without_overlap() {
        let note = (700, 400, 422, 322);
        assert_eq!(adjacent_tool_position((0, 0, 1920, 1036), (420, 248), note, &[note], 16), (1138, 400));
    }

    #[test]
    fn adjacent_tool_window_uses_left_when_right_edge_has_no_room() {
        let note = (1500, 400, 422, 322);
        assert_eq!(adjacent_tool_position((0, 0, 1920, 1036), (420, 248), note, &[note], 16), (1064, 400));
    }

    #[test]
    fn adjacent_tool_window_clamps_to_work_area_near_bottom_edge() {
        let note = (700, 850, 422, 322);
        assert_eq!(adjacent_tool_position((0, 0, 1920, 1036), (420, 248), note, &[note], 16), (1138, 788));
    }

    #[test]
    fn adjacent_note_position_prefers_above_the_source() {
        let note = (700, 400, 422, 322);
        assert_eq!(adjacent_note_position((0, 0, 1920, 1036), (420, 248), note, &[note], 8), (700, 144));
    }

    #[test]
    fn adjacent_note_position_falls_back_when_above_is_outside_the_work_area() {
        let note = (1500, 0, 422, 322);
        assert_eq!(adjacent_note_position((0, 0, 1920, 1036), (420, 248), note, &[note], 8), (1072, 0));
    }

    #[test]
    fn adjacent_note_position_stays_inside_work_area_near_bottom_edge() {
        let note = (700, 850, 422, 322);
        assert_eq!(adjacent_note_position((0, 0, 1920, 1036), (420, 248), note, &[note], 8), (700, 594));
    }

    #[test]
    fn partial_struts_only_inset_the_monitor_they_cover() {
        let root = (0, 0, 3840, 1080);
        let struts = [[0, 28, 0, 44, 0, 0, 0, 1079, 0, 0, 0, 1919]];
        assert_eq!(reserve_panels((0, 0, 1920, 1080), root, &struts), Some((0, 0, 1920, 1036)));
        assert_eq!(reserve_panels((1920, 0, 1920, 1080), root, &struts), Some((1920, 0, 1892, 1080)));
    }

    #[test]
    fn target_uses_measured_frame_and_fits_oversized_client() {
        let bounds = WindowBounds { client: (0, 0, 640, 610), frame: [4, 6, 32, 8] };
        let area = (1920, 0, 1920, 1036);
        assert_eq!(bounds.target(area, NotePosition::BottomRight, 32), (3162, 386, 640, 610));

        let area = (200, 30, 300, 200);
        assert_eq!(bounds.target(area, NotePosition::BottomRight, 16), (204, 62, 290, 160));

        let client_decorated = WindowBounds { client: (644, 224, 844, 844), frame: [-122, -122, -110, -134] };
        assert_eq!(client_decorated.outer(), (766, 334, 600, 600));
        assert_eq!(client_decorated.target((0, 0, 1920, 1036), NotePosition::BottomRight, 32), (1166, 294, 844, 844));
    }
}
