//! Files the system asks the app to open: a double-click on a `.prowave` file in the Finder,
//! `open song.prowave`, a file dropped on the Dock icon, Open With. On macOS these come as an
//! "open documents" Apple Event, not as command-line arguments, both when the event starts the
//! app and while it runs; AppKit hands them to the application delegate's
//! `application:openURLs:`, which winit's delegate lacks, so it is added at launch. The
//! Info.plist written by the install and release scripts declares the `.prowave` document type
//! (CFBundleDocumentTypes), without which macOS refuses with "cannot open files of this type"
//! before the app sees anything.
//!
//! The method only queues the paths; `App::open_requested_files` (every frame) opens
//! them the way File > Open does, asking about unsaved changes first.
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static PENDING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static CONTEXT: OnceLock<egui::Context> = OnceLock::new();

/// Queues files to open and wakes the window.
pub fn push(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    tracing::info!("asked to open {paths:?}");
    if let Ok(mut q) = PENDING.lock() {
        q.extend(paths);
    }
    if let Some(ctx) = CONTEXT.get() {
        ctx.request_repaint();
    }
}

/// The files waiting to be opened (empties the queue).
pub fn take() -> Vec<PathBuf> {
    PENDING
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default()
}

/// The window's context, so a file that arrives while the app is idle wakes it.
pub fn set_context(ctx: &egui::Context) {
    let _ = CONTEXT.set(ctx.clone());
    if PENDING.lock().is_ok_and(|q| !q.is_empty()) {
        ctx.request_repaint();
    }
}

/// Starts listening for the system's "open documents" requests. Call before the event loop
/// starts, so the request that launched the app is caught too.
pub fn install() {
    #[cfg(target_os = "macos")]
    mac::install();
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Imp, NSObject, Sel};
    use objc2::{class, define_class, msg_send, sel, AnyThread};
    use std::ffi::{c_char, CStr};
    use std::path::PathBuf;

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; no Drop.
        #[unsafe(super(NSObject))]
        #[name = "ProWaveOpenDocuments"]
        struct Listener;

        impl Listener {
            /// NSApplicationWillFinishLaunchingNotification: winit's application delegate is
            /// in place and no open event has been handled yet, so the delegate learns
            /// `application:openURLs:` in time for the event that launched the app. AppKit's
            /// own open handler then calls it (and still finishes launching as usual).
            #[unsafe(method(willFinishLaunching:))]
            fn will_finish_launching(&self, _note: &AnyObject) {
                add_open_urls_to_delegate();
            }
        }
    );

    /// `-[delegate application:openURLs:]`, added to winit's delegate class at run time.
    unsafe extern "C-unwind" fn open_urls(
        _this: *mut AnyObject,
        _cmd: Sel,
        _app: *mut AnyObject,
        urls: *mut AnyObject,
    ) {
        if urls.is_null() {
            return;
        }
        // SAFETY: AppKit passes an NSArray<NSURL *>; nil is checked.
        let paths = unsafe { file_paths(&*urls) };
        super::push(paths);
    }

    /// The file paths in an NSArray of NSURLs (other URLs are skipped).
    unsafe fn file_paths(urls: &AnyObject) -> Vec<PathBuf> {
        let mut out = Vec::new();
        // SAFETY: NSArray / NSURL / NSString getters; nil is checked.
        unsafe {
            let n: usize = msg_send![urls, count];
            for i in 0..n {
                let url: Option<Retained<AnyObject>> = msg_send![urls, objectAtIndex: i];
                let Some(url) = url else { continue };
                let is_file: bool = msg_send![&url, isFileURL];
                if !is_file {
                    continue;
                }
                let path: Option<Retained<AnyObject>> = msg_send![&url, path];
                let Some(path) = path else { continue };
                let utf8: *const c_char = msg_send![&path, UTF8String];
                if !utf8.is_null() {
                    out.push(PathBuf::from(
                        CStr::from_ptr(utf8).to_string_lossy().into_owned(),
                    ));
                }
            }
        }
        out
    }

    fn add_open_urls_to_delegate() {
        // SAFETY: AppKit queries and objc runtime calls on the main thread; the method's
        // types ("v@:@@": void, self, _cmd, NSApplication, NSArray) match `open_urls`.
        unsafe {
            let app: Option<Retained<AnyObject>> =
                msg_send![class!(NSApplication), sharedApplication];
            let Some(app) = app else { return };
            let delegate: Option<Retained<AnyObject>> = msg_send![&app, delegate];
            let Some(delegate) = delegate else {
                tracing::warn!("no application delegate: files opened from the Finder are lost");
                return;
            };
            let sel = sel!(application:openURLs:);
            let responds: bool = msg_send![&delegate, respondsToSelector: sel];
            if responds {
                return;
            }
            let cls = objc2::ffi::object_getClass(&*delegate) as *mut AnyClass;
            let imp: Imp = std::mem::transmute::<
                unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject),
                Imp,
            >(open_urls);
            let added = objc2::ffi::class_addMethod(cls, sel, imp, c"v@:@@".as_ptr());
            if !added.as_bool() {
                tracing::warn!("could not add application:openURLs: to the app delegate");
            }
        }
    }

    pub fn install() {
        // SAFETY: plain NSObject construction and NSNotificationCenter registration, on the
        // main thread before the event loop runs; the listener is leaked (it must outlive
        // the registration).
        unsafe {
            let listener: Retained<Listener> = msg_send![Listener::alloc(), init];
            let center: Retained<AnyObject> =
                msg_send![class!(NSNotificationCenter), defaultCenter];
            let name: Retained<AnyObject> = msg_send![
                class!(NSString),
                stringWithUTF8String: c"NSApplicationWillFinishLaunchingNotification".as_ptr()
            ];
            let nil: *const AnyObject = std::ptr::null();
            let _: () = msg_send![
                &center,
                addObserver: &*listener,
                selector: sel!(willFinishLaunching:),
                name: &*name,
                object: nil
            ];
            std::mem::forget(listener);
        }
    }
}
