#![allow(improper_ctypes_definitions)]

use std::ffi::c_char;

#[repr(u8)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FfiType {
    Null = 0,
    Bool = 1,
    Int = 2,
    Float = 3,
    String = 4,
    Error = 5,
    Array = 6,
    Object = 7,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct FfiString {
    pub ptr: *const c_char,
    pub len: usize,
}

impl FfiString {
    /// Borrow the bytes as a `&str`. Returns `None` if they are not UTF-8; a
    /// null pointer or zero length yields `Some("")`.
    ///
    /// This is `unsafe` because `FfiString` is a plain `(ptr, len)` pair with
    /// public fields: safe code can build one that points anywhere, and the
    /// returned lifetime `'a` is chosen by the caller. A safe dereference
    /// would therefore reach undefined behaviour from safe code.
    ///
    /// # Safety
    ///
    /// If `ptr` is non-null and `len > 0`, `ptr` must be valid for reads of
    /// `len` bytes, and those bytes must not be mutated or freed for the whole
    /// of `'a`.
    ///
    /// Calling it without an `unsafe` block does not compile:
    ///
    /// ```compile_fail
    /// let s = crush_ffi::FfiString::from_str("hi");
    /// let _ = s.as_str();
    /// ```
    pub unsafe fn as_str<'a>(self) -> Option<&'a str> {
        if self.ptr.is_null() || self.len == 0 {
            return Some("");
        }
        // SAFETY: the caller upholds the contract documented above.
        unsafe {
            let slice = std::slice::from_raw_parts(self.ptr as *const u8, self.len);
            std::str::from_utf8(slice).ok()
        }
    }

    /// Create an FfiString from a Rust &str (caller must keep source alive).
    ///
    /// Not `FromStr::from_str`: an `FfiString` borrows `s` (the caller must keep
    /// the source alive), which the `FromStr` contract ("self-contained value
    /// from an owned string") cannot express.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        FfiString {
            ptr: s.as_ptr() as *const c_char,
            len: s.len(),
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct FfiArray {
    pub ptr: *const FfiValue,
    pub len: usize,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct FfiObject {
    /// Opaque pointer to heap-allocated object data.
    pub ptr: *mut std::ffi::c_void,
    pub len: usize,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub union FfiValueData {
    pub boolean: bool,
    pub integer: i64,
    pub float: f64,
    pub string: FfiString,
    pub array: FfiArray,
    pub object: FfiObject,
}

#[repr(C)]
pub struct FfiValue {
    pub tag: FfiType,
    pub data: FfiValueData,
}

impl Default for FfiValue {
    fn default() -> Self {
        FfiValue {
            tag: FfiType::Null,
            data: FfiValueData { integer: 0 },
        }
    }
}

impl FfiValue {
    pub fn null() -> Self {
        Self::default()
    }
    pub fn from_bool(b: bool) -> Self {
        FfiValue {
            tag: FfiType::Bool,
            data: FfiValueData { boolean: b },
        }
    }
    pub fn from_int(i: i64) -> Self {
        FfiValue {
            tag: FfiType::Int,
            data: FfiValueData { integer: i },
        }
    }
    pub fn from_float(f: f64) -> Self {
        FfiValue {
            tag: FfiType::Float,
            data: FfiValueData { float: f },
        }
    }
    pub fn from_string(s: &str) -> Self {
        FfiValue {
            tag: FfiType::String,
            data: FfiValueData {
                string: FfiString::from_str(s),
            },
        }
    }
    pub fn error(msg: &str) -> Self {
        FfiValue {
            tag: FfiType::Error,
            data: FfiValueData {
                string: FfiString::from_str(msg),
            },
        }
    }
}

/// A standard signature for an FFI exported function.
///
/// Argument buffers and strings are borrowed from the host and remain valid
/// only until this function returns. A plugin must not retain their pointers.
/// The host copies scalar output values immediately after return. String and
/// error result pointers remain plugin-owned and must stay valid until the
/// plugin's next call on the same thread; a per-thread scratch buffer is a
/// suitable implementation for dynamically formatted results.
///
/// Returns true on success. On failure, write a string error to `out_result`.
///
/// The type is `unsafe extern "C" fn` because implementations dereference
/// `args` (for `arg_count` elements) and `out_result`; a safe fn pointer would
/// let safe code call an export with arbitrary pointers.
///
/// # Safety
///
/// The caller must pass `args` valid for reads of `arg_count` `FfiValue`s
/// (it may be dangling only when `arg_count == 0`), with any string pointers
/// inside them valid for their `len`, and `out_result` valid for a write of
/// one `FfiValue`.
///
/// Calling an export without an `unsafe` block does not compile:
///
/// ```compile_fail
/// fn call(f: crush_ffi::CrushPluginFunc) {
///     let mut out = crush_ffi::FfiValue::null();
///     f(std::ptr::null(), 0, &mut out);
/// }
/// ```
pub type CrushPluginFunc = unsafe extern "C" fn(
    args: *const FfiValue,
    arg_count: usize,
    out_result: *mut FfiValue,
) -> bool;

#[repr(C)]
pub struct CrushPluginExport {
    pub name: *const c_char,
    pub func: CrushPluginFunc,
}

#[repr(C)]
pub struct CrushPlugin {
    pub plugin_name: *const c_char,
    pub exports: *const CrushPluginExport,
    pub export_count: usize,
}

unsafe impl Sync for CrushPluginExport {}
unsafe impl Sync for CrushPlugin {}
