// The value of an assignment expression is the assigned value.
let a, b;
a = b = 4;
console.log(a, b);
let c1, c2, c3;
c1 = c2 = c3 = "s";
console.log(c1, c2, c3);

// Properties and elements, whatever the value is.
const o = { n: 1, xs: [1, 2, 3], in: { k: 0 } };
let x = (o.n = 7);
console.log(x, o.n);
x = o.n = [1, 2];
console.log(x, o.n);
x = o.n = { k: 1 };
console.log(x, o.n);
x = o.n = [];
console.log(x);
x = o.n = 0;
console.log(x);
x = o.xs[1] = o.in.k = "deep";
console.log(x, o.xs, o.in);
x = o["n" + 2] = true;
console.log(x, o.n2);

// The target is evaluated once, before the value.
let xs = [10, 20, 30];
let i = 0;
x = xs[i] = i = 2;
console.log(x, xs, i);
i = 0;
x = xs[i++] = 5;
console.log(x, xs, i);
let p = { n: 1 };
const old = p;
x = p.n = (p = { n: 5 }).n;
console.log(x, p, old);

// Compound assignment.
let y = 1;
console.log((y += 5), y, (y *= 2), (y -= 1), (y /= 11));
p.n = 10;
console.log((p.n += 1), p.n, (p.n -= 1), p.n);
xs[0] = xs[1] = xs[2] = 1;
console.log(xs);

// Conditions, returns, arguments, operands.
function half(n) {
  let r;
  return (r = n / 2);
}
console.log(half(8));
let m;
if ((m = half(2))) console.log("yes", m);
if ((m = 0)) console.log("no");
else console.log("else", m);
let left = 3;
function next(k) {
  return k > 0 ? k : null;
}
let t;
while ((t = next(left)) != null) {
  console.log("t", t);
  left = left - 1;
}
let w;
console.log((w = 4) < 5, 1 + (w = 2), `${(w = 8)}`, [(w = 1), w], { k: (w = 3) }.k);
for (let j = 0, k; j < 3; j = k = j + 1) console.log(j);
let q = 0;
true && (q = 5);
console.log(q, false || (q = 6), q ? (q = 0) : 1);
