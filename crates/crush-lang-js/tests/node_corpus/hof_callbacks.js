// Callbacks that capture, are named, are passed on, nest, return early, throw,
// or change the array while it is walked (CRUSH-zorro-20).
function twice(x) { return x * 2; }
function apply(xs, f) { return xs.map(f); }
const plus = (x, i) => x + i;
console.log([1, 2].map(twice), apply([1, 2], twice), apply([5, 5, 5], plus));
let total = 0;
const seen = [];
[1, 2, 3].forEach(x => { total += x; seen.push(x); });
console.log(total, seen);
const grid = [[1, 2], [3, 4]];
console.log(grid.map(row => row.map(x => x * 10)));
let n = 0;
grid.forEach(row => row.forEach(x => { n += x; }));
console.log(n);
function firstBig(xs) {
  xs.forEach(x => { if (x > 1) return; n = 100 + x; });
  return n;
}
console.log(firstBig([1, 2, 3]));
try {
  [1, 2, 3].forEach(x => { if (x === 2) throw 'stop at ' + x; });
} catch (e) {
  console.log(e);
}
const grow = [1, 2, 3];
let visits = 0;
grow.forEach(x => { visits++; grow.push(x); });
console.log(visits, grow.length);
const users = [{ name: 'Bo', age: 30 }, { name: 'Al', age: 25 }];
console.log(users.map(u => u.name), users.find(u => u.age < 30).name, users.reduce((s, u) => s + u.age, 0));
const adders = [1, 2, 3].map(k => x => x + k);
const add3 = adders[2];
console.log(add3(10));
function once() { total++; return [1, 2]; }
total = 0;
console.log(once().map(x => x + 1), total);
