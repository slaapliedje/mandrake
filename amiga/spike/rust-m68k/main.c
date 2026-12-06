#include <stdio.h>
int mul_fixed(int,int); float fsum(const float*,unsigned); int idiv(int,int); double dmul(double,double);
int main(void){ float a[3]={1.5f,2.25f,3.0f};
 printf("mul_fixed=%d idiv=%d fsum=%d dmul=%d\n", mul_fixed(3<<16,5<<16)>>16, idiv(100,7), (int)(fsum(a,3)*100), (int)dmul(6.0,7.0)); return 0; }
