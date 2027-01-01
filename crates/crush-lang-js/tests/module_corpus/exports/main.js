// Every form of export, live bindings included (CRUSH-686).
import inc, { named } from './default_fn.js';
import { PI2, count, bump, scale, all, shown, hidden, late, table, again } from './index.js';
console.log(PI2, scale(1), scale(2, 1), all(1, 2, 3), shown, hidden, late);
console.log(count);
bump();
bump();
console.log(count, inc(1), named(), again(), table.a + table.b);
function reads() { return count + PI2; }
console.log(reads());
const fs = [bump, inc];
const g = fs[1];
console.log(g(41));
