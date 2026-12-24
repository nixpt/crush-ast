// CRUSH-686: `new`, `extends` and static calls of an imported class.
import { A, Base as Parent } from './a.js';
export function f() { return new A().v; }
class B extends A {
  constructor(v) { super(v); this.w = v + 1; }
  sum() { return this.twice() + this.w; }
}
class C extends Parent {
  kind() { return 'child of ' + super.kind(); }
}
const b = new B(4);
console.log(f(), new A(7).twice(), b.v, b.w, b.sum());
const c = new C('c');
console.log(c.hello(), c.kind());
console.log(A.of(9).v);
import Shape from './defaults.js';
class Square extends Shape {
  constructor() { super(4); }
  describe() { return 'square, ' + super.describe(); }
}
console.log(new Square().describe(), new Shape(3).describe());
