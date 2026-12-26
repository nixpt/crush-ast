#include <stdio.h>

double half(double x) { return x / 2; }

double third(int n) { return n; }

int main() {
    double a = 7, b = 2;
    printf("%d %d\n", a / b > 3.4, a / b == 3.5);
    double c;
    c = 9;
    printf("%d\n", c / 2 == 4.5);
    int n = 5;
    double d = n;
    float f = n * 3;
    printf("%d %d\n", d / 2 == 2.5, f / 2 == 7.5);
    printf("%d %d\n", half(3) == 1.5, third(1) / 4 == 0.25);
    double xs[3] = {1, 2, 3};
    xs[1] = 5;
    double ys[2];
    ys[0] = n;
    printf("%d %d %d\n", xs[0] / 2 == 0.5, xs[1] / 2 == 2.5, ys[0] / 2 == 2.5);
    d += 1;
    printf("%d\n", d / 4 == 1.5);
    double p, q;
    p = q = 5;
    printf("%d %d\n", p / 2 == 2.5, q / 2 == 2.5);
    /* ints stay ints */
    int i = 7;
    printf("%d %d\n", i / 2, n / 2);
    return 0;
}
