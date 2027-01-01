export class A {
  constructor(v = 1) { this.v = v; }
  twice() { return this.v * 2; }
  static of(v) { return new A(v); }
}
export class Base {
  constructor(name) { this.name = name; }
  hello() { return 'I am ' + this.name; }
  kind() { return 'base'; }
}
