// Imported files run first, once each, in import order (CRUSH-686).
console.log('main.js runs');
import './a.js';
import { lines, log } from './log.js';
import './side.js';
log('main');
console.log(lines);
