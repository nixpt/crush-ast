export class Vec { constructor(x, y) { this.x = x; this.y = y; } len2() { return this.x * this.x + this.y * this.y; } }
export function add(a, b) { return new Vec(a.x + b.x, a.y + b.y); }
export const ORIGIN = new Vec(0, 0);
export let made = 0;
export function make(x) { made++; return new Vec(x, x); }
