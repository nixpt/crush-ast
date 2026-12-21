#include <stdio.h>
int main() { int t = 0; for (int i = 0; i < 3; i++) { switch (i) { case 0: if (t == 0) break; t += 5; break; default: t += 1; } t += 1000; } printf("%d\n", t); return 0; }
