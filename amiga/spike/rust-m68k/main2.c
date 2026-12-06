#include <stdio.h>
void floats_out(int*);
int main(void){ int o[2]; floats_out(o); printf("fsum*100=%d (want 675) dmul=%d (want 43)\n", o[0], o[1]); return 0; }
