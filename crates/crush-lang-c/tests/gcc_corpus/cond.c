#include <stdio.h>

int zero() { return 0; }
int two() { return 2; }
int say(int v) { printf("say %d\n", v); return v; }

int main() {
    int i = 1;
    if (i < 3) { printf("lt\n"); }
    if (i) { printf("int true\n"); }
    if (i - 1) { printf("bad\n"); } else { printf("int false\n"); }
    if (!i) { printf("bad\n"); } else { printf("not\n"); }
    if (!zero()) { printf("not call\n"); }
    if (two()) { printf("call\n"); }
    if (i < 3 && two()) { printf("and\n"); }
    if (i > 3 || !zero()) { printf("or\n"); }
    if ((i < 3) && (i > 0 || i == 9)) { printf("nested\n"); }
    if (i && say(0)) { printf("bad\n"); }
    if (i || say(1)) { printf("short\n"); }

    for (int k = 0; k < 3; k++) { printf("."); }
    printf("\n");
    for (int k = 3; k; k--) { printf("%d", k); }
    printf("\n");
    int n = 3;
    while (n) { n = n - 1; }
    while (n < 2) { n++; }
    printf("%d\n", n);
    do { n--; } while (n);
    printf("%d\n", n);
    do { n++; } while (n < 4 && !(n == 3));
    printf("%d\n", n);

    int t = n ? 10 : 20;
    int u = (n > 1) ? 30 : 40;
    int v = !n ? 50 : 60;
    printf("%d %d %d\n", t, u, v);

    int a = (n > 1) && (n < 9);
    int b = !(n > 1) || zero();
    int c = (n > 1) + (n > 2);
    int d = !!two();
    int e = two() && two();
    printf("%d %d %d %d %d\n", a, b, c, d, e);
    return 0;
}
