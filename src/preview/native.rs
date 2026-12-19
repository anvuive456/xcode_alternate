use anyhow::{Context as _, Result, anyhow};
use gpui_kit::{Bounds, Pixels, Size, Window};
use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use super::HostEvent;
use futures::channel::mpsc::UnboundedSender;
use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_char, c_void},
    path::Path,
    ptr::NonNull,
};

type Create = unsafe extern "C" fn() -> *mut c_void;
type Show =
    unsafe extern "C" fn(*mut c_void, *mut c_void, f64, f64, f64, f64, f64, f64, bool, bool);
type Hide = unsafe extern "C" fn(*mut c_void);
type Fitting = unsafe extern "C" fn(f64, f64, bool, *mut f64, *mut f64);
type SelectCallback = unsafe extern "C" fn(*const c_char, *mut c_void);
type SelectMode = unsafe extern "C" fn(*mut c_void, bool, Option<SelectCallback>, *mut c_void);

unsafe extern "C" fn on_select(text: *const c_char, context: *mut c_void) {
    // `context` is the boxed sender owned by the NativePreview that registered it.
    let events = unsafe { &*(context as *const UnboundedSender<HostEvent>) };
    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned();
    let _ = events.unbounded_send(HostEvent::Selected(text));
}

type ChromeFn = unsafe extern "C" fn(
    *mut c_void,
    f64,
    f64,
    f64,
    f64,
    f64,
    f64,
    f64,
    bool,
    bool,
);

/// Device decorations of a preview screen, in points.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Chrome {
    pub corner: f32,
    /// Safe area: top, left, bottom, right.
    pub safe_area: [f32; 4],
    pub island: Option<(f32, f32)>,
    pub status_bar: bool,
    pub home_indicator: bool,
}

impl Chrome {
    /// Arguments for `alternate_preview_chrome` after the view pointer.
    pub fn values(&self) -> [f64; 7] {
        let (width, height) = self.island.unwrap_or_default();
        let [top, left, bottom, right] = self.safe_area;
        [self.corner, top, left, bottom, right, width, height].map(f64::from)
    }
}

/// Environment applied to one preview instance.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Appearance {
    pub dark: bool,
    pub right_to_left: bool,
}

/// Frame in window points, logical content size and environment.
type Placement = (Bounds<Pixels>, Size<Pixels>, Appearance, Chrome);

/// One AppKit view created by the preview library. Several slots show
/// variants of the same build side by side.
struct Slot {
    view: NonNull<c_void>,
    mounted: Cell<bool>,
    placed: Cell<Option<Placement>>,
}

pub struct NativePreview {
    create: Create,
    show: Show,
    hide: Hide,
    destroy: Hide,
    fitting: Fitting,
    select_mode: SelectMode,
    chrome: ChromeFn,
    selecting: Cell<bool>,
    events: Box<UnboundedSender<HostEvent>>,
    slots: RefCell<Vec<Slot>>,
    fitted: RefCell<Vec<(bool, Size<Pixels>)>>,
    _library: Library,
}

impl NativePreview {
    pub fn load(path: &Path, events: UnboundedSender<HostEvent>) -> Result<Self> {
        // SwiftUI may retain Swift metadata and callbacks after a view disappears.
        // Keep compiled Swift code mapped for the life of the process.
        let library =
            unsafe { Library::open(Some(path), RTLD_LOCAL | RTLD_NOW | libc::RTLD_NODELETE) }
                .context("Could not load the compiled SwiftUI preview")?;
        // The generated bridge owns these C exports. Load all of them before
        // creating a view, then retain the library for every callback.
        let preview = unsafe {
            Self {
                create: *library.get::<Create>(b"alternate_preview_create")?,
                show: *library.get::<Show>(b"alternate_preview_show")?,
                hide: *library.get::<Hide>(b"alternate_preview_hide")?,
                destroy: *library.get::<Hide>(b"alternate_preview_destroy")?,
                fitting: *library.get::<Fitting>(b"alternate_preview_fitting_size")?,
                select_mode: *library.get::<SelectMode>(b"alternate_preview_select_mode")?,
                chrome: *library.get::<ChromeFn>(b"alternate_preview_chrome")?,
                selecting: Cell::new(false),
                events: Box::new(events),
                slots: RefCell::default(),
                fitted: RefCell::default(),
                _library: library,
            }
        };
        // Create the first instance now so a runtime failure shows up as a
        // build result rather than on the first paint.
        preview.ensure(0)?;
        Ok(preview)
    }

