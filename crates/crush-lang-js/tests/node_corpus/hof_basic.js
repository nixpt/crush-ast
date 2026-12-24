// CRUSH-zorro-20: callback array methods.
const a = [1, 2, 3, 4];
console.log(a.map(x => x * 2), a.filter(x => x % 2), a.reduce((s, x) => s + x, 0));
console.log(a.map((x, i) => x * i), a.map((x, i, all) => x + all.length), a.map(() => 7));
console.log(a.find(x => x > 2), a.findIndex(x => x > 2), a.findIndex(x => x > 9));
console.log(a.some(x => x > 3), a.some(x => x > 4), a.every(x => x > 0), a.every(x => x > 1));
console.log(a.reduce((s, x) => s + x), a.reduceRight((s, x) => s + '-' + x), a.reduceRight((s, x) => s + x, 'r'));
console.log([].map(x => x), [].filter(x => x), [].some(x => x), [].every(x => x), [].reduce((s, x) => s + x, 'init'));
console.log(a.reduce((s, x, i, all) => s + x * i + all.length, 100));
console.log([[1, 2], [3], 4, [[5]]].flatMap(x => x));
console.log(a.map(x => x + 1).filter(x => x > 2).map(x => 'n' + x));
console.log(['a', '', null, 0, 'b'].filter(x => x));
let log = '';
a.forEach(x => { log += x; });
a.forEach((x, i) => { log += '/' + i; });
console.log(log);
