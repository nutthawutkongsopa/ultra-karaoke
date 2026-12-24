//! VST 3 plugins, through the bindings of the `vst3` crate.

use crate::vst::{BLOCK, Backend, Io, from_hex, hex, millis, tempo};
use std::cell::{Cell, OnceCell, RefCell, UnsafeCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use vst3::Steinberg::Vst::Event_::EventTypes_ as ev;
use vst3::Steinberg::Vst::IAttributeList_::AttrID;
use vst3::Steinberg::Vst::ParameterInfo_::ParameterFlags_ as flag;
use vst3::Steinberg::Vst::ProcessContext_::StatesAndFlags_ as ctx;
use vst3::Steinberg::Vst::{BusDirections_ as dir, MediaTypes_ as media, *};
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, ComWrapper, Interface};

// ---------- plugin files ----------

/// The shared library of a plugin: inside the bundle folder, or the file itself.
fn binary(path: &Path) -> PathBuf {
    if !path.is_dir() {
        return path.into();
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let (arch, ext) = match (cfg!(windows), std::env::consts::ARCH) {
        (true, "aarch64") => ("arm64-win", "vst3"),
        (true, _) => ("x86_64-win", "vst3"),
        (false, "aarch64") => ("aarch64-linux", "so"),
        (false, _) => ("x86_64-linux", "so"),
    };
    path.join("Contents").join(arch).join(format!("{stem}.{ext}"))
}

/// The plugin factory of a file, loaded once and kept for good.
fn factory(path: &str) -> Result<ComRef<'static, IPluginFactory>, String> {
    static LOADED: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);
    let mut loaded = LOADED.lock().unwrap();
    let loaded = loaded.get_or_insert_default();
    let ptr = match loaded.get(path) {
        Some(p) => *p,
        None => {
            let p = unsafe { open(&binary(Path::new(path))) }? as usize;
            loaded.insert(path.into(), p);
            p
        }
    };
    unsafe { ComRef::from_raw(ptr as *mut IPluginFactory) }.ok_or_else(|| "no plugin factory".into())
}

unsafe fn open(file: &Path) -> Result<*mut IPluginFactory, String> {
    let err = |e: libloading::Error| e.to_string();
    unsafe {
        #[cfg(windows)]
        let lib = {
            // lets the plugin find the DLLs next to it
            let lib: libloading::Library = libloading::os::windows::Library::load_with_flags(file, libloading::os::windows::LOAD_WITH_ALTERED_SEARCH_PATH).map_err(err)?.into();
            if let Ok(init) = lib.get::<unsafe extern "system" fn() -> bool>(b"InitDll\0") {
                init();
            }
            lib
        };
        #[cfg(not(windows))]
        let lib = {
            use libloading::os::unix::Library;
            let raw = Library::open(Some(file), libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_LOCAL).map_err(err)?.into_raw();
            let lib = Library::from_raw(raw);
            let enter = lib.get::<unsafe extern "C" fn(*mut c_void) -> bool>(b"ModuleEntry\0").map_err(err)?;
            if !enter(raw) {
                return Err("the plugin refused to start".into());
            }
            libloading::Library::from(lib)
        };
        let get = lib.get::<unsafe extern "system" fn() -> *mut IPluginFactory>(b"GetPluginFactory\0").map_err(err)?;
        let f = get();
        std::mem::forget(lib); // plugins leave threads and globals behind; unloading them crashes
        Ok(f)
    }
}

fn class_infos(f: &ComRef<IPluginFactory>) -> Vec<PClassInfo> {
    let n = unsafe { f.countClasses() };
    (0..n)
        .filter_map(|i| unsafe {
            let mut c: PClassInfo = std::mem::zeroed();
            (f.getClassInfo(i, &mut c) == kResultOk).then_some(c)
        })
        .filter(|c| text8(&c.category) == "Audio Module Class")
        .collect()
}

fn uid_hex(id: &TUID) -> String {
    hex(&id.map(|c| c as u8))
}

/// Ids of the plugins in a file.
pub fn classes(path: &str) -> Result<Vec<String>, String> {
    Ok(class_infos(&factory(path)?).iter().map(|c| uid_hex(&c.cid)).collect())
}

fn text8(s: &[c_char]) -> String {
    let bytes: Vec<u8> = s.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

fn text16(s: &[TChar]) -> String {
    let n = s.iter().position(|c| *c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..n]).trim().to_string()
}

unsafe fn put(obj: *mut *mut c_void, p: Option<*mut c_void>) -> tresult {
    unsafe { *obj = p.unwrap_or(std::ptr::null_mut()) };
    if p.is_some() { kResultOk } else { kNoInterface }
}

// ---------- objects the host gives to plugins ----------

/// What a plugin instance talks back to: host info, edits made in its window, window size, timers.
struct Host {
    /// Edited parameters waiting for the audio thread.
    edits: Mutex<Vec<(ParamID, ParamValue)>>,
    changed_at: AtomicU64,
    /// Size asked for by the plugin's window: width << 32 | height, 0 = none.
    resize: AtomicU64,
}

