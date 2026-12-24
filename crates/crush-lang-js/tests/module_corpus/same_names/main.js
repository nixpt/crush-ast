// Two files may each declare a class, function or variable of one name, and an
// importer may give them others (CRUSH-686).
import { Node, read, main as run } from './one.js';
import { Node as Node2, read as read2 } from './two.js';
const secret = 'main';
function helper() { return 'main helper'; }
const a = new Node(), b = new Node2();
console.log(a.tag, a.name(), b.tag, b.name(), b.other.tag, b.other.name());
console.log(read(), read2('!'), secret, helper(), run());
function shadow(read) { const Node = 3; return read + Node + read2('?'); }
console.log(shadow(1));
