#include <stdio.h>
int main() { int x = 0; switch (1) { case 1: x = (1, 2); break; default: x = 9; } printf("%d\n", x); return 0; }
