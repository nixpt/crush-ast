#include <stdio.h>

int first(int x) {
    switch (x) {
    default: return 0;
    case 1: return 10;
    case 2: return 20;
    }
}

int middle(int x) {
    switch (x) {
    case 1: return 10;
    default: return 0;
    case 2: return 20;
    }
}

int grouped(int x) {
    int r = 0;
    switch (x) {
    case 1:
    case 2: r = 12; break;
    case 3:
    default: r = 99; break;
    case 4: r = 4; break;
    }
    return r;
}

int default_label_first(int x) {
    switch (x) {
    case 1: return 1;
    default:
    case 3: return 33;
    }
}

int main() {
    printf("%d %d %d\n", default_label_first(1), default_label_first(3), default_label_first(8));
    printf("%d %d %d\n", first(1), first(2), first(3));
    printf("%d %d %d\n", middle(1), middle(2), middle(3));
    printf("%d %d %d %d %d\n", grouped(1), grouped(2), grouped(3), grouped(4), grouped(5));

    /* `continue` belongs to the loop, `break` to the switch */
    int s = 0;
    for (int i = 0; i < 5; i++) {
        switch (i) {
        default: s += 100; break;
        case 1: continue;
        case 3: s += 1; break;
        }
        s += 10;
    }
    printf("%d\n", s);

    /* the value is computed once */
    int i = 1;
    switch (i++) {
    case 5: printf("five"); break;
    case 2: printf("two"); break;
    default: printf("default"); break;
    }
    printf(" %d\n", i);
    return 0;
}
