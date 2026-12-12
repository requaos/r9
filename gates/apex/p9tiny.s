// p9tiny.s — the carried 7a's execution evidence (SELF-05).
//
// 7c emits the object directly, so the assembler gets its own input:
// 7a assembles this stub to p9tiny.7 in the writable /n/tmp scratch.
TEXT	p9marker(SB), 1, $-4
	RETURN
