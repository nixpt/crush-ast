// `import * as ns`: members in every position (CRUSH-686).
import * as S from './lib/shapes.js';
import { add, Vec } from './lib/index.js';
class Vec3 extends S.Vec {
  constructor(x, y, z) { super(x, y); this.z = z; }
  len2() { return super.len2() + this.z * this.z; }
}
const v = S.add(new S.Vec(1, 2), new Vec(3, 4));
const w = new S.Vec(v.x, v.y);
console.log(v.x, v.y, w.len2(), S.ORIGIN.x, new Vec3(1, 2, 3).len2());
S.make(1); S.make(2);
console.log(S.made, add(S.ORIGIN, v).y);
const o = { S: 1 };
console.log(o.S, new S.Vec(5, 0).len2());
