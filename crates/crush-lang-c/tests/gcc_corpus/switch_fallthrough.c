#include <stdio.h>
int main() { int x = 0; switch (1) { case 1: x += 1; case 2: x += 10; break; default: x += 100; } printf("%d\n", x); return 0; }
