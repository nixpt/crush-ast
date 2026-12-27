# `and` and `or` give back an operand, and stop at the first that decides.
def noisy(v):
    print("eval", v)
    return v


def name_or(a):
    return a or "none"


def outer(a):
    def inner(b):
        return a or b or "end"

    return inner(0)


print(0 or "x", 1 and "y", 0 and 1, "" or [], None or 0)
print(name_or(""), name_or("bob"))
print(noisy(0) or noisy(2) or noisy(3))
print(noisy(1) and noisy(0) and noisy(3))
print(1 and 0 or 5, (0 or 2) and (3 or 4), 0 or (1 and (0 or 6)))
print(outer(0), outer(7))
pick = lambda a, b: a and b or -1
print(pick(1, 2), pick(1, 0), pick(0, 2))
x = 5
print(x > 3 and x < 9, x > 3 and x, not x or x)
if x and "s":
    print("both")
n = 3
while n and x:
    n -= 1
print(n, [v or 9 for v in [0, 1]])
total = 0
for v in [1, 0, 2]:
    total += v or 10
print(total)
