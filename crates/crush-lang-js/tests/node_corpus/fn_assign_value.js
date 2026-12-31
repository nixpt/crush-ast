// Assignments as arrow bodies and in closures.
let y = 1;
const set = (v) => (y = v);
console.log(set(3), y);
const o = { n: 0 };
const put = (v) => (o.n = v);
console.log(put(9), o.n);
const bare = (v) => o.n = v + 1;
console.log(bare(9), o.n);
function counter() {
  let n = 0;
  return () => (n = n + 1);
}
const inc = counter();
console.log(inc(), inc(), inc());
function slots() {
  const st = { n: 0 };
  return () => (st.n += 2);
}
const add = slots();
console.log(add(), add());
function depth(k) {
  const h = {};
  return (h.v = k > 0 ? depth(k - 1) + 1 : 0);
}
console.log(depth(5));
