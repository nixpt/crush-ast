// CRUSH-748: `.length` of a string is its UTF-16 code units, so a character
// outside the BMP counts twice.
const samples = ['', 'hello', 'héllo', '日本語', '😀', 'a😀b', '👨‍👩‍👧', '\u{10FFFF}\uFFFF'];
for (const s of samples) console.log(s.length);
const mixed = 'a😀b';
console.log(`${mixed}!`.length, (mixed + mixed).length, mixed?.length);
let total = 0;
for (let i = 0; i < mixed.length; i++) total++;
console.log(total, mixed.length === 4);
const list = ['😀', 'b'];
console.log(list.length, list[0].length);
