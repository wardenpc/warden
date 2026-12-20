//! In-process WMI queries (read-only).
//!
//! Warden used to read WMI by starting a hidden PowerShell at startup. This
//! module asks WMI directly through COM instead, in Warden's own process:
//!
//! - faster: no PowerShell start-up (often a second or more on a cold start);
//! - no PowerShell caches or history files are written on the user's PC;
//! - no "program quietly starts a hidden PowerShell" pattern, which some
//!   antivirus products treat as suspicious behaviour.
//!
//! COM is set up per call on the calling thread and only torn down if this
//! call set it up. `CoInitializeSecurity` is never called: it is process-wide
//! and may only be called once, and the window (egui/winit) may already own
//! COM. The WMI proxies get their security through `CoSetProxyBlanket`.
//!
//! Every query has a deadline. The enumeration waits in slices bounded by the
//! time left and returns an error once the deadline passes, so a hung WMI
//! service can never block the caller forever.

use serde_json::{Map, Number, Value};
use std::time::{Duration, Instant};
use windows::core::{IUnknown, Interface, Param, BSTR, PCWSTR, VARIANT};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayGetVartype,
};
use windows::Win32::System::Variant::{
    VARENUM, VT_ARRAY, VT_BOOL, VT_BSTR, VT_EMPTY, VT_I1, VT_I2, VT_I4, VT_I8, VT_NULL, VT_R4, VT_R8, VT_UI1, VT_UI2,
    VT_UI4, VT_UI8, VT_UNKNOWN,
};
use windows::Win32::System::Wmi::{
    IEnumWbemClassObject, IWbemCallResult, IWbemClassObject, IWbemLocator, WbemLocator, CIM_CHAR16, CIM_FLAG_ARRAY,
    CIM_SINT64, CIM_UINT16, CIM_UINT32, CIM_UINT64, WBEM_E_ACCESS_DENIED, WBEM_E_TIMED_OUT,
    WBEM_FLAG_CONNECT_USE_MAX_WAIT, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_NONSYSTEM_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WBEM_S_TIMEDOUT,
};

/// One WMI object: property name -> value.
pub type Row = Map<String, Value>;

/// RPC_C_AUTHN_WINNT (NTLM/Kerberos negotiation for local WMI).
const RPC_C_AUTHN_WINNT: u32 = 10;
/// RPC_C_AUTHZ_NONE.
const RPC_C_AUTHZ_NONE: u32 = 0;
/// Objects asked for per `IEnumWbemClassObject::Next` call.
const BATCH: usize = 16;
/// Upper bound on properties read from one object (guards a misbehaving
/// provider that never reports the end of its property list).
const MAX_PROPERTIES: usize = 4096;

/// Run a WQL query against `namespace` (for example `root\cimv2`; forward
/// slashes are accepted) and return every object as a JSON map.
///
/// Values: strings, numbers, bools, null, and arrays of those. Embedded
/// objects come back as null. `uint64`/`sint64` properties (which WMI hands
/// over as strings) become JSON numbers. CIM DATETIME values stay raw
/// strings; use [`cim_date`] where a date is wanted.
///
/// Returns `Err` if COM, the connection or the query fails, or if `timeout`
/// passes before all objects have arrived.
pub fn query(namespace: &str, wql: &str, timeout: Duration) -> Result<Vec<Row>, String> {
    let (ns, q) = (namespace.to_string(), wql.to_string());
    on_worker(timeout, move || query_here(&ns, &q, timeout))
}

