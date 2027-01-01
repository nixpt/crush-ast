// Functions and closures as conditions.
const f = () => 0;
console.log(f ? "function" : "nothing", !f, f() ? 1 : 2);
const pick = (v) => (v ? "yes" : "no");
console.log(pick([]), pick({}), pick(f), pick(""), pick(0), pick(null));
const not = (v) => !v;
console.log(not([]), not({}), not(f), not(""));
