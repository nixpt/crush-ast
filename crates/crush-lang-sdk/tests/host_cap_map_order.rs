//! Issue #770: a map built by a host cap iterates, and so prints, in the same
//! order on every run. Each case builds the map many times: a `HashMap` on the
//! way would reseed between builds and give a different order.

use crush_lang_sdk::caps::text_as_value;
use crush_lang_sdk::{ai_native, concurrency_native, dom_native};
use crush_vm::HostCaps;

#[test]
fn stub_caps_print_ok_kind_echo_on_every_call() {
    let mut caps = HostCaps::new();
    ai_native::register(&mut caps);
    concurrency_native::register(&mut caps);
    dom_native::register(&mut caps);

    for (family, kind) in [
        ("ai_native", "query"),
        ("concurrency_native", concurrency_native::KINDS[0]),
        ("dom_native", dom_native::KINDS[0]),
    ] {
        let name = format!("{family}.{kind}");
        let cap = caps.get(&name).unwrap_or_else(|| panic!("no cap {name}"));
        for _ in 0..32 {
            let out = cap.call(vec![]).unwrap().unwrap();
            assert_eq!(
                out.to_string(),
                format!("{{ok: true, kind: {kind}, echo: []}}"),
                "{name}"
            );
        }
    }
}

#[test]
fn text_as_value_keeps_the_key_order_of_the_text() {
    let text = "{f: 1, e: 2, d: 3, c: 4, b: 5, a: 6}";
    for _ in 0..32 {
        assert_eq!(text_as_value(text).to_string(), text);
    }
}
