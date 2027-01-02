export default class GameObject {
  constructor(name) {
    this.name = name;
    this.x = 0;
  }
  static KIND = 'object';
  update(dt) { this.x = this.x + dt; return this.x; }
  label() { return this.name + '@' + this.x; }
}
export function tag(id) { return '#' + id; }
