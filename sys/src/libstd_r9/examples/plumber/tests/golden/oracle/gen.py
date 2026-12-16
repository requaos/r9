"""Write the plumber golden test's case files (hex lines)."""
import sys, os

out = sys.argv[1]


def h(b):
    if isinstance(b, str):
        b = b.encode()
    return b.hex()


def msg(src="plumb", dst="", wdir=".", typ="text", attr="", data=b""):
    if isinstance(data, str):
        data = data.encode()
    head = f"{src}\n{dst}\n{wdir}\n{typ}\n{attr}\n{len(data)}\n".encode()
    return head + data


def write(name, lines):
    with open(os.path.join(out, name), "w") as f:
        for l in lines:
            f.write(l + "\n")


mesg = [
    b"plumb\nedit\n/usr/glenda\ntext\naddr=12\n12\n/lib/profile",
    b"s\nd\nw\nt\na='x y' b='it''s' c=k\n3\nabc",
    b"s\nd\nw\nt\n\n10\nabc",
    b"s\nd\nw\nt\n\n2\nabc",
    b"s\nd\nw\n",
    b"s\nd\nw\nt\n\n010\n12345678",
    b"s\nd\nw\nt\n\n0x3\nxyz",
    b"s\nd\nw\nt\n\n-1\n",
    b"s\nd\nw\nt\n\n3\na\0b",
    b"s\0x\nd\nw\nt\n\n0\n",
    b"s\nd\nw\nt\n a=1 junk b=2\n0\n",
    b"\n\n\n\n\n0\n",
    b"s\nd\nw\nt\na=1\tb='p=q'\tc='\t'\n0\n",
    b"s\nd\nw\nt\nv='" + b"y " * 2600 + b"'\n0\n",
    b"s\nd\nw\nt\na='xyz\n0\n",
    "acme\n\n/usr/glenda\ntext\nclick=3\n9\nfoo.c:12é".encode(),
    b"s\nd\nw\nt\n\n 4\nabcd",
    b"s\nd\nw\nt\n\n4x\nabcd",
    b"s\nd\nw\nt\n\n\nabc",
    b"s\nd\nw\nt\n\n0\n\n",
]
write("mesg.cases", [h(m) for m in mesg])

attrs = [
    b"a=1 b=2",
    b"  a=1\tb='2 3' junk c=4",
    b"x='it''s' y='' z=",
    b"=v a=1",
    b"a=b=c d='e f'g h",
    b"q='unterminated value",
    b"k='" + b"z " * 2100 + b"' after=1",
    b"a=1\nb=2",
    b"name\twith=tab",
    "u=é v='ü x'".encode(),
]
write("attr.cases", [h(a) for a in attrs])

word = "[a-zA-Z¡-￿0-9_\\-./@]+"
addrelem = "((#?[0-9]+)|(/[A-Za-z0-9_\\^]+/?)|[.$])"
addr = f":({addrelem}([,;+\\-]{addrelem})*)"
fileaddr = f"([.a-zA-Z¡-￿0-9_/+\\-]*[a-zA-Z¡-￿0-9_/+\\-])({addr})?"
url = "(https?|ftp|file|gopher|mailto|news|nntp|telnet|wais|prospero)://[a-zA-Z0-9_@\\-]+([.:][a-zA-Z0-9_@\\-]+)*/?[a-zA-Z0-9_?.,%#~&/\\-+=]+([:.][a-zA-Z0-9_?,%#~&/\\-+=]+)*\\.(jpe?g|JPE?G|gif|GIF|ps|PS|pdf|PDF|png|PNG)"
regexps = [
    ("a+", "baaab", 0),
    ("ab|abcd", "xabcd", 0),
    ("x*", "abc", 0),
    ("q", "abc", 0),
    ("(a*)*", "aaa", 0),
    ("(a|ab)(c|bcd)(d*)", "abcd", 0),
    ("(a*)(a*)", "aaaa", 0),
    ("(a+)(b+)?", "aab", 0),
    ("^foo", "xfoo", 0),
    ("^foo", "xfoo", 1),
    ("^b", "a\nb", 0),
    ("a$", "ba\nc", 0),
    ("[^a]", "\n", 0),
    ("[^a]+", "xyz\nq", 0),
    ("[a-]", "-", 0),
    ("[-a]", "a", 0),
    ("[^-a]", "\tb", 0),
    ("a\\.b", "a.b axb", 0),
    ("\\n", "an", 0),
    ("[]a]", "]", 0),
    ("[a-c-e]", "d", 0),
    ("[\\]]", "]", 0),
    ("()", "x", 0),
    ("(|a)", "a", 0),
    ("a**", "aaa", 0),
    ("", "abc", 0),
    ("(a", "a", 0),
    ("a)", "a", 0),
    ("*a", "a", 0),
    ("a|*", "a", 0),
    ("[a", "a", 0),
    ("[]", "x", 0),
    ("[z-a]", "m", 0),
    ("(" * 32 + "a" + ")" * 32, "a", 0),
    ("(" * 25 + "a" + ")" * 25, "a", 0),
    ("[a]" * 17, "a" * 17, 0),
    ("[" + "".join(chr(ord('a') + 2 * i) for i in range(13)) + "ABCDEFGHIJKLMNOPQRS]", "Q", 0),
    ("[" + "".join(chr(0x100 + 2 * i) for i in range(32)) + "]", "x", 0),
    ("[¡-￿]+", "xÿé€", 0),
    (".", "€", 0),
    ("..", "\xff\xfe", 0),
    ("a.c", "a\nc abc", 0),
    ("🎉+", "x🎉🎉y", 0),
    (word, "see /sys/lib/plumb/basic:12 now", 0),
    (fileaddr, "basic:12", 0),
    (fileaddr, "basic:/regex/", 0),
    (fileaddr, "basic:#12,$", 0),
    (fileaddr, "/usr/glenda/lib/profile", 0),
    (fileaddr, "x.c:12:3", 0),
    (url, "http://example.com/a/b.png", 0),
    ("[a-zA-Z0-9_+.\\-]+@[a-zA-Z0-9_+.\\-]*", "glenda@bell-labs.com", 0),
    ("([a-zA-Z¡-￿0-9_\\-./]+)\\(([1-8])\\)", "ls(1)", 0),
    ("RFC ?([0-9]+)", "see RFC822", 0),
    ("Local (.*)", "Local echo hi", 0),
    ("(a|b)*c", "ababc", 0),
    ("(ab|a)(bc|c)", "abc", 0),
    ("x(a|ab)(c|bcd)", "xabcd", 0),
    ("(.*)/(.*)", "/a/b/c", 0),
    ("[0-9]+", "ab12cd345", 3),
    ("a?b", "ab", 0),
    ("(a?)+b", "aab", 0),
    ("$", "abc", 0),
    ("^$", "", 0),
    ("^", "abc", 2),
]
write("regexp.cases", [f"{h(p)} {h(t)} {b}" for p, t, b in regexps])

