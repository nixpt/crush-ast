import { Node as Other, read as readOne } from './one.js';
const secret = 'two';
function helper(x) { return 'two:' + x; }
export class Node { constructor() { this.tag = helper('n'); this.other = new Other(); } name() { return 'Node two'; } }
export function read(secretish) { const Other = 5; return secret + helper(Other) + readOne() + secretish; }
