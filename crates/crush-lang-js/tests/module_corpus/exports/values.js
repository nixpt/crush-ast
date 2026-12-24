export const PI2 = 6.28;
export let count = 0;
export function bump() { count = count + 1; return count; }
export function scale(x, by = 10) { return x * by * PI2; }
export function all(...xs) { return xs.length; }
const hidden = 'h';
export { hidden as shown, hidden };
export var late;
late = 'late';
