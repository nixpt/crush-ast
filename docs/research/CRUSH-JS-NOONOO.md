# CRUSH-JS-NOONOO — can a page's JS/TS run in the Crush VM and drive a noonoo DOM?

Design note, 2026-12-15, by panini (task CRUSH-JSMIX). Measured at crush-ast `main` `55f5fa9f`, noonoo at `2ef02c6` (v0.20.0, local; the working tree had uncommitted changes in `noonoo-shell` that I did not touch), noonoo-crush `94ba005`, arniko `b77d6db`. Every claim is tagged **[ran]** (I executed it), **[read]** (I read the source or doc) or **[reasoned]** (inference, not tested).

## Conclusions

1. Yes for a procedural subset, today. A JS file lowered by the boa walker called `dom.*` host capabilities backed by a live noonoo `Document` and edited it: query, read, set attribute, set text, create, append. [ran, section "Prototype"]
2. It needs no `process.exec`. The caps are native `HostCap`s registered by the host; the VM refuses them by name when they are not granted. [ran]
3. The web-shaped surface (`document.querySelector`, `el.textContent = …`, `el.setAttribute(…)`) does not lower yet: `document` is "not defined" (CRUSH-687), and a method call on a receiver that came from a function result refuses (CRUSH-zorro-44). [ran]
4. Classes work for the object layer: a JS `Element` wrapper class with methods and a `textContent` getter/setter, holding an integer handle, ran correctly. The limit is that the receiver must have been bound with `new Element(…)` in the same file. [ran]
5. Events are the hard part and were not prototyped: a listener is a JS closure the host must call back, which needs callback values (CRUSH-zorro-20) and a host-to-VM job path (CRUSH-254). noonoo's side is ready (`noonoo-events` bubbles). [read, reasoned]
6. The caps belong in `arniko-crush`, not in noonoo and not in crush-lang-sdk: the captain's 2026-11-07 decision is that noonoo knows nothing about Crush and `dom.*` caps live in `arniko-crush`. [read]
7. noonoo-crush v0.1.0 exposes four read-only one-shot views of an HTML string (tree, paint ops, a11y, SVG) plus a version string. It has no live document, no query, no mutation and no events. [read]
8. `process.exec` is there only because Crush source cannot call native code without a capability and the stock 0.13 host registers none for noonoo. It can be dropped by registering noonoo-backed caps in the host. [read, reasoned; the registration itself ran in the prototype]
9. Module linking (CRUSH-686) decides whether the `Element` wrapper can ship as a prelude module instead of being pasted into every script.
10. Nothing here touches capsules#19 or crush-ast#680.

## 1. The DOM subset as Crush caps

Names follow the ones surfer already uses and the 2026-11-07 noonoo review lists for `arniko-crush` (`dom.query`, `dom.query_all`, `dom.text`, `dom.attr`, `dom.tag`, `dom.inner_html`, `dom.set_text`, `dom.set_attr`). [read] The prototype implements the first seven of those plus `dom.create` and `dom.append`.

| Cap | Signature | Proposed grant | noonoo call |
|---|---|---|---|
| `dom.query(sel)` | string → handle or null | `dom.read` | `noonoo_query::query_selector` |
| `dom.query_all(sel)` | string → array of handle | `dom.read` | `query_selector_all` |
| `dom.text(h)` | handle → string | `dom.read` | `Document::text_content` |
| `dom.attr(h, name)` | → string or null | `dom.read` | `ElementData::attr` |
| `dom.tag(h)` | → string or null | `dom.read` | `NodeData::Element` name |
| `dom.inner_html(h)` | → string | `dom.read` | missing in noonoo (review item 1, step 1) |
| `dom.set_text(h, s)` | → bool | `dom.write` | create text node, `replace_children` |
| `dom.set_attr(h, name, v)` | → bool | `dom.write` | `DocumentMutator::set_attribute` |
| `dom.create(tag)` | → handle | `dom.write` | `Document::create_element` |
| `dom.append(parent, child)` | → bool | `dom.write` | `DocumentMutator::append_child` |
| `dom.remove(h)` | → bool | `dom.write` | `DocumentMutator::remove` |
| `dom.on(h, type, fn)` | → listener id | `dom.events` | `noonoo_events::dispatch` via an `EventListener` |

Grants. Crush grants are flat by capability name, so the three grant names above gate whole families. [read: CRUSH-395, crush-web README] The finer rule, who may touch which subtree, is already in noonoo: `noonoo-caps` has `Scope` (capability plus resource), `Action::{Read, Write}`, `Gate::guard(node, scope)` and `GatedMutator`. `HostCap::call` is not told who calls, so one `Subject` is fixed when the caps are registered, one per script. [read: noonoo-caps, review step 1] So: the Crush grant says a script may use `dom.write` at all; the noonoo policy says where.

Failure is loud: an ungranted cap is `unknown capability: dom.query`; a null or stale handle is `dom: expected a node handle, got Null`. [ran]

