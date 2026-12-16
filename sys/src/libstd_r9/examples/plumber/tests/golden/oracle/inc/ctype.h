#define isalpha(c) ((((unsigned char)(c))>='a'&&((unsigned char)(c))<='z')||(((unsigned char)(c))>='A'&&((unsigned char)(c))<='Z'))
#define isdigit(c) (((unsigned char)(c))>='0'&&((unsigned char)(c))<='9')
#define isalnum(c) (isalpha(c)||isdigit(c))
