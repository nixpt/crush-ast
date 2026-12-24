export let lines = [];
export function log(x) { lines.push(x); return lines.length; }
console.log('log.js runs');