impl Class for Host {
    type Interfaces = (IHostApplication, IComponentHandler, IPlugFrame, Linux::IRunLoop);
}

impl Host {
    fn edit(&self, id: ParamID, v: ParamValue) {
        let mut e = self.edits.lock().unwrap();
        match e.iter_mut().find(|e| e.0 == id) {
            Some(old) => old.1 = v,
            None => e.push((id, v)),
        }
        self.changed_at.store(millis(), Ordering::Relaxed);
    }
}

impl IHostApplicationTrait for Host {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        let name = unsafe { &mut *name };
        name.fill(0);
        name.iter_mut().zip("Ultra Karaoke".encode_utf16()).for_each(|(d, c)| *d = c);
        kResultOk
    }

    unsafe fn createInstance(&self, cid: *mut TUID, _iid: *mut TUID, obj: *mut *mut c_void) -> tresult {
        let cid = unsafe { *cid }.map(|c| c as u8);
        unsafe {
            if cid == IMessage::IID {
                put(obj, ComWrapper::new(Message::default()).to_com_ptr::<IMessage>().map(|p| p.into_raw() as *mut c_void))
            } else if cid == IAttributeList::IID {
                put(obj, ComWrapper::new(Attrs::default()).to_com_ptr::<IAttributeList>().map(|p| p.into_raw() as *mut c_void))
            } else {
                put(obj, None)
            }
        }
    }
}

impl IComponentHandlerTrait for Host {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn performEdit(&self, id: ParamID, v: ParamValue) -> tresult {
        self.edit(id, v);
        kResultOk
    }

    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    // shortcut: only notes that settings changed (a preset was picked); a plugin that adds busses or parameters while running needs a reload
    unsafe fn restartComponent(&self, _flags: int32) -> tresult {
        self.changed_at.store(millis(), Ordering::Relaxed);
        kResultOk
    }
}

impl IPlugFrameTrait for Host {
    unsafe fn resizeView(&self, view: *mut IPlugView, size: *mut ViewRect) -> tresult {
        let (Some(view), Some(r)) = (unsafe { ComRef::from_raw(view) }, unsafe { size.as_mut() }) else { return kInvalidArgument };
        let (w, h) = ((r.right - r.left).max(1) as u64, (r.bottom - r.top).max(1) as u64);
        self.resize.store(w << 32 | h, Ordering::Relaxed);
        unsafe { view.onSize(r) }
    }
}

struct Timer {
    handler: ComPtr<Linux::ITimerHandler>,
    every: u64,
    due: u64,
}

thread_local! {
    // the UI thread's
    static TIMERS: RefCell<Vec<Timer>> = const { RefCell::new(Vec::new()) };
    static FDS: RefCell<Vec<(ComPtr<Linux::IEventHandler>, i32)>> = const { RefCell::new(Vec::new()) };
}

impl Linux::IRunLoopTrait for Host {
    unsafe fn registerEventHandler(&self, handler: *mut Linux::IEventHandler, fd: Linux::FileDescriptor) -> tresult {
        let Some(h) = (unsafe { ComRef::from_raw(handler) }) else { return kInvalidArgument };
        FDS.with_borrow_mut(|f| f.push((h.to_com_ptr(), fd)));
        kResultOk
    }

    unsafe fn unregisterEventHandler(&self, handler: *mut Linux::IEventHandler) -> tresult {
        let gone: Vec<_> = FDS.with_borrow_mut(|f| f.extract_if(.., |f| f.0.as_ptr() == handler).collect());
        if gone.is_empty() { kResultFalse } else { kResultOk }
    }

    unsafe fn registerTimer(&self, handler: *mut Linux::ITimerHandler, ms: Linux::TimerInterval) -> tresult {
        let Some(h) = (unsafe { ComRef::from_raw(handler) }) else { return kInvalidArgument };
        TIMERS.with_borrow_mut(|t| t.push(Timer { handler: h.to_com_ptr(), every: ms, due: millis() + ms }));
        kResultOk
    }

    unsafe fn unregisterTimer(&self, handler: *mut Linux::ITimerHandler) -> tresult {
        let gone: Vec<_> = TIMERS.with_borrow_mut(|t| t.extract_if(.., |t| t.handler.as_ptr() == handler).collect());
        if gone.is_empty() { kResultFalse } else { kResultOk }
    }
}

/// Call the plugins' timers that are due and the handlers whose file has something to read.
/// Handlers may register and unregister others meanwhile, so nothing stays borrowed during a call.
pub fn run_loop() {
    let now = millis();
    let due: Vec<_> = TIMERS.with_borrow_mut(|t| {
        t.iter_mut().filter(|t| t.due <= now).map(|t| {
            t.due = now + t.every;
            t.handler.clone()
        }).collect()
    });
    for h in due {
        if TIMERS.with_borrow(|t| t.iter().any(|t| t.handler.as_ptr() == h.as_ptr())) {
            unsafe { Linux::ITimerHandlerTrait::onTimer(&h) };
        }
    }
    #[cfg(target_os = "linux")]
    for (h, fd) in FDS.with_borrow(|f| f.clone()) {
        #[repr(C)]
        struct PollFd {
            fd: i32,
            events: i16,
            revents: i16,
        }
        unsafe extern "C" {
            fn poll(fds: *mut PollFd, n: std::ffi::c_ulong, timeout: i32) -> i32;
        }
        const POLLIN: i16 = 1;
        let mut p = PollFd { fd, events: POLLIN, revents: 0 };
        let ready = unsafe { poll(&mut p, 1, 0) } > 0;
        if ready && FDS.with_borrow(|f| f.iter().any(|f| f.0.as_ptr() == h.as_ptr() && f.1 == fd)) {
            unsafe { Linux::IEventHandlerTrait::onFDIsSet(&h, fd) };
        }
    }
}

