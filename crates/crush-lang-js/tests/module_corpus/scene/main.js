// A small engine: classes over four files, re-exported from one (CRUSH-686).
import { Scene, Player, GameObject } from './core/exports.js';
const scene = new Scene(1);
for (let i = 0; i < 3; i++) scene.step(0.5);
console.log(scene.report());
console.log(new Player('p2', 1).label(), new GameObject('g').label());
console.log(new Scene(2).report(), GameObject.KIND);
