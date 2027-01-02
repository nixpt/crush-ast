class Point {
  constructor(x) {
    this.x = x;
  }
  bump() {
    this.x = this.x + 1;
    return this.x;
  }
}
const p = new Point(1);
const q = new Point(1);
// Instances compare by identity.
console.log([q, p].indexOf(p), [p].includes(q), [p, q, p].lastIndexOf(p), [q].indexOf(p));
// A stored instance is the object itself: it keeps its methods and its state.
const a = [0];
a.unshift(p);
a.splice(1, 1, p, q);
const b = [1, 2].fill(p, 1);
const c = [].concat(p, [q]);
a[0].bump();
b[1].bump();
c[0].bump();
console.log(p.x, a[1].bump(), a[2].bump(), q.x, a[0] === p, b[1] === p, c[1] === q);
console.log(a.includes(p), b.indexOf(p), c.indexOf(q), a.pop() === q, a.shift() === p);
