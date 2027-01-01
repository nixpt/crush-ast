// An instance is truthy whatever its fields are; so is a class.
class Empty {}
class Box {
  constructor(v) {
    this.v = v;
  }
}
const e = new Empty();
const b = new Box(0);
console.log(e ? 1 : 2, b ? 1 : 2, b.v ? 1 : 2, !e, !b, !b.v);
if (e) console.log("instance");
if (!b.v) console.log("no value");
let left = new Box(2);
while (left.v) left.v = left.v - 1;
console.log(left.v);