/// Run a WMI call on its own thread and stop waiting at `timeout`.
/// `ConnectServer` and `ExecQuery`/`ExecMethod` are blocking calls into the
/// WMI service that the per-call timeouts don't cover (a stuck WMI service
/// can hold them for minutes), so the deadline is enforced here. On timeout
/// the worker is left to finish on its own and its result is dropped; it
/// holds no Warden state.
fn on_worker<T: Send + 'static>(
    timeout: Duration,
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    if timeout.is_zero() {
        return Err(timed_out(timeout));
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("warden-wmi".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .map_err(|e| format!("WMI worker could not start: {e}"))?;
    match rx.recv_timeout(timeout + Duration::from_millis(250)) {
        Ok(r) => r,
        Err(_) => Err(timed_out(timeout)),
    }
}

/// [`query`] on the calling thread (COM set up and torn down here).
fn query_here(namespace: &str, wql: &str, timeout: Duration) -> Result<Vec<Row>, String> {
    let deadline = Instant::now() + timeout;
    if remaining_ms(deadline).is_none() {
        return Err(timed_out(timeout));
    }
    // Declared first so it is dropped last: every COM object below is
    // released before COM is torn down on this thread.
    let _com = ComGuard::init()?;
    run_query(namespace, wql, deadline, timeout)
}

/// CoUninitialize on drop, only when this call's CoInitializeEx counted.
struct ComGuard {
    uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self, String> {
        // SAFETY: no reserved pointer; CoInitializeEx only touches this
        // thread's COM state. Each successful call (S_OK or S_FALSE) is
        // balanced by exactly one CoUninitialize in Drop.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            // The thread is already a single-threaded apartment (for
            // example the window thread). COM is usable as it is; the
            // call did not count, so it must not be undone.
            Ok(Self { uninit: false })
        } else if hr.is_ok() {
            // S_OK (first init) and S_FALSE (already initialised) both add
            // a reference that must be released.
            Ok(Self { uninit: true })
        } else {
            Err(format!("COM could not start ({})", hr_text(hr.0)))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninit {
            // SAFETY: balances the successful CoInitializeEx in init() on
            // this same thread (the guard is not Send, so it cannot move).
            unsafe { CoUninitialize() };
        }
    }
}

fn hr_text(hr: i32) -> String {
    format!("0x{:08X}", hr as u32)
}

fn timed_out(timeout: Duration) -> String {
    format!("timed out after {} ms", timeout.as_millis())
}

/// Milliseconds left before `deadline`, or None once it has passed.
fn remaining_ms(deadline: Instant) -> Option<i32> {
    let left = deadline.checked_duration_since(Instant::now())?;
    let ms = left.as_millis();
    if ms == 0 {
        None
    } else {
        Some(i32::try_from(ms).unwrap_or(i32::MAX))
    }
}

/// Set the call-level, impersonate blanket on a WMI proxy. Errors are
/// returned to the caller to decide (an in-process object has no proxy).
///
/// The blanket belongs to one interface proxy, so the interface that will be
/// called must be passed itself: a blanket set on a `QueryInterface`d
/// IUnknown does not reach IWbemServices (calls then fail with
/// WBEM_E_ACCESS_DENIED).
fn set_blanket<P: Param<IUnknown>>(proxy: P) -> windows::core::Result<()> {
    // SAFETY: `proxy` is a live COM interface; the principal name is null
    // (default), no auth identity is passed (the caller's own token is used).
    unsafe {
        CoSetProxyBlanket(
            proxy,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
    }
}

fn run_query(namespace: &str, wql: &str, deadline: Instant, timeout: Duration) -> Result<Vec<Row>, String> {
    let namespace = namespace.replace('/', "\\");
    // SAFETY: COM is initialised on this thread (ComGuard). WbemLocator is
    // the in-process wbemprox class; the returned interface is owned.
    let locator: IWbemLocator = unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("WMI is not available ({})", hr_text(e.code().0)))?;

    // SAFETY: all BSTR arguments are owned for the duration of the call;
    // null user/password/authority = current user; USE_MAX_WAIT bounds the
    // connection attempt (about two minutes at most).
    let services = unsafe {
        locator.ConnectServer(
            &BSTR::from(namespace.as_str()),
            &BSTR::new(),
            &BSTR::new(),
            &BSTR::new(),
            WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
            &BSTR::new(),
            None,
        )
    }
    .map_err(|e| format!("could not open WMI namespace {namespace} ({})", hr_text(e.code().0)))?;

    set_blanket(&services).map_err(|e| format!("could not set WMI security ({})", hr_text(e.code().0)))?;

    if remaining_ms(deadline).is_none() {
        return Err(timed_out(timeout));
    }

    // SAFETY: owned BSTR arguments; no context object. FORWARD_ONLY |
    // RETURN_IMMEDIATELY makes this semi-synchronous: it returns at once and
    // the results are pulled (with timeouts) through Next below.
    let enumerator: IEnumWbemClassObject = unsafe {
        services.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(wql),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )
    }
    .map_err(|e| format!("WMI query failed ({})", hr_text(e.code().0)))?;
    // The enumerator is a proxy to the WMI service too. Not every
    // enumerator is a proxy, so a failure here is not an error.
    let _ = set_blanket(&enumerator);

    let mut rows = Vec::new();
    loop {
        let Some(wait) = remaining_ms(deadline) else {
            return Err(timed_out(timeout));
        };
        let mut batch: [Option<IWbemClassObject>; BATCH] = Default::default();
        let mut returned: u32 = 0;
        // SAFETY: `batch` is a writable array of BATCH null interface slots;
        // Next fills the first `returned` with owned references, which drop
        // releases. `returned` is a valid out pointer.
        let hr = unsafe { enumerator.Next(wait, &mut batch, &mut returned) };
        if hr.is_err() {
            return Err(format!("WMI query failed ({})", hr_text(hr.0)));
        }
        for obj in batch.iter().take(returned as usize).flatten() {
            rows.push(read_object(obj)?);
        }
        match hr.0 {
            // All requested objects arrived; there may be more.
            0 => continue,
            // Fewer than asked for within the slice; the loop checks the
            // deadline before waiting again.
            x if x == WBEM_S_TIMEDOUT.0 => continue,
            // WBEM_S_FALSE (fewer than asked for, the set is complete) or
            // any other success code: done.
            _ => return Ok(rows),
        }
    }
}

