#include <stdio.h>

int shade(int n) {
    int total = n;
    for (int n = 0; n < 3; n++) {
        int total = n * 10;
        total += n;
        printf("in %d\n", total);
    }
    return total + n;
}

int main() {
    int x = 1;
    int x__1 = 7;
    {
        int x = 2;
        x++;
        {
            int x = 40;
            x += 2;
            printf("%d\n", x);
        }
        printf("%d\n", x);
    }
    printf("%d %d\n", x, x__1);
    if (x) {
        int x = 5, y = x + 1;
        printf("%d %d\n", x, y);
    }
    {
        x = 9;
    }
    int i = 100;
    for (int i = 0; i < 2; i++) {
        printf("i%d\n", i);
    }
    printf("%d %d\n", x, i);
    int a[2] = {1, 2};
    {
        int a[2] = {3, 4};
        a[0] = 8;
        printf("%d\n", a[0] + a[1]);
    }
    printf("%d\n", a[0] + a[1]);
    printf("%d\n", shade(4));
    return 0;
}
