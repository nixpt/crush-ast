#include <stdio.h>

int next(int x) { return x + 1; }

int main() {
    int a, b, c;
    a = b = c = 4;
    printf("%d %d %d\n", a, b, c);
    a = b += 3;
    printf("%d %d\n", a, b);
    if ((a = next(a)) > 7) printf("then %d\n", a);
    int n = 0, line = 3;
    while ((line = line - 1) > 0) n = n + line;
    printf("%d %d\n", n, line);
    int d = (c = 9) * 2;
    printf("%d %d %d\n", c, d, (a = 5));
    int i, j;
    for (i = j = 0; i < 3; i = i + 1) j = i;
    printf("%d %d\n", i, j);
    (a = 6);
    printf("%d\n", a);
    return 0;
}