/// A message between a plugin's two halves.
struct Message {
    id: RefCell<CString>,
    attrs: ComWrapper<Attrs>,
}

impl Default for Message {
    fn default() -> Self {
        Message { id: RefCell::default(), attrs: ComWrapper::new(Attrs::default()) }
    }
}

impl Class for Message {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for Message {
    unsafe fn getMessageID(&self) -> FIDString {
        self.id.borrow().as_ptr()
    }

    unsafe fn setMessageID(&self, id: FIDString) {
        if !id.is_null() {
            *self.id.borrow_mut() = unsafe { CStr::from_ptr(id) }.into();
        }
    }

    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        self.attrs.as_com_ref::<IAttributeList>().map_or(std::ptr::null_mut(), |r| r.as_ptr())
    }
}

enum Attr {
    Int(i64),
    Float(f64),
    Text(Vec<TChar>),
    /// Boxed, so that a pointer handed out stays good while others are added.
    Bytes(Box<[u8]>),
}

#[derive(Default)]
struct Attrs(RefCell<HashMap<CString, Attr>>);

impl Class for Attrs {
    type Interfaces = (IAttributeList,);
}

impl Attrs {
    unsafe fn set(&self, id: AttrID, v: Attr) -> tresult {
        if id.is_null() {
            return kInvalidArgument;
        }
        self.0.borrow_mut().insert(unsafe { CStr::from_ptr(id) }.into(), v);
        kResultOk
    }

    unsafe fn get(&self, id: AttrID, f: impl FnOnce(&Attr) -> bool) -> tresult {
        if id.is_null() {
            return kInvalidArgument;
        }
        let ok = self.0.borrow().get(unsafe { CStr::from_ptr(id) }).is_some_and(f);
        if ok { kResultOk } else { kResultFalse }
    }
}

impl IAttributeListTrait for Attrs {
    unsafe fn setInt(&self, id: AttrID, v: int64) -> tresult {
        unsafe { self.set(id, Attr::Int(v)) }
    }

    unsafe fn getInt(&self, id: AttrID, out: *mut int64) -> tresult {
        unsafe { self.get(id, |a| if let Attr::Int(v) = a { *out = *v; true } else { false }) }
    }

    unsafe fn setFloat(&self, id: AttrID, v: f64) -> tresult {
        unsafe { self.set(id, Attr::Float(v)) }
    }

    unsafe fn getFloat(&self, id: AttrID, out: *mut f64) -> tresult {
        unsafe { self.get(id, |a| if let Attr::Float(v) = a { *out = *v; true } else { false }) }
    }

    unsafe fn setString(&self, id: AttrID, s: *const TChar) -> tresult {
        if s.is_null() {
            return kInvalidArgument;
        }
        unsafe {
            let n = (0..).take_while(|i| *s.add(*i) != 0).count();
            self.set(id, Attr::Text(std::slice::from_raw_parts(s, n).to_vec()))
        }
    }

    unsafe fn getString(&self, id: AttrID, out: *mut TChar, bytes: uint32) -> tresult {
        unsafe {
            self.get(id, |a| {
                let (Attr::Text(v), room @ 1..) = (a, bytes as usize / 2) else { return false };
                let n = v.len().min(room - 1);
                std::ptr::copy_nonoverlapping(v.as_ptr(), out, n);
                *out.add(n) = 0;
                true
            })
        }
    }

    unsafe fn setBinary(&self, id: AttrID, data: *const c_void, n: uint32) -> tresult {
        let b = if data.is_null() || n == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(data as *const u8, n as usize) } };
        unsafe { self.set(id, Attr::Bytes(b.into())) }
    }

    unsafe fn getBinary(&self, id: AttrID, data: *mut *const c_void, n: *mut uint32) -> tresult {
        unsafe {
            self.get(id, |a| {
                let Attr::Bytes(b) = a else { return false };
                *data = b.as_ptr() as *const c_void;
                *n = b.len() as u32;
                true
            })
        }
    }
}

/// A saved state being read or written.
#[derive(Default)]
struct Stream {
    data: RefCell<Vec<u8>>,
    pos: Cell<usize>,
}

impl Class for Stream {
    type Interfaces = (IBStream,);
}

impl Stream {
    fn of(data: Vec<u8>) -> ComWrapper<Stream> {
        ComWrapper::new(Stream { data: RefCell::new(data), pos: Cell::new(0) })
    }