basic = [
    msg(data="basic:12"),
    msg(data="fileaddr"),
    msg(data="./basic"),
    msg(data="basic:/rtf/"),
    msg(data="basic:#12,$"),
    msg(data="basic:12,15"),
    msg(data="http://example.com/a.png"),
    msg(data="glenda@example.com"),
    msg(data="nosuchfile.c:3"),
    msg(data="stdio.h"),
    msg(data="Local echo hi"),
    msg(data="ls(1)"),
    msg(data="see basic:3 here", attr="click=6"),
    msg(data="see basic:3 here", attr="click=0"),
    msg(data="see basic:3 here", attr="click=40"),
    msg(dst="image", data="foo"),
    msg(dst="postscript", data="basic"),
    msg(data="RFC 822"),
    msg(wdir="../../../usr/glenda/lib", data="plumbing"),
    msg(typ="image", data="basic"),
    msg(dst="edit", data="basic"),
    msg(dst="web", data="basic"),
    msg(data="¡nofile"),
    msg(wdir="", data="basic"),
    msg(data="/mail/fs/mbox/12"),
    msg(data="x.rtf"),
]
write("basic.cases", [h(m) for m in basic])

extra = [
    msg(data="inc:abc"),
    msg(attr="kill=1", data="anything"),
    msg(src="tester", wdir="dir", typ="text", data="."),
    msg(src="tester", wdir="dir", typ="text", data="nosuchdir"),
    msg(typ="image", data="dir/note.txt"),
    msg(data="go home"),
    msg(wdir="dir", data="go home"),
    msg(data="xab", attr="click=2"),
    msg(data="xxab", attr="click=1"),
    msg(data="b c", attr="click=0"),
    msg(data="bc"),
    msg(data="a"),
    msg(data="unknownverbtarget"),
    msg(dst="audio", data="zzz"),
]
write("extra.cases", [h(m) for m in extra])

writes = [
    h("type is text\nplumb to a\n\ntype is"),
    h(" text\nplumb to b\n"),
    "-",
    h("type frob x\n\n"),
    h("type is text\nplumb to c\n\n"),
    "-",
    "T",
    h("v=1\nplumb to decl\nplumb to decl2\n\n"),
    h("type is text\nno blank line"),
    h("type is text\nplumb to y"),
    "-",
    h("include ./inc.rules\n\n"),
    h("type is text\n\0plumb to z\n\n"),
    h("type is text\nplumb to send\n\n"),
    "-",
]
write("write.cases", writes)

clidir = os.path.join(out, "../../../plumb/tests/golden")
os.makedirs(clidir, exist_ok=True)
cli = [
    (["-w", "/w", "/lib/profile"], None),
    (["-w/w", "-s", "me", "-dedit", "-t", "text", "a", "b c", "d"], None),
    (["-w", "/w", "-a", "addr=12 note='a b'", "-a", "x=1", "f.c"], None),
    (["-w", "/w", "-k", "image", "pic"], None),
    (["-w", "/w", "-i"], b"body\0bytes"),
    (["-w", "/w", "-i", "-a", "action=showfile filename=/x"], b"text"),
    (["-w", "/w", "-i", "extra"], b""),
    (["-w", "/w"], None),
    (["-w"], None),
    (["-w", "/w", "-d"], None),
    (["-w", "/w", "-z", "--", "-x"], None),
    (["-w", "/w", "-", "x"], None),
    (["-w", "/w", "-p", "/nonexistent/dir/send", "x"], None),
    (["-w", "/w", "-iw/v"], b"in"),
    (["-w", "/w", ""], None),
]
with open(os.path.join(clidir, "cli.cases"), "w") as f:
    for argv, stdin in cli:
        a = b"\0".join(x.encode() for x in argv).hex()
        f.write(f"{a} {'-' if stdin is None else stdin.hex()}\n")
