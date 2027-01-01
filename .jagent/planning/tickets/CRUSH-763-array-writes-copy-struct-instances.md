# CRUSH-763 — VM: `a[i] = p` and `a.push(p)` store a copy of a struct

| Field | Value |
|-------|-------|
| **ID** | CRUSH-763 |
| **Priority** | P1 |
| **Status** | Done |
| **Phase** | JS/TS parity spike |
| **Assignee** | rocinante |
| **Dependencies** | none |
| **Estimated effort** | S |
| **Filed by** | rocinante, 2026-12-31, from a review of PR #752 |

## Problem

The two array writes run as capability calls, and `cosm_rt::cap_args` hands a capability a struct (a Record) as a fresh map of its fields. So the array held a plain map, not the struct:

```crush
struct P { x }
fn main() {
    let p = P { x: 1 };
    let a = [0];
    a[0] = p;
    p.x = 5;
    print(a[0].x); // VM: 1. AOT Rust and C: 5, and so is `[p]` on the VM
}
```

A method call on the element failed ("map has no member"), and in JS `a[0] === p` was false. `sort(cmp)` on the boa lowering writes its result back with `a[i] = …`, so sorting an array of class instances replaced every one with a copy.

## Success criteria

- [x] `a[i] = p`, `a.push(p)` and `m[k] = p` keep the instance, on the scheduler and `PortableVm`.
- [x] `sort(cmp)` keeps the instances it sorts.
- [x] A `value(copy)` or `value(move)` struct is still copied when it is stored.
- [x] The VMs agree with the AOT backends for a plain struct.

## Technical approach

- `cap_args` gives `arr_set`, `append` and `push` their arguments through `copy_value`, the rule for an assignment: a reference Kind stays the same instance, a `value(…)` Kind is copied.

## Worth knowing

Crush programs change too, not only JS ones: a struct stored this way now shows later changes to it.

Not fixed here: an array literal `[p]` of a `value(copy)` struct holds `p` itself, not a copy. That was so before.