    /// What `f` writes.
    fn written(f: impl FnOnce(*mut IBStream) -> tresult) -> Vec<u8> {
        let s = Stream::of(Vec::new());
        if f(stream_ptr(&s)) == kResultOk { s.data.take() } else { Vec::new() }
    }
}

fn stream_ptr(s: &ComWrapper<Stream>) -> *mut IBStream {
    s.as_com_ref::<IBStream>().unwrap().as_ptr()
}

impl IBStreamTrait for Stream {
    unsafe fn read(&self, buf: *mut c_void, n: int32, done: *mut int32) -> tresult {
        let (data, pos) = (self.data.borrow(), self.pos.get());
        let k = data.len().saturating_sub(pos).min(n.max(0) as usize);
        unsafe {
            if k > 0 {
                std::ptr::copy_nonoverlapping(data.as_ptr().add(pos), buf as *mut u8, k);
            }
            if let Some(d) = done.as_mut() {
                *d = k as i32;
            }
        }
        self.pos.set(pos + k);
        kResultOk
    }

    unsafe fn write(&self, buf: *mut c_void, n: int32, done: *mut int32) -> tresult {
        let (mut data, pos, n) = (self.data.borrow_mut(), self.pos.get(), n.max(0) as usize);
        if n > 0 {
            let end = pos + n;
            if data.len() < end {
                data.resize(end, 0);
            }
            data[pos..end].copy_from_slice(unsafe { std::slice::from_raw_parts(buf as *const u8, n) });
            self.pos.set(end);
        }
        if let Some(d) = unsafe { done.as_mut() } {
            *d = n as i32;
        }
        kResultOk
    }

    unsafe fn seek(&self, to: int64, mode: int32, result: *mut int64) -> tresult {
        let len = self.data.borrow().len() as i64;
        let from = match mode {
            1 => self.pos.get() as i64,
            2 => len,
            _ => 0,
        };
        let pos = from.saturating_add(to).clamp(0, len);
        self.pos.set(pos as usize);
        if let Some(r) = unsafe { result.as_mut() } {
            *r = pos;
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut int64) -> tresult {
        unsafe { *pos = self.pos.get() as i64 };
        kResultOk
    }
}

/// Entries kept ready for one block, so that the audio thread does not allocate.
const QUEUE: usize = 128;

/// New value of one parameter. The block is short: only the last value counts, from its start.
#[derive(Default)]
struct Value {
    id: Cell<ParamID>,
    v: Cell<ParamValue>,
}

impl Class for Value {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for Value {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id.get()
    }

    unsafe fn getPointCount(&self) -> int32 {
        1
    }

    unsafe fn getPoint(&self, i: int32, offset: *mut int32, v: *mut ParamValue) -> tresult {
        if i != 0 {
            return kResultFalse;
        }
        unsafe {
            *offset = 0;
            *v = self.v.get();
        }
        kResultOk
    }

    unsafe fn addPoint(&self, _offset: int32, v: ParamValue, i: *mut int32) -> tresult {
        self.v.set(v);
        if let Some(i) = unsafe { i.as_mut() } {
            *i = 0;
        }
        kResultOk
    }
}

struct Changes {
    list: Vec<ComWrapper<Value>>,
    n: Cell<usize>,
}

impl Class for Changes {
    type Interfaces = (IParameterChanges,);
}

impl Changes {
    fn new() -> ComWrapper<Changes> {
        ComWrapper::new(Changes { list: (0..QUEUE).map(|_| ComWrapper::new(Value::default())).collect(), n: Cell::new(0) })
    }

    /// The entry of `id`, new or already there; None when full.
    fn slot(&self, id: ParamID) -> Option<usize> {
        let n = self.n.get();
        self.list[..n].iter().position(|v| v.id.get() == id).or_else(|| {
            let v = self.list.get(n)?;
            v.id.set(id);
            self.n.set(n + 1);
            Some(n)
        })
    }

    fn set(&self, id: ParamID, v: ParamValue) -> bool {
        self.slot(id).map(|i| self.list[i].v.set(v)).is_some()
    }
}

fn value_ptr(v: Option<&ComWrapper<Value>>) -> *mut IParamValueQueue {
    v.and_then(|v| v.as_com_ref::<IParamValueQueue>()).map_or(std::ptr::null_mut(), |r| r.as_ptr())
}

impl IParameterChangesTrait for Changes {
    unsafe fn getParameterCount(&self) -> int32 {
        self.n.get() as i32
    }

    unsafe fn getParameterData(&self, i: int32) -> *mut IParamValueQueue {
        value_ptr(self.list[..self.n.get()].get(i as usize))
    }

    unsafe fn addParameterData(&self, id: *const ParamID, i: *mut int32) -> *mut IParamValueQueue {
        let slot = self.slot(unsafe { *id });
        if let (Some(s), Some(i)) = (slot, unsafe { i.as_mut() }) {
            *i = s as i32;
        }
        value_ptr(slot.map(|s| &self.list[s]))
    }
}

struct Events(RefCell<Vec<Event>>);

impl Class for Events {
    type Interfaces = (IEventList,);
}

impl Events {
    fn new() -> ComWrapper<Events> {
        ComWrapper::new(Events(RefCell::new(Vec::with_capacity(512))))
    }
}

impl IEventListTrait for Events {
    unsafe fn getEventCount(&self) -> int32 {
        self.0.borrow().len() as i32
    }

