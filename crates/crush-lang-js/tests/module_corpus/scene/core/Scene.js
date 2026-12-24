import GameObject, { tag } from './GameObject.js';
import { Player } from './Player.js';
export class Scene {
  constructor(id) { this.id = tag(id); this.root = new GameObject('root'); this.player = new Player('p1', 3); }
  step(dt) { this.root.update(dt); this.player.update(dt); }
  report() { return this.id + ': ' + this.root.label() + ' ' + this.player.label(); }
}
