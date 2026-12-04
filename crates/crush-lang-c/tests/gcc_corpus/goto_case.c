#include <stdio.h>
int main() { int x = 0; switch (1) { case 1: goto done; x = 5; default: x = 9; } done: printf("%d\n", x); return 0; }