    unsafe fn getEvent(&self, i: int32, e: *mut Event) -> tresult {
        match self.0.borrow().get(i as usize) {
            Some(x) => {
                unsafe { *e = *x };
                kResultOk
            }
            None => kResultFalse,
        }
    }

    unsafe fn addEvent(&self, e: *mut Event) -> tresult {
        let mut v = self.0.borrow_mut();
        if v.len() == v.capacity() {
            return kResultFalse;
        }
        v.push(unsafe { *e });
        kResultOk
    }
}

// ---------- plugin instance ----------

/// Controller numbers per channel in the MIDI mapping: 0-127, aftertouch, pitch bend.
const CTRLS: usize = 130;

struct Param {
    id: ParamID,
    title: String,
    units: String,
}

/// What a block needs, prepared in advance.
struct Rt {
    io: Io,
    ins: Vec<AudioBusBuffers>,
    outs: Vec<AudioBusBuffers>,
    changes: ComWrapper<Changes>,
    changes_out: ComWrapper<Changes>,
    events: ComWrapper<Events>,
    events_out: ComWrapper<Events>,
    context: ProcessContext,
    sample_rate: f32,
}

pub struct Vst3 {
    // fields drop in this order, and plugins want the component to go last
    view: UnsafeCell<Option<ComPtr<IPlugView>>>,
    processor: ComPtr<IAudioProcessor>,
    controller: Option<ComPtr<IEditController>>,
    component: ComPtr<IComponent>,
    /// The controller is an object of its own, not the component's other face.
    separate: bool,
    has_editor: OnceCell<bool>,
    links: Option<(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)>,
    host: ComWrapper<Host>,
    /// Parameter each MIDI controller moves, `kNoParamId` = none: `channel * CTRLS + number`.
    midi_map: Vec<ParamID>,
    params: Vec<Param>,
    name: (String, String),
    /// Plays notes.
    instrument: bool,
    rt: Mutex<Rt>,
}

// The audio thread only calls `process`; everything else happens on the UI thread, which is how
// VST3 hosts are expected to split the work. `rt` keeps the two apart where they must not overlap.
unsafe impl Send for Vst3 {}
unsafe impl Sync for Vst3 {}

impl Vst3 {
    /// `uid`: which plugin of the file, "" = the first.
    pub fn load(path: &str, uid: &str, sr: f32) -> Result<Vst3, String> {
        let f = factory(path)?;
        let class = class_infos(&f).into_iter().find(|c| uid.is_empty() || uid_hex(&c.cid) == uid).ok_or("no such plugin in the file")?;
        unsafe { Self::start(&f, &class, sr) }
    }

    unsafe fn start(f: &ComRef<IPluginFactory>, class: &PClassInfo, sr: f32) -> Result<Vst3, String> {
        unsafe fn create<I: Interface>(f: &ComRef<IPluginFactory>, cid: &TUID) -> Option<ComPtr<I>> {
            let mut obj = std::ptr::null_mut();
            unsafe {
                (f.createInstance(cid.as_ptr(), I::IID.as_ptr() as FIDString, &mut obj) == kResultOk).then_some(())?;
                ComPtr::from_raw(obj as *mut I)
            }
        }
        unsafe {
            let host = ComWrapper::new(Host { edits: Mutex::new(Vec::with_capacity(QUEUE)), changed_at: AtomicU64::new(0), resize: AtomicU64::new(0) });
            let app = host.to_com_ptr::<IHostApplication>().unwrap().upcast::<FUnknown>();
            let component = create::<IComponent>(f, &class.cid).ok_or("cannot create the plugin")?;
            if component.initialize(app.as_ptr()) != kResultOk {
                return Err("the plugin failed to initialize".into());
            }
            let Some(processor) = component.cast::<IAudioProcessor>() else {
                component.terminate();
                return Err("not an audio plugin".into());
            };
            let (mut controller, mut separate) = (component.cast::<IEditController>(), false);
            if controller.is_none() {
                let mut cid: TUID = [0; 16];
                if component.getControllerClassId(&mut cid) == kResultOk {
                    controller = create::<IEditController>(f, &cid).filter(|c| c.initialize(app.as_ptr()) == kResultOk);
                    separate = controller.is_some();
                }
            }
            let mut p = Vst3 {
                view: UnsafeCell::new(None),
                has_editor: OnceCell::new(),
                links: None,
                midi_map: Vec::new(),
                params: Vec::new(),
                name: (text8(&class.name), String::new()),
                instrument: false,
                rt: Mutex::new(Rt {
                    io: Io::new(0, 0),
                    ins: Vec::new(),
                    outs: Vec::new(),
                    changes: Changes::new(),
                    changes_out: Changes::new(),
                    events: Events::new(),
                    events_out: Events::new(),
                    context: std::mem::zeroed(),
                    sample_rate: sr,
                }),
                component,
                processor,
                controller,
                separate,
                host,
            };
            // from here on `drop` closes it properly
            if let Some(f2) = f.cast::<IPluginFactory2>() {
                for i in 0..f2.countClasses() {
                    let mut c: PClassInfo2 = std::mem::zeroed();
                    if f2.getClassInfo2(i, &mut c) == kResultOk && c.cid == class.cid {
                        p.name.1 = text8(&c.vendor);
                        p.instrument = text8(&c.subCategories).contains("Instrument");
                    }
                }
            }
            if p.name.1.is_empty() {
                let mut i: PFactoryInfo = std::mem::zeroed();
                f.getFactoryInfo(&mut i);
                p.name.1 = text8(&i.vendor);
            }
            p.connect();
            p.busses()?;
            p.read_params();
            p.resume(sr);
            p.host.changed_at.store(0, Ordering::Relaxed);
            Ok(p)
        }
    }