Existing parallel surfaces, so this is not a fourth contract by accident: the VM's ten `dom_native.*` gates are stubs that echo, and since CRUSH-395 fail closed; they pass no arguments to the handler on any tier, and CRUSH-252 (real provider, Backlog) is the ticket to change that [read]. bozo's `DomBridge::op(cmd, &[String]) -> String` with a generic `dom.op` cap is a second contract, and surfer's `surfer_dom(action, a1, a2, a3)` a third [read]. I recommend typed `dom.*` caps (above) as the front door and `dom.op` kept as the generic escape; CRUSH-252 should be the place that picks.

## 2. JS objects: Kinds or handles

Three layers, each tested or marked.

- **Handle.** A node is a host-owned handle. The prototype uses a small integer into a table of `NodeId`; the script cannot forge one, because `NodeId` has no public constructor outside noonoo's own tests. [ran; read for the constructor] The VM also has `Value::Foreign(u64)`, "opaque reference to an external environment object", with id equality; I did not use it. [read]
- **Wrapper Kind.** `Element`, `Node`, `Document`, `Event` are ordinary JS classes in a prelude, with the handle in a field: `class Element { constructor(h){ this.h = h } setAttribute(k,v){ dom.set_attr(this.h,k,v) } get textContent(){ return dom.text(this.h) } set textContent(v){ dom.set_text(this.h,v) } }`. Under the boa lowering these become COSM Kinds (`Resolution::PrototypeChain`, `Receiver::DynamicThis`, `Construct::JsNew`, CRUSH-277), so methods, getters, setters and inheritance (`HTMLElement extends Element`) come from what is already built. [ran: methods, getter, setter; read: the COSM mapping]
- **Host-declared Kind.** Alternatively the host supplies a `CosmModule` through `Program::cosm` with a sealed one-field Kind. [read: CRUSH-277 S1; not run]

What blocks the web-shaped spelling, all [ran]:

| Script | Result |
|---|---|
| `const el = new Element(dom.query("#a")); el.setAttribute(…)` | works |
| `const el = qs("#a"); el.setAttribute(…)` where `qs` returns `new Element(…)` | walk refusal: "a method call on this value waits for CRUSH-277/zorro-44" |
| `const h = dom.query("#a"); h.textContent = "x"` | runtime error `type error: expected array or map, got int`; a bare handle has no properties |
| `document.querySelector("#a")` | walk refusal: `document.querySelector()` is not supported (CRUSH-687) |
| `dom.on(h, "click", () => …)` | walk refusal on the missing `dom.on` row; I did not isolate whether the arrow function is accepted as an argument |

