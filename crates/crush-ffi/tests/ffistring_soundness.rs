//! Soundness of the `FfiString` deref and the plugin function pointer type.
//!
//! `FfiString` is a `(ptr, len)` pair with public fields, so safe code can
//! construct one pointing anywhere. Reading through it must therefore require
//! `unsafe` (see the `compile_fail` doctests on `FfiString::as_str` and
//! `CrushPluginFunc`, which fail if either becomes safe again).
//!
//! Run under Miri to check the sound usage has no UB:
//!   cargo +nightly miri test -p crush-ffi --test ffistring_soundness

use crush_ffi::{CrushPluginFunc, FfiString, FfiValue};

#[test]
fn forged_string_is_constructible_but_not_dereferenced_safely() {
    // Building a bogus value is safe; only reading it needs `unsafe`, and the
    // caller owns that obligation. A forged pointer with zero length is valid.
    let forged = FfiString {
        ptr: std::ptr::dangling::<std::ffi::c_char>(),
        len: 0,
    };
    assert_eq!(unsafe { forged.as_str() }, Some(""));
    let null = FfiString {
        ptr: std::ptr::null(),
        len: 4,
    };
    assert_eq!(unsafe { null.as_str() }, Some(""));
}

#[test]
fn string_round_trips_while_source_is_alive() {
    let owned = String::from("hello, plugin");
    let f = FfiString::from_str(&owned);
    assert_eq!(unsafe { f.as_str() }, Some("hello, plugin"));
}

#[test]
fn invalid_utf8_is_rejected() {
    let bytes = [0xffu8, 0xfe];
    let f = FfiString {
        ptr: bytes.as_ptr() as *const _,
        len: bytes.len(),
    };
    assert_eq!(unsafe { f.as_str() }, None);
}

unsafe extern "C" fn write_int(_args: *const FfiValue, _n: usize, out: *mut FfiValue) -> bool {
    unsafe { *out = FfiValue::from_int(7) };
    true
}

#[test]
fn plugin_func_is_an_unsafe_fn_pointer() {
    let f: CrushPluginFunc = write_int;
    let mut out = FfiValue::null();
    assert!(unsafe { f(std::ptr::null(), 0, &mut out) });
    assert_eq!(unsafe { out.data.integer }, 7);
}
