// Conditions use JS truthiness: arrays and objects are truthy, even empty ones.
console.log([] ? 1 : 2, {} ? 1 : 2, [0] ? 1 : 2, { a: 0 } ? 1 : 2);
if ({}) console.log("object");
else console.log("no object");
if ([]) console.log("array");
else console.log("no array");
console.log(![], !{}, !![], !!{}, !"", !0, !null, !"0", !-0, !0.5);

const xs = [];
const o = {};
function show(label, v) {
  const kind = v ? "truthy" : "falsy";
  let r = "";
  if (v) r = "if";
  else r = "else";
  console.log(label, kind, r, !v, !!v);
}
show("[]", xs);
show("{}", o);
show("''", "");
show("'0'", "0");
show("' '", " ");
show("'false'", "false");
show("0", 0);
show("-0", -0);
show("0.0", 1 - 1);
show("0.5", 0.5);
show("-1", -1);
show("null", null);
show("true", true);
show("false", false);

// Loops.
let queue = [];
let n = 0;
while (queue) {
  n++;
  if (n === 3) queue = null;
}
console.log(n);
let rest = {};
do {
  n++;
  if (n > 5) rest = 0;
} while (rest);
console.log(n);
for (let q = [], i = 0; q; i++) {
  if (i === 2) q = "";
  n = i;
}
console.log(n);
let word = "abc";
let left = 3;
while (left) left--;
console.log(left, word ? word.length : 0);

// && || with conditions around them.
if (xs && o) console.log("both");
if (xs && 0) console.log("wrong");
else console.log("not both");
if (null || xs) console.log("either");
if (!xs || !o) console.log("wrong");
console.log((xs || 1) === xs, (xs && o) === o, xs && 1 < 2 ? "y" : "n");
console.log(1 < 2 && 2 < 3 ? "in" : "out", !(1 > 2) || xs ? "in" : "out");
console.log(xs ? (o ? "oo" : "ox") : "x");
switch (!xs) {
  case false:
    console.log("case false");
    break;
  default:
    console.log("default");
}
