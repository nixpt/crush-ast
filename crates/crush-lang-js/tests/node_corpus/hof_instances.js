// Class instances stay themselves through the callback methods and array writes.
class Item {
  constructor(name, price) {
    this.name = name;
    this.price = price;
  }
}
const pear = new Item('pear', 3);
const fig = new Item('fig', 1);
const kiwi = new Item('kiwi', 2);
const items = [pear, fig, kiwi];
items.sort((a, b) => a.price - b.price);
pear.price = 9;
console.log(items[2] === pear, items[2].price);
console.log(items.map((x) => x.name + ':' + x.price));
const cheap = items.find((x) => x.price === 1);
const kept = items.filter((x) => x.price > 1);
console.log(cheap === fig, kept[1] === pear, items.map((x) => x)[0] === fig);
const box = [0];
box[0] = fig;
box.push(fig);
fig.price = 4;
console.log(box[0] === fig, box[1] === fig, box[0].price, box[1].price);