    /// Join component and controller, and tell the controller where things stand.
    unsafe fn connect(&mut self) {
        let Some(c) = &self.controller else { return };
        unsafe {
            c.setComponentHandler(self.host.as_com_ref::<IComponentHandler>().unwrap().as_ptr());
            if !self.separate {
                return;
            }
            if let (Some(a), Some(b)) = (self.component.cast::<IConnectionPoint>(), c.cast::<IConnectionPoint>()) {
                a.connect(b.as_ptr());
                b.connect(a.as_ptr());
                self.links = Some((a, b));
            }
            let state = Stream::of(Stream::written(|s| self.component.getState(s)));
            c.setComponentState(stream_ptr(&state));
        }
    }

    /// Set up stereo main busses and buffers for all of them.
    unsafe fn busses(&mut self) -> Result<(), String> {
        unsafe {
            let comp = &self.component;
            let count = |d: BusDirections| comp.getBusCount(media::kAudio as i32, d as i32).max(0);
            let arrangements = |d: BusDirections| {
                (0..count(d)).map(|i| {
                    let mut a = SpeakerArr::kStereo;
                    if i > 0 {
                        self.processor.getBusArrangement(d as i32, i, &mut a);
                    }
                    a
                }).collect::<Vec<_>>()
            };
            let (mut ai, mut ao) = (arrangements(dir::kInput), arrangements(dir::kOutput));
            // refused: the plugin keeps the layout it has, read back below
            self.processor.setBusArrangements(ai.as_mut_ptr(), ai.len() as i32, ao.as_mut_ptr(), ao.len() as i32);
            let channels = |d: BusDirections| {
                (0..count(d)).map(|i| {
                    let mut b: BusInfo = std::mem::zeroed();
                    comp.getBusInfo(media::kAudio as i32, d as i32, i, &mut b);
                    b.channelCount.max(0) as usize
                }).collect::<Vec<_>>()
            };
            let (ci, co) = (channels(dir::kInput), channels(dir::kOutput));
            let main = (ci.first().copied().unwrap_or(0), co.first().copied().unwrap_or(0));
            // effects may take notes too (vocoders, gates), but not without an audio input
            let notes = comp.getBusCount(media::kEvent as i32, dir::kInput as i32) > 0;
            self.instrument = notes && (self.instrument || main.0 == 0);
            if main.1 == 0 || (main.0 == 0 && !self.instrument) {
                return Err("makes no sound".into());
            }
            // shortcut: only the main output is heard; mix the others in when a multi-output drum plugin needs it
            for d in [dir::kInput, dir::kOutput] {
                for i in 0..count(d) {
                    comp.activateBus(media::kAudio as i32, d as i32, i, (i == 0) as TBool);
                }
            }
            if notes {
                comp.activateBus(media::kEvent as i32, dir::kInput as i32, 0, 1);
            }
            let rt = self.rt.get_mut().unwrap();
            rt.io = Io::with_main(ci.iter().sum(), co.iter().sum(), main);
            let buffers = |ptrs: &mut Vec<*mut f32>, counts: &[usize]| {
                let mut at = 0;
                counts.iter().map(|&n| {
                    let first = ptrs.as_mut_ptr().add(at);
                    at += n;
                    AudioBusBuffers { numChannels: n as i32, silenceFlags: 0, __field0: AudioBusBuffers__type0 { channelBuffers32: first } }
                }).collect()
            };
            rt.ins = buffers(&mut rt.io.ins, &ci);
            rt.outs = buffers(&mut rt.io.outs, &co);
            Ok(())
        }
    }

    /// Read which parameters to show and which ones MIDI controllers move.
    unsafe fn read_params(&mut self) {
        let Some(c) = &self.controller else { return };
        unsafe {
            if let Some(m) = c.cast::<IMidiMapping>() {
                self.midi_map = (0..16 * CTRLS).map(|i| {
                    let mut id = kNoParamId;
                    if m.getMidiControllerAssignment(0, (i / CTRLS) as i16, (i % CTRLS) as i16, &mut id) == kResultOk { id } else { kNoParamId }
                }).collect();
            }
            let midi: std::collections::HashSet<ParamID> = self.midi_map.iter().copied().collect();
            self.params = (0..c.getParameterCount()).filter_map(|i| {
                let mut p: ParameterInfo = std::mem::zeroed();
                let hidden = (flag::kIsHidden | flag::kIsReadOnly | flag::kIsProgramChange) as i32;
                // JUCE plugins list a parameter for every MIDI controller of every channel
                let show = c.getParameterInfo(i, &mut p) == kResultOk && p.flags & hidden == 0 && !(midi.contains(&p.id) && text16(&p.title).starts_with("MIDI"));
                show.then(|| Param { id: p.id, title: text16(&p.title), units: text16(&p.units) })
            }).collect();
        }
    }

