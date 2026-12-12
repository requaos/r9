/*
 * The C smoke program linked against APEX.  It exercises APEX's stdio and
 * therefore the fd table, malloc, the generated pwrite stub and the r9
 * writev seam.
 */
#include <stdio.h>

int main(int argc, char **argv, char **envp)
{
	(void)argc;
	(void)argv;
	(void)envp;
	puts("hello from APEX on r9");
	return 0;
}
