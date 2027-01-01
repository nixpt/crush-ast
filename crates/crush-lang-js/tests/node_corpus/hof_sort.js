// `sort(cmp)`: stable, in place, returns the array (CRUSH-zorro-20). The
// comparator trace is node's too: same pairs, same order, below 64 elements.
const a = [10, 9, 1, 2];
const same = a.sort((x, y) => x - y);
console.log(a, same === a, a.sort((x, y) => y - x));
console.log(['b', 'a', 'c'].sort((x, y) => (x < y ? -1 : 1)));
const people = [
  { n: 'a', k: 2 }, { n: 'b', k: 1 }, { n: 'c', k: 2 }, { n: 'd', k: 1 }, { n: 'e', k: 2 },
];
console.log(people.sort((x, y) => x.k - y.k).map(p => p.n + p.k));
console.log([3, 1, 2].sort((x, y) => x > y), [3, 1, 2].sort(() => 0), [2, 1].sort(() => null));
console.log([1, 2, 3, 4].sort(() => -1), [], [5].sort((x, y) => x - y));
let trace = '';
[5, 2, 8, 1, 9, 3].sort((x, y) => { trace += x + ',' + y + ' '; return x - y; });
console.log(trace);
trace = '';
[1, 2, 3, 0, 5].sort((x, y) => { trace += x + ',' + y + ' '; return x - y; });
console.log(trace);
const big = [];
let seed = 7;
for (let i = 0; i < 300; i++) {
  seed = (seed * 31 + 11) % 1009;
  big.push({ v: seed % 40, i: i });
}
big.sort((x, y) => x.v - y.v);
let ok = true;
for (let i = 1; i < big.length; i++) {
  const p = big[i - 1], q = big[i];
  if (p.v > q.v || (p.v === q.v && p.i > q.i)) ok = false;
}
console.log(ok, big[0].v, big[299].v, big.length);
