import GameObject from './GameObject.js';
export class Player extends GameObject {
  constructor(name, speed) { super(name); this.speed = speed; }
  update(dt) { return super.update(dt * this.speed); }
}