The first one is the dependency on zorro-44: JS method calls lower to member calls only where the receiver is provably an instance, and parameters and function results stay loud on purpose (the ticket's decision D4). The general rule, `CALL_MEMBER` on a record whose Kind is only known at run time, is what DOM-shaped code needs. [read: zorro-44, CRUSH-277]

Identity. Two queries of the same node give the same handle in the prototype (it looks the node up in the table), but two wrapper objects, so `a === b` would be false on the wrappers unless the prelude caches by handle. surfer's bootstrap keys listeners by node id for the same reason. [reasoned; read: `dom_bootstrap.js`]

Precedent worth reading before building: surfer's `dom_bootstrap.js` is 1,482 lines of JS that defines `document`, elements, events and timers over one native op, with element handles as wrappers carrying `__nid`. [read] The wrapper-over-handle model here is the same design; the difference is that this one has to be accepted by the Crush walker rather than by boa.

## 3. What noonoo-crush exposes, and what is missing

Exposes (`noonoo-crush` `94ba005`, `src/noonoo.crush`) [read]: `noonoo_tree(html, opts)`, `noonoo_paint`, `noonoo_a11y`, `noonoo_svg`, `noonoo_version`. Each takes a whole HTML string, runs the `noonoo` CLI once (`--tree`, `--paint`, `--a11y`, `--paint-svg`, `--version`) and returns parsed JSON or text. It is a stateless, read-only, one-shot bridge.

Missing for a page script: a persistent document, handles, `query`, any mutation, any event, `inner_html`, timers. Everything the note's section 1 lists is absent. Missing on the noonoo side (from the 2026-11-07 review, not re-verified at `2ef02c6`): HTML serialisation, errors for removed nodes, and style set/remove. [read]

I did not run noonoo-crush.

## 4. Where arniko, Mustang, crush-web and bozo fit

- **noonoo** is the document, style, layout, paint and event engine. It is the DOM here. `noonoo-dom`, `-query`, `-events`, `-headless`, `-caps` are what the caps call. `Document`, `Engine`, `Policy` and `Gate` are `Send + Sync`, which `HostCap` requires. [read]
- **arniko** is the UI SDK on the Bliss engine (28 components); `arniko-crush` registers `arniko.*` caps that return HTML strings and has no engine dependency. By the captain's 2026-11-07 decision the chain is `arniko-crush` → `arniko` → `noonoo`, and the live `dom.*` caps go in `arniko-crush`. [read] The prototype registers its caps in a scratch crate only to prove the model; it is not a proposal to put them there.
- **Bliss** is the older engine, moved to `nixpt/bliss-engine`; surfer's page content still runs on it. noonoo is its replacement and the migration order is in noonoo's review doc. [read]
- **Mustang** is arniko's GPU post-processor (blur and transforms over a vello scene). It is on the output side only, after paint; a headless script run does not need it. [read]
- **crush-web** is Crush in wasm: it grants `math`, `str`, `sys`, `caison.parse` and an optional `time`, `env`, `fs`; `process`, `net` and `polyglot.bash` are never grantable. [read] So a `process.exec` noonoo capsule can never run there, and noonoo-backed `dom.*` caps could, if the noonoo crates build for wasm32. I did not try that build. [reasoned]
- **bozo** is the browser script layer on crush-ast (patched boa forks, `ScriptRunner`, `<script>` lifecycle, sandbox). It targets the FastVM `Capability` trait, not `HostCap`, so its `dom.op` cap is a different trait from the one used here. It is the nearest existing home for "a page's script runs under grants"; the DOM contract it declares is the 35-op `DomBridge`. [read] bozo's own README says fixes belong upstream in crush-ast.

## 5. Why noonoo-crush needs `process.exec`, and whether it can drop it

Call sites [read]: `src/noonoo.crush:43`, `process.exec("sh", ["-c", script, "sh", html, bin])`, where `script` is `printf %s "$1" | "$2" <flag> -`; and `src/noonoo.crush:113`, `process.exec(bin, ["--version"])`. `capsule.toml` declares `required = ["process.exec"]`. `src/cli.crush:11` only mentions it in a comment.

Why: a Crush capsule is Crush source, and the only way out of the VM is a capability. The stock 0.13.0 host registers none for noonoo, and noonoo is local and unpublished (the 2026-11-07 decision: no remote, no publish), so the capsule shells out to the CLI. Because `process.exec` cannot feed a child's stdin on 0.13.0, the HTML travels as an `argv` value through `sh`, which costs a POSIX `sh`, the OS argument limit (about 128 KiB) and one process per call. The README says the stdin/opts form exists on crush-ast `main`. [read]

Can it drop it: yes, if the host registers noonoo-backed caps. The prototype did: no subprocess, no `sh`, state kept across calls. The capsule's `required` list would then name `dom.read` / `dom.write` instead of `process.exec`, and it would run only on a host that registers them (an `arniko-crush` build, not the stock `crush-run`). `process.exec` is also the widest cap there is, any binary, and cannot be narrowed to noonoo; that is a reason to prefer the caps. [reasoned] A native plugin through `crush-ffi` (`crush-plugin-example` is a cdylib) is a third route that would keep the stock host; I did not examine its value types or its grant. [not examined]

## 6. Held items

- capsules#19, "Add noonoo 0.1.0": open, held by the captain for `process.exec`. Not touched.
- crush-ast#680, the `noonoo-crush-py` wheel: held. Not touched.
- Both stay as they are whatever this note concludes. If the caps route is taken, #19 would be superseded by a different capsule declaration rather than edited.

## Prototype

What it is: a scratch crate, `jsmix-proto`, that depends on `crush-lang-js`, `crush-frontend`, `crush-lang-sdk`, `crush-vm` (this checkout) and `noonoo-dom`, `-html`, `-query`, `-headless` (path deps into the local noonoo checkout). It parses an HTML file into a noonoo `Document`, registers nine `dom.*` `HostCap`s over a `Mutex<Document>` and a handle table, lowers the JS file with the boa lowering, compiles, runs, and prints the script's output and the final tree as noonoo's headless JSON. The only change to crush-ast is nine rows in `lower/builtins.rs` (`row("dom.query", Exactly(1), Cap("dom.query"))` and so on), the same pattern as the existing `xip.invoke` row; it is a patch, not in this PR.

The prototype (a scratch host crate, a 9-row `lower/builtins.rs` patch and the test scripts) is kept outside this repo. All runs on CPU, no GPU, nothing executed outside the VM.

Script and result [ran]:

```js
const h = dom.query("#title");
console.log(dom.tag(h));            // h1
console.log(dom.text(h));           // Hello
console.log(dom.attr(h, "class"));  // a
dom.set_attr(h, "class", "b big");
dom.set_text(h, "Edited by Crush");
const li = dom.create("li");
dom.set_text(li, "three");
dom.append(dom.query("#list"), li);
console.log(dom.query_all("#list li").length);  // 3
```

The final noonoo tree has `<h1 id="title" class="b big">Edited by Crush</h1>` and a third `<li>three</li>` in the list. The same script with the caps not registered stops with `unknown capability: dom.query`. The `Element` wrapper class with a `textContent` getter and setter ran the same way. Table of the refusals is in section 2.

Not done: events, timers, `inner_html`, the grant mapping onto `noonoo-caps` (the prototype registers every cap unconditionally), a wasm build.

Next steps, in order of what unblocks what: CRUSH-687 (host globals, the `document` object), CRUSH-zorro-44 (receivers on function results), CRUSH-686 (module linking so the wrapper classes are a module), CRUSH-252 (pick the one DOM contract), then events on top of CRUSH-254.