    pub fn set_select_mode(&self, enabled: bool) {
        self.selecting.set(enabled);
        for slot in self.slots.borrow().iter() {
            self.apply_select_mode(slot.view);
        }
    }

    fn apply_select_mode(&self, view: NonNull<c_void>) {
        let context = &*self.events as *const UnboundedSender<HostEvent> as *mut c_void;
        unsafe {
            (self.select_mode)(
                view.as_ptr(),
                self.selecting.get(),
                Some(on_select as SelectCallback),
                context,
            )
        };
    }

    fn ensure(&self, slot: usize) -> Result<()> {
        let mut slots = self.slots.borrow_mut();
        while slots.len() <= slot {
            // Called only on GPUI's main thread, as AppKit requires.
            let view = NonNull::new(unsafe { (self.create)() })
                .ok_or_else(|| anyhow!("SwiftUI returned no preview view"))?;
            self.apply_select_mode(view);
            slots.push(Slot {
                view,
                mounted: Cell::new(false),
                placed: Cell::new(None),
            });
        }
        Ok(())
    }

    /// Shows instance `slot` at `frame` (window points). The content lays out
    /// at `logical` size and is scaled to fill `frame`.
    pub fn mount(
        &self,
        slot: usize,
        frame: Bounds<Pixels>,
        logical: Size<Pixels>,
        appearance: Appearance,
        chrome: Chrome,
        window: &Window,
    ) {
        if self.ensure(slot).is_err() {
            return;
        }
        let slots = self.slots.borrow();
        let slot = &slots[slot];
        let placement = (frame, logical, appearance, chrome);
        if slot.mounted.get() && slot.placed.get() == Some(placement) {
            return;
        }
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return;
        };
        let points = |value: Pixels| f64::from(f32::from(value));
        // GPUI supplies a live NSView for this window. The bridge positions its
        // owned container view in that view's coordinate system.
        unsafe {
            (self.show)(
                slot.view.as_ptr(),
                handle.ns_view.as_ptr(),
                points(frame.origin.x),
                points(frame.origin.y),
                points(frame.size.width),
                points(frame.size.height),
                points(logical.width),
                points(logical.height),
                appearance.dark,
                appearance.right_to_left,
            )
        };
        if slot.placed.get().is_none_or(|placed| placed.3 != chrome) {
            let [corner, top, left, bottom, right, width, height] = chrome.values();
            unsafe {
                (self.chrome)(
                    slot.view.as_ptr(),
                    corner,
                    top,
                    left,
                    bottom,
                    right,
                    width,
                    height,
                    chrome.status_bar,
                    chrome.home_indicator,
                )
            };
        }
        slot.mounted.set(true);
        slot.placed.set(Some(placement));
    }

    /// Hides instances from `count` on, keeping their state for later.
    pub fn retain(&self, count: usize) {
        for slot in self.slots.borrow().iter().skip(count) {
            if slot.mounted.replace(false) {
                unsafe { (self.hide)(slot.view.as_ptr()) };
            }
            slot.placed.set(None);
        }
    }

    /// Destroys every instance. New ones start with fresh `@State`.
    pub fn reset(&self) {
        for slot in self.slots.take() {
            unsafe { (self.destroy)(slot.view.as_ptr()) };
        }
    }

    /// The ideal size of the content, capped at `limit`. Cached per direction
    /// since the measurement creates a separate SwiftUI hierarchy.
    pub fn fitting_size(&self, right_to_left: bool, limit: Size<Pixels>) -> Size<Pixels> {
        if let Some((_, size)) = self
            .fitted
            .borrow()
            .iter()
            .find(|(direction, _)| *direction == right_to_left)
        {
            return *size;
        }
        let (mut width, mut height) = (0., 0.);
        unsafe {
            (self.fitting)(
                f64::from(f32::from(limit.width)),
                f64::from(f32::from(limit.height)),
                right_to_left,
                &mut width,
                &mut height,
            )
        };
        let size = Size {
            width: Pixels::from(width.max(1.) as f32),
            height: Pixels::from(height.max(1.) as f32),
        };
        self.fitted.borrow_mut().push((right_to_left, size));
        size
    }
}

impl Drop for NativePreview {
    fn drop(&mut self) {
        // Releases the retain from create(), on the main thread.
        self.reset();
    }
}