/// Read every non-system property of one WMI object.
fn read_object(obj: &IWbemClassObject) -> Result<Row, String> {
    let mut row = Row::new();
    // SAFETY: `obj` is a live object; non-system properties only.
    unsafe { obj.BeginEnumeration(WBEM_FLAG_NONSYSTEM_ONLY.0) }
        .map_err(|e| format!("could not read a WMI object ({})", hr_text(e.code().0)))?;
    for _ in 0..MAX_PROPERTIES {
        let mut name = BSTR::new();
        let mut value = VARIANT::new();
        let mut cim_type: i32 = 0;
        let mut flavor: i32 = 0;
        // SAFETY: every out pointer is to a live local. Next writes an owned
        // BSTR and VARIANT that the locals' Drop impls free. At the end of the
        // list it returns WBEM_S_NO_MORE_DATA (a success code) and leaves the
        // name empty, which ends the loop.
        let r = unsafe { obj.Next(0, &mut name, &mut value, &mut cim_type, &mut flavor) };
        if let Err(e) = r {
            // SAFETY: ends the enumeration started above on the same object.
            let _ = unsafe { obj.EndEnumeration() };
            return Err(format!("could not read a WMI object ({})", hr_text(e.code().0)));
        }
        if name.is_empty() {
            break;
        }
        let raw = variant_to_raw(&value);
        row.insert(name.to_string(), to_json(raw, cim_type));
    }
    // SAFETY: ends the enumeration started above on the same object.
    let _ = unsafe { obj.EndEnumeration() };
    Ok(row)
}

/// A VARIANT's value, independent of COM, so the CIM conversion rules can be
/// tested without WMI.
#[derive(Debug, Clone, PartialEq)]
enum Raw {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Str(String),
    Array(Vec<Raw>),
}

/// Turn a VARIANT from WMI into a [`Raw`] value. Unknown types (embedded
/// objects, references by pointer) become `Raw::Null`.
fn variant_to_raw(v: &VARIANT) -> Raw {
    // SAFETY: reading the tag of a VARIANT is always valid.
    let vt = VARENUM(unsafe { v.as_raw().Anonymous.Anonymous.vt });
    if vt.0 & VT_ARRAY.0 != 0 {
        // SAFETY: the tag says the union holds a SAFEARRAY pointer, owned by
        // `v` and alive while `v` is borrowed.
        let psa = unsafe { v.as_raw().Anonymous.Anonymous.Anonymous.parray } as *const SAFEARRAY;
        return safearray_to_raw(psa, VARENUM(vt.0 & !VT_ARRAY.0));
    }
    // SAFETY: each arm reads only the union field the tag names.
    let u = unsafe { &v.as_raw().Anonymous.Anonymous.Anonymous };
    unsafe {
        match vt {
            VT_EMPTY | VT_NULL => Raw::Null,
            VT_BOOL => Raw::Bool(u.boolVal != 0),
            VT_I1 => Raw::Int(i64::from(u.cVal)),
            VT_I2 => Raw::Int(i64::from(u.iVal)),
            VT_I4 => Raw::Int(i64::from(u.lVal)),
            VT_I8 => Raw::Int(u.llVal),
            VT_UI1 => Raw::Int(i64::from(u.bVal)),
            VT_UI2 => Raw::Int(i64::from(u.uiVal)),
            VT_UI4 => Raw::Int(i64::from(u.ulVal)),
            VT_UI8 => Raw::UInt(u.ullVal),
            VT_R4 => Raw::Float(f64::from(u.fltVal)),
            VT_R8 => Raw::Float(u.dblVal),
            VT_BSTR => BSTR::try_from(v).map_or(Raw::Null, |b| Raw::Str(b.to_string())),
            _ => Raw::Null,
        }
    }
}

