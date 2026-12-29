#include <stdio.h>

int main() {
    printf("%d %d %d\n", 010, 0755, 0);
    printf("%d %d %d\n", 0x1F, 0Xff, 0x0);
    long big = 5L;
    printf("%ld %ld\n", big, 0x10L);
    printf("%d\n", 10 + 010);
    printf("%d %d\n", -010, -0x10);
    int a[010];
    a[7] = 1;
    printf("%d\n", a[7]);
    return 0;
}