    fn resume(&self, sr: f32) {
        let mut setup = ProcessSetup { processMode: ProcessModes_::kRealtime as i32, symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32, maxSamplesPerBlock: BLOCK as i32, sampleRate: sr as f64 };
        unsafe {
            self.processor.setupProcessing(&mut setup);
            self.component.setActive(1);
            self.processor.setProcessing(1);
        }
    }

    fn suspend(&self) {
        unsafe {
            self.processor.setProcessing(0);
            self.component.setActive(0);
        }
    }

    /// The editor's view, made on first use. UI thread only.
    fn view(&self) -> Option<&ComPtr<IPlugView>> {
        let v = unsafe { &mut *self.view.get() };
        if v.is_none() {
            *v = unsafe { ComPtr::from_raw(self.controller.as_ref()?.createView(ViewType::kEditor)) }
                .filter(|v| unsafe { v.isPlatformTypeSupported(WINDOW) } == kResultOk);
        }
        v.as_ref()
    }
}

const WINDOW: FIDString = if cfg!(windows) { kPlatformTypeHWND } else { kPlatformTypeX11EmbedWindowID };

impl Backend for Vst3 {
    fn name(&self) -> (String, String) {
        self.name.clone()
    }

    fn instrument(&self) -> bool {
        self.instrument
    }

    fn set_sample_rate(&self, sr: f32) {
        let mut rt = self.rt.lock().unwrap(); // held: no block runs meanwhile
        if rt.sample_rate != sr {
            rt.sample_rate = sr;
            self.suspend();
            self.resume(sr);
        }
    }

    fn restart(&self) {
        let rt = self.rt.lock().unwrap(); // held: no block runs meanwhile
        self.suspend();
        self.resume(rt.sample_rate);
    }