/// Read a one-dimensional SAFEARRAY of simple values.
fn safearray_to_raw(psa: *const SAFEARRAY, elem: VARENUM) -> Raw {
    if psa.is_null() {
        return Raw::Null;
    }
    // SAFETY: `psa` is a valid SAFEARRAY owned by the VARIANT the caller
    // borrows. Bounds come from the array itself; every element is copied out
    // through SafeArrayGetElement into a correctly sized local (BSTRs into an
    // owned BSTR that frees its copy).
    unsafe {
        if SafeArrayGetDim(psa) != 1 {
            return Raw::Null;
        }
        let elem = SafeArrayGetVartype(psa).unwrap_or(elem);
        let (Ok(lo), Ok(hi)) = (SafeArrayGetLBound(psa, 1), SafeArrayGetUBound(psa, 1)) else {
            return Raw::Null;
        };
        let mut out = Vec::new();
        for i in lo..=hi {
            let idx = i;
            let item = match elem {
                VT_BSTR => {
                    let mut s = BSTR::new();
                    SafeArrayGetElement(psa, &idx, &mut s as *mut BSTR as *mut _).map(|_| Raw::Str(s.to_string()))
                }
                VT_BOOL => {
                    let mut b: i16 = 0;
                    SafeArrayGetElement(psa, &idx, &mut b as *mut i16 as *mut _).map(|_| Raw::Bool(b != 0))
                }
                VT_I1 => get_num::<i8>(psa, idx).map(|n| Raw::Int(i64::from(n))),
                VT_UI1 => get_num::<u8>(psa, idx).map(|n| Raw::Int(i64::from(n))),
                VT_I2 => get_num::<i16>(psa, idx).map(|n| Raw::Int(i64::from(n))),
                VT_UI2 => get_num::<u16>(psa, idx).map(|n| Raw::Int(i64::from(n))),
                VT_I4 => get_num::<i32>(psa, idx).map(|n| Raw::Int(i64::from(n))),
                VT_UI4 => get_num::<u32>(psa, idx).map(|n| Raw::Int(i64::from(n))),
                VT_I8 => get_num::<i64>(psa, idx).map(Raw::Int),
                VT_UI8 => get_num::<u64>(psa, idx).map(Raw::UInt),
                VT_R4 => get_num::<f32>(psa, idx).map(|n| Raw::Float(f64::from(n))),
                VT_R8 => get_num::<f64>(psa, idx).map(Raw::Float),
                VT_UNKNOWN => {
                    // Embedded objects: release the copied reference.
                    let mut unk: Option<IUnknown> = None;
                    SafeArrayGetElement(psa, &idx, &mut unk as *mut _ as *mut _).map(|_| Raw::Null)
                }
                _ => return Raw::Null,
            };
            out.push(item.unwrap_or(Raw::Null));
        }
        Raw::Array(out)
    }
}

/// Copy one plain-number element out of a SAFEARRAY.
///
/// # Safety
/// `psa` must be a valid one-dimensional SAFEARRAY whose element type is `T`.
unsafe fn get_num<T: Default>(psa: *const SAFEARRAY, idx: i32) -> windows::core::Result<T> {
    let mut n = T::default();
    // SAFETY: the caller guarantees the element type is T, so the copy fits.
    unsafe { SafeArrayGetElement(psa, &idx, &mut n as *mut T as *mut _) }.map(|_| n)
}

