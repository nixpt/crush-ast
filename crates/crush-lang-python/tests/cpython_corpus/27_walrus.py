# `x := v` stores `v` in `x` and has its value.
x = 1
y = 2
print((y := x), x, y)
if (n := 5) > 3:
    print("n", n)
items = [1, 2, 3]
while (size := len(items)) > 1:
    items.pop()
    print("size", size)
print(size)


def pick(a):
    return (b := a + 1) * b


print(pick(3))
print([(d := v * 2) + d for v in [1, 2]])