    fn process(&self, l: &mut [f32], r: &mut [f32], midi: &[[u8; 3]]) -> Option<bool> {
        let mut rt = self.rt.try_lock().ok()?;
        let rt = &mut *rt;
        for c in [&rt.changes, &rt.changes_out] {
            c.n.set(0);
        }
        // shortcut: what plugins report back (level meters) is dropped; pass it to the controller if someone misses it
        rt.events_out.0.borrow_mut().clear();
        if let Ok(mut e) = self.host.edits.try_lock() {
            e.retain(|&(id, v)| !rt.changes.set(id, v)); // what does not fit goes next time
        }
        {
            let mut events = rt.events.0.borrow_mut();
            events.clear();
            for &[status, d1, d2] in midi {
                let ch = status & 15;
                let (pitch, value) = (d1 as i16, d2 as f32 / 127.0);
                let control = |number: usize, v: f64| {
                    if let Some(&id) = self.midi_map.get(ch as usize * CTRLS + number).filter(|id| **id != kNoParamId) {
                        rt.changes.set(id, v);
                    }
                };
                let (kind, body) = match status & 0xF0 {
                    0x90 if d2 > 0 => (ev::kNoteOnEvent, Event__type0 { noteOn: NoteOnEvent { channel: ch as i16, pitch, tuning: 0.0, velocity: value, length: 0, noteId: -1 } }),
                    0x80 | 0x90 => (ev::kNoteOffEvent, Event__type0 { noteOff: NoteOffEvent { channel: ch as i16, pitch, velocity: value, noteId: -1, tuning: 0.0 } }),
                    0xA0 => (ev::kPolyPressureEvent, Event__type0 { polyPressure: PolyPressureEvent { channel: ch as i16, pitch, pressure: value, noteId: -1 } }),
                    0xB0 => {
                        control(d1 as usize & 127, value as f64);
                        continue;
                    }
                    0xD0 => {
                        control(ControllerNumbers_::kAfterTouch as usize, d1 as f64 / 127.0);
                        continue;
                    }
                    0xE0 => {
                        control(ControllerNumbers_::kPitchBend as usize, (d1 as u32 | (d2 as u32) << 7) as f64 / 16383.0);
                        continue;
                    }
                    _ => continue,
                };
                events.push(Event { busIndex: 0, sampleOffset: 0, ppqPosition: 0.0, flags: 0, r#type: kind as u16, __field0: body });
            }
        }
        rt.io.feed(l, r);
        for b in rt.ins.iter_mut().chain(&mut rt.outs) {
            b.silenceFlags = 0;
        }
        let c = &mut rt.context;
        c.state = (ctx::kPlaying | ctx::kTempoValid | ctx::kProjectTimeMusicValid | ctx::kTimeSigValid) as u32;
        (c.sampleRate, c.tempo, c.timeSigNumerator, c.timeSigDenominator) = (rt.sample_rate as f64, tempo(), 4, 4);
        let mut data = ProcessData {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            numSamples: l.len() as i32,
            numInputs: rt.ins.len() as i32,
            numOutputs: rt.outs.len() as i32,
            inputs: rt.ins.as_mut_ptr(),
            outputs: rt.outs.as_mut_ptr(),
            inputParameterChanges: rt.changes.as_com_ref::<IParameterChanges>()?.as_ptr(),
            outputParameterChanges: rt.changes_out.as_com_ref::<IParameterChanges>()?.as_ptr(),
            inputEvents: rt.events.as_com_ref::<IEventList>()?.as_ptr(),
            outputEvents: rt.events_out.as_com_ref::<IEventList>()?.as_ptr(),
            processContext: c,
        };
        unsafe { self.processor.process(&mut data) };
        rt.context.projectTimeSamples += l.len() as i64;
        rt.context.projectTimeMusic += l.len() as f64 / rt.sample_rate as f64 * rt.context.tempo / 60.0;
        Some(rt.io.take(l, r))
    }

    fn changed_at(&self) -> &AtomicU64 {
        &self.host.changed_at
    }

    fn param_count(&self) -> i32 {
        self.params.len() as i32
    }

    fn param(&self, i: i32) -> (String, f32, String) {
        let (Some(p), Some(c)) = (self.params.get(i as usize), &self.controller) else { return Default::default() };
        let mut s: String128 = [0; 128];
        let v = unsafe {
            let v = c.getParamNormalized(p.id);
            c.getParamStringByValue(p.id, v, &mut s);
            v
        };
        (p.title.clone(), v as f32, format!("{} {}", text16(&s), p.units))
    }

    fn set_param(&self, i: i32, v: f32) {
        if let (Some(p), Some(c)) = (self.params.get(i as usize), &self.controller) {
            unsafe { c.setParamNormalized(p.id, v as f64) };
            self.host.edit(p.id, v as f64);
        }
    }

    /// `3<component state as hex>:<controller state as hex>`.
    fn state(&self) -> String {
        let comp = Stream::written(|s| unsafe { self.component.getState(s) });
        let ctl = self.controller.as_ref().filter(|_| self.separate).map(|c| Stream::written(|s| unsafe { c.getState(s) }));
        if comp.is_empty() { String::new() } else { format!("3{}:{}", hex(&comp), hex(&ctl.unwrap_or_default())) }
    }

    fn set_state(&self, s: &str) {
        let Some((comp, ctl)) = s.strip_prefix('3').and_then(|s| s.split_once(':')) else { return };
        let (Some(comp), Some(ctl)) = (from_hex(comp).filter(|b| !b.is_empty()), from_hex(ctl)) else { return };
        let _busy = self.rt.lock();
        unsafe {
            self.component.setState(stream_ptr(&Stream::of(comp.clone())));
            if let Some(c) = &self.controller {
                c.setComponentState(stream_ptr(&Stream::of(comp)));
                if self.separate && !ctl.is_empty() {
                    c.setState(stream_ptr(&Stream::of(ctl)));
                }
            }
        }
    }

    fn has_editor(&self) -> bool {
        *self.has_editor.get_or_init(|| self.view().is_some())
    }

    fn editor_size(&self) -> Option<(u32, u32)> {
        let mut r = ViewRect { left: 0, top: 0, right: 0, bottom: 0 };
        (unsafe { self.view()?.getSize(&mut r) } == kResultOk).then_some(())?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        (w > 0 && h > 0).then_some((w as u32, h as u32))
    }

    fn open_editor(&self, window: *mut c_void) -> Result<(), String> {
        let v = self.view().ok_or("no editor")?;
        self.host.resize.store(0, Ordering::Relaxed);
        unsafe {
            v.setFrame(self.host.as_com_ref::<IPlugFrame>().unwrap().as_ptr());
            if v.attached(window, WINDOW) != kResultOk {
                v.setFrame(std::ptr::null_mut());
                *self.view.get() = None;
                return Err("the plugin could not open its window".into());
            }
        }
        Ok(())
    }

    fn close_editor(&self) {
        if let Some(v) = unsafe { (*self.view.get()).take() } {
            unsafe {
                v.removed();
                v.setFrame(std::ptr::null_mut());
            }
        }
    }

    fn idle_editor(&self) -> Option<(u32, u32)> {
        match self.host.resize.swap(0, Ordering::Relaxed) {
            0 => None,
            s => Some(((s >> 32) as u32, s as u32)),
        }
    }
}

impl Drop for Vst3 {
    fn drop(&mut self) {
        *self.view.get_mut() = None;
        self.suspend();
        unsafe {
            if let Some((a, b)) = self.links.take() {
                a.disconnect(b.as_ptr());
                b.disconnect(a.as_ptr());
            }
            if let Some(c) = &self.controller {
                c.setComponentHandler(std::ptr::null_mut());
                if self.separate {
                    c.terminate();
                }
            }
            self.component.terminate();
        }
    }
}
