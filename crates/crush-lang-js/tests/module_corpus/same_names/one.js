const secret = 'one';
function helper(x) { return 'one:' + x; }
export class Node { constructor() { this.tag = helper('n'); } name() { return 'Node one'; } }
export function read() { return secret + helper(1); }
export function main() { return 'one main'; }
