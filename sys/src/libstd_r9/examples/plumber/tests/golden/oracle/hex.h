/* hex in, hex out: the oracle's lines are hex so any byte survives. */
static void
phex(char *s, int n)
{
	int i;
	if(s == nil)
		return;
	if(n < 0)
		n = strlen(s);
	for(i=0; i<n; i++)
		print("%02x", (uchar)s[i]);
}

static int
unhex(char *s, char *out)
{
	int n = 0, v;
	while(s[0] && s[1] && s[0] != ' ' && s[0] != '\n'){
		v = 0;
		for(int k=0; k<2; k++){
			char c = s[k];
			v <<= 4;
			if(c >= '0' && c <= '9') v |= c-'0';
			else if(c >= 'a' && c <= 'f') v |= c-'a'+10;
		}
		out[n++] = v;
		s += 2;
	}
	out[n] = 0;
	return n;
}

/* the next line of fd 'f' into buf, without its newline; -1 at the end */
static int
readline(int f, char *buf, int max)
{
	int n = 0; char c;
	while(n < max-1){
		if(read(f, &c, 1) != 1){
			if(n == 0)
				return -1;
			break;
		}
		if(c == '\n')
			break;
		buf[n++] = c;
	}
	buf[n] = 0;
	return n;
}