/// Apply the CIM type to a raw VARIANT value.
///
/// - uint32 arrives as a signed VT_I4 and is reinterpreted as unsigned;
/// - uint64/sint64 arrive as strings and become numbers when they parse;
/// - char16 arrives as VT_I2 and becomes a one-character string.
fn to_json(raw: Raw, cim_type: i32) -> Value {
    let base = cim_type & !CIM_FLAG_ARRAY.0;
    match raw {
        Raw::Null => Value::Null,
        Raw::Bool(b) => Value::Bool(b),
        Raw::Int(i) => {
            if base == CIM_UINT32.0 && i < 0 {
                Value::from(u64::from(i as i32 as u32))
            } else if base == CIM_UINT16.0 && i < 0 {
                Value::from(u64::from(i as i16 as u16))
            } else if base == CIM_CHAR16.0 {
                char::from_u32(i as i16 as u16 as u32).map_or(Value::Null, |c| Value::String(c.to_string()))
            } else {
                Value::from(i)
            }
        }
        Raw::UInt(u) => Value::from(u),
        Raw::Float(f) => Number::from_f64(f).map_or(Value::Null, Value::Number),
        Raw::Str(s) => {
            if base == CIM_UINT64.0 {
                s.trim().parse::<u64>().map_or(Value::String(s), Value::from)
            } else if base == CIM_SINT64.0 {
                s.trim().parse::<i64>().map_or(Value::String(s), Value::from)
            } else {
                Value::String(s)
            }
        }
        Raw::Array(items) => Value::Array(items.into_iter().map(|r| to_json(r, base)).collect()),
    }
}

/// Convert a CIM DATETIME (`yyyymmddHHMMSS.mmmmmm±UUU`) to `yyyy-MM-dd`.
///
/// Returns None for intervals (`...:000`), wildcards (`*`), all-zero or
/// impossible dates, and anything that is not a CIM DATETIME.
#[allow(dead_code)] // used by the startup migrations
pub fn cim_date(s: &str) -> Option<String> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 8 || !b[..8].iter().all(u8::is_ascii_digit) {
        return None;
    }
    // A full value is 25 characters; an interval has ':' as its sign.
    if b.len() >= 22 && b[21] == b':' {
        return None;
    }
    if b.len() > 8 && !b[8..b.len().min(14)].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let year: u32 = s[0..4].parse().ok()?;
    let month: u32 = s[4..6].parse().ok()?;
    let day: u32 = s[6..8].parse().ok()?;
    if year == 0 || !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// Call a static WMI method that takes no input (for example
/// `PS_MMAgent.Get` in `root\Microsoft\Windows\PS_MMAgent`) and return its
/// output parameters as a JSON map.
///
/// Output parameters that hold an embedded object (such as a CDXML
/// `CmdletOutput`) are read one level deep into a nested map. Everything else
/// follows the rules of [`query`].
///
/// Returns `Err` if COM, the connection or the call fails (for example
/// access denied), or if `timeout` passes before the result arrives.
pub fn call_static_method(namespace: &str, class: &str, method: &str, timeout: Duration) -> Result<Row, String> {
    let (ns, c, m) = (namespace.to_string(), class.to_string(), method.to_string());
    on_worker(timeout, move || call_static_method_here(&ns, &c, &m, timeout))
}

