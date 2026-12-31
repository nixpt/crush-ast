// `catch {}` without a parameter binds nothing.
let err = 1;
try {
  throw 2;
} catch {}
console.log(err);
try {
  throw 3;
} catch {
  console.log("caught", err);
  err = err + 1;
}
console.log(err);

function f(err) {
  try {
    throw "inner";
  } catch {
    return err;
  }
}
console.log(f("param"));

// Nested, in a loop, and beside a catch that does bind.
for (let i = 0; i < 2; i++) {
  try {
    try {
      throw i;
    } catch {
      console.log("in", i, err);
      throw i + 10;
    }
  } catch (e) {
    console.log("out", e, err);
  }
}