/// [`call_static_method`] on the calling thread.
fn call_static_method_here(namespace: &str, class: &str, method: &str, timeout: Duration) -> Result<Row, String> {
    let deadline = Instant::now() + timeout;
    if remaining_ms(deadline).is_none() {
        return Err(timed_out(timeout));
    }
    // Declared first so it is dropped last (see `query`).
    let _com = ComGuard::init()?;
    let namespace = namespace.replace('/', "\\");
    // SAFETY: as in run_query: COM is initialised on this thread.
    let locator: IWbemLocator = unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("WMI is not available ({})", hr_text(e.code().0)))?;
    // SAFETY: as in run_query: owned BSTR arguments, current user.
    let services = unsafe {
        locator.ConnectServer(
            &BSTR::from(namespace.as_str()),
            &BSTR::new(),
            &BSTR::new(),
            &BSTR::new(),
            WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
            &BSTR::new(),
            None,
        )
    }
    .map_err(|e| format!("could not open WMI namespace {namespace} ({})", hr_text(e.code().0)))?;
    set_blanket(&services).map_err(|e| format!("could not set WMI security ({})", hr_text(e.code().0)))?;

    let mut call: Option<IWbemCallResult> = None;
    // SAFETY: owned BSTR arguments; no context and no input object.
    // RETURN_IMMEDIATELY makes the call semi-synchronous: the result is
    // fetched below through the call-result object, with a timeout.
    unsafe {
        services.ExecMethod(
            &BSTR::from(class),
            &BSTR::from(method),
            WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
            None,
            None,
            Some(&mut call),
        )
    }
    .map_err(|e| format!("WMI method {class}.{method} failed ({})", hr_text(e.code().0)))?;
    let call = call.ok_or_else(|| format!("WMI method {class}.{method} gave no result"))?;
    let _ = set_blanket(&call);

    let out = loop {
        let Some(wait) = remaining_ms(deadline) else {
            return Err(timed_out(timeout));
        };
        // SAFETY: a live call-result object; the returned object is owned.
        match unsafe { call.GetResultObject(wait) } {
            Ok(obj) => break obj,
            // Still running when the slice ended: wait again until the deadline.
            // (A null object with a success code is how the windows crate
            // reports WBEM_S_TIMEDOUT.)
            Err(e) if [0, WBEM_S_TIMEDOUT.0, WBEM_E_TIMED_OUT.0].contains(&e.code().0) => {
                // A success code with no object can also mean "finished, no
                // output": pause briefly so that case can't spin a core until
                // the deadline.
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(e) if e.code().0 == WBEM_E_ACCESS_DENIED.0 => {
                return Err(format!("WMI method {class}.{method}: access denied"))
            }
            Err(e) => return Err(format!("WMI method {class}.{method} failed ({})", hr_text(e.code().0))),
        }
    };

    let mut row = read_object(&out)?;
    let embedded: Vec<String> = row.iter().filter(|(_, v)| v.is_null()).map(|(k, _)| k.clone()).collect();
    for name in embedded {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut value = VARIANT::new();
        // SAFETY: `wide` is a NUL-terminated name alive for the call; the
        // VARIANT is a live local that frees what Get writes into it.
        if unsafe { out.Get(PCWSTR(wide.as_ptr()), 0, &mut value, None, None) }.is_err() {
            continue;
        }
        // SAFETY: reading the tag of a VARIANT is always valid.
        let vt = VARENUM(unsafe { value.as_raw().Anonymous.Anonymous.vt });
        if vt != VT_UNKNOWN {
            continue;
        }
        let Ok(unk) = IUnknown::try_from(&value) else { continue };
        let Ok(inner) = unk.cast::<IWbemClassObject>() else { continue };
        row.insert(name, Value::Object(read_object(&inner)?));
    }
    Ok(row)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cim_date_full_value() {
        assert_eq!(cim_date("20241201000000.000000+000").as_deref(), Some("2024-12-01"));
        assert_eq!(cim_date("20230515123456.500000-300").as_deref(), Some("2023-05-15"));
        assert_eq!(cim_date(" 20240229000000.000000+060 ").as_deref(), Some("2024-02-29"));
    }

    #[test]
    fn cim_date_date_only() {
        assert_eq!(cim_date("20200101").as_deref(), Some("2020-01-01"));
    }

    #[test]
    fn cim_date_rejects_bad_values() {
        assert_eq!(cim_date(""), None);
        assert_eq!(cim_date("2024"), None);
        assert_eq!(cim_date("00000000000000.000000+000"), None);
        assert_eq!(cim_date("20241301000000.000000+000"), None);
        assert_eq!(cim_date("20230229000000.000000+000"), None);
        assert_eq!(cim_date("20240431000000.000000+000"), None);
        assert_eq!(cim_date("2024****000000.000000+000"), None);
        assert_eq!(cim_date("20241201**0000.000000+000"), None);
        assert_eq!(cim_date("00000001000000.000000:000"), None);
        assert_eq!(cim_date("20241201000000.000000:000"), None);
        assert_eq!(cim_date("12/01/2024"), None);
        assert_eq!(cim_date("２０２４１２０１"), None);
    }

    #[test]
    fn to_json_scalars() {
        assert_eq!(to_json(Raw::Null, CIM_UINT32.0), Value::Null);
        assert_eq!(to_json(Raw::Bool(true), 11), json!(true));
        assert_eq!(to_json(Raw::Int(8), 19), json!(8));
        assert_eq!(to_json(Raw::Int(-5), 3), json!(-5));
        assert_eq!(to_json(Raw::Float(1.5), 5), json!(1.5));
        assert_eq!(to_json(Raw::Float(f64::NAN), 5), Value::Null);
        assert_eq!(to_json(Raw::Str("abc".into()), 8), json!("abc"));
        assert_eq!(to_json(Raw::UInt(u64::MAX), CIM_UINT64.0), json!(u64::MAX));
    }

    #[test]
    fn to_json_uint32_reinterprets_sign() {
        assert_eq!(to_json(Raw::Int(-1), CIM_UINT32.0), json!(4_294_967_295u64));
        assert_eq!(to_json(Raw::Int(-1), CIM_UINT16.0), json!(65_535u64));
        // Signed CIM types keep the sign.
        assert_eq!(to_json(Raw::Int(-1), 3), json!(-1));
    }

    #[test]
    fn to_json_64_bit_strings_become_numbers() {
        assert_eq!(to_json(Raw::Str("17179869184".into()), CIM_UINT64.0), json!(17_179_869_184u64));
        assert_eq!(to_json(Raw::Str("18446744073709551615".into()), CIM_UINT64.0), json!(u64::MAX));
        assert_eq!(to_json(Raw::Str("-42".into()), CIM_SINT64.0), json!(-42));
        // Not numeric: kept as text.
        assert_eq!(to_json(Raw::Str("n/a".into()), CIM_UINT64.0), json!("n/a"));
        assert_eq!(to_json(Raw::Str("-1".into()), CIM_UINT64.0), json!("-1"));
        // A string property that looks numeric stays a string.
        assert_eq!(to_json(Raw::Str("123".into()), 8), json!("123"));
    }

    #[test]
    fn to_json_datetime_stays_raw() {
        let s = "20241201000000.000000+000";
        assert_eq!(to_json(Raw::Str(s.into()), 101), json!(s));
    }

    #[test]
    fn to_json_char16() {
        assert_eq!(to_json(Raw::Int(65), CIM_CHAR16.0), json!("A"));
    }

    #[test]
    fn to_json_arrays_use_element_type() {
        let arr = Raw::Array(vec![Raw::Str("5".into()), Raw::Str("x".into()), Raw::Null]);
        assert_eq!(to_json(arr, CIM_UINT64.0 | CIM_FLAG_ARRAY.0), json!([5, "x", null]));
        let arr = Raw::Array(vec![Raw::Int(-1), Raw::Int(2)]);
        assert_eq!(to_json(arr, CIM_UINT32.0 | CIM_FLAG_ARRAY.0), json!([4_294_967_295u64, 2]));
        assert_eq!(to_json(Raw::Array(vec![]), 8 | CIM_FLAG_ARRAY.0), json!([]));
    }

    #[test]
    fn remaining_ms_after_deadline_is_none() {
        assert_eq!(remaining_ms(Instant::now()), None);
        let ms = remaining_ms(Instant::now() + Duration::from_secs(5)).unwrap();
        assert!(ms > 4000 && ms <= 5000);
    }

    #[test]
    fn zero_timeout_errors_without_blocking() {
        let r = query("root\\cimv2", "SELECT Caption FROM Win32_OperatingSystem", Duration::ZERO);
        assert!(r.unwrap_err().contains("timed out"));
    }

    // Live tests: read-only WMI queries on this PC. Run with
    // `cargo test wmi -- --ignored`.

    const LIVE: Duration = Duration::from_secs(20);

    // Runs in CI too (read-only): a break in the COM path fails the build.
    #[test]
    fn live_operating_system_caption() {
        let rows = query("root\\cimv2", "SELECT Caption FROM Win32_OperatingSystem", LIVE).unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        let caption = rows[0]["Caption"].as_str().unwrap();
        assert!(caption.contains("Windows"), "{caption}");
        // Only the selected property (system properties are skipped).
        assert_eq!(rows[0].len(), 1, "{:?}", rows[0]);
    }

    #[test]
    #[ignore]
    fn live_processor_name_and_cores() {
        let rows = query("root/cimv2", "SELECT Name, NumberOfCores, MaxClockSpeed FROM Win32_Processor", LIVE).unwrap();
        assert!(!rows.is_empty());
        for row in &rows {
            assert!(!row["Name"].as_str().unwrap().trim().is_empty(), "{row:?}");
            let cores = row["NumberOfCores"].as_u64().unwrap();
            assert!((1..=1024).contains(&cores), "{row:?}");
            assert!(row["MaxClockSpeed"].as_u64().unwrap() > 0, "{row:?}");
        }
    }

    #[test]
    #[ignore]
    fn live_uint64_and_datetime() {
        let rows = query(
            "root\\cimv2",
            "SELECT TotalVisibleMemorySize, InstallDate, LastBootUpTime FROM Win32_OperatingSystem",
            LIVE,
        )
        .unwrap();
        let row = &rows[0];
        // uint64 arrives as a string from WMI; it must come back a number.
        assert!(row["TotalVisibleMemorySize"].as_u64().unwrap() > 1024, "{row:?}");
        let boot = row["LastBootUpTime"].as_str().unwrap();
        let date = cim_date(boot).unwrap();
        assert_eq!(date.len(), 10, "{date}");
        assert!(row["InstallDate"].is_string(), "{row:?}");
    }

    #[test]
    #[ignore]
    fn live_standard_cimv2_net_adapter() {
        let rows =
            query("root\\StandardCimv2", "SELECT Name, InterfaceIndex, Virtual, Speed FROM MSFT_NetAdapter", LIVE)
                .unwrap();
        assert!(!rows.is_empty());
        for row in &rows {
            assert!(row["Name"].is_string(), "{row:?}");
            assert!(row["InterfaceIndex"].is_u64(), "{row:?}");
            assert!(row["Virtual"].is_boolean(), "{row:?}");
            // Speed is uint64: a number, or null when the adapter has none.
            assert!(row["Speed"].is_u64() || row["Speed"].is_null(), "{row:?}");
        }
    }

    #[test]
    #[ignore]
    fn live_array_property() {
        let rows = query(
            "root\\cimv2",
            "SELECT IPAddress FROM Win32_NetworkAdapterConfiguration WHERE IPEnabled = TRUE",
            LIVE,
        )
        .unwrap();
        for row in &rows {
            let v = &row["IPAddress"];
            assert!(v.is_null() || v.as_array().unwrap().iter().all(Value::is_string), "{row:?}");
        }
    }

    #[test]
    fn live_works_on_an_sta_thread_and_repeatedly() {
        use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
        std::thread::spawn(|| {
            // SAFETY: a fresh thread; balanced by CoUninitialize below.
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            assert!(hr.is_ok());
            for _ in 0..3 {
                let rows = query("root\\cimv2", "SELECT Caption FROM Win32_OperatingSystem", LIVE).unwrap();
                assert_eq!(rows.len(), 1);
            }
            // SAFETY: balances the CoInitializeEx above on this thread.
            unsafe { CoUninitialize() };
        })
        .join()
        .unwrap();
        // And on an MTA thread, twice (first S_OK, then S_FALSE inside a
        // caller's own init).
        std::thread::spawn(|| {
            // SAFETY: balanced by CoUninitialize below.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            assert!(hr.is_ok());
            assert_eq!(query("root\\cimv2", "SELECT Caption FROM Win32_OperatingSystem", LIVE).unwrap().len(), 1);
            // SAFETY: balances the CoInitializeEx above.
            unsafe { CoUninitialize() };
            assert_eq!(query("root\\cimv2", "SELECT Caption FROM Win32_OperatingSystem", LIVE).unwrap().len(), 1);
        })
        .join()
        .unwrap();
    }

    #[test]
    #[ignore]
    fn live_static_method_reads_embedded_output() {
        let r = call_static_method(r"root\Microsoft\Windows\PS_MMAgent", "PS_MMAgent", "Get", LIVE);
        if crate::util::is_admin() {
            let row = r.unwrap();
            assert!(row["CmdletOutput"]["MemoryCompression"].is_boolean(), "{row:?}");
        } else {
            // Windows refuses this one unelevated.
            assert!(r.unwrap_err().contains("access denied"));
        }
        assert!(call_static_method("root\\cimv2", "No_Such_Class", "Get", LIVE).is_err());
        assert!(call_static_method("root\\cimv2", "X", "Y", Duration::ZERO).unwrap_err().contains("timed out"));
    }

    #[test]
    #[ignore]
    fn live_bad_namespace_is_an_error() {
        assert!(query("root\\no_such_namespace", "SELECT * FROM X", LIVE).is_err());
    }
}
