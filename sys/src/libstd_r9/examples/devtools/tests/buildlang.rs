mod common;

use common::TempDir;
use devtools::build::lexgen::LexSpec;
use devtools::build::yacc::{Action, Grammar, Sym};

const GRAMMAR: &str = r#"
%{
#include <stdio.h>
%}
%start list
%token NUMBER
%left '+' '-'
%left '*' '/'
%%
list: /* empty */
    | list expr '\n'
    ;
expr: expr '+' expr { $$ = $1 + $3; }
    | expr '-' expr { $$ = $1 - $3; }
    | expr '*' expr { $$ = $1 * $3; }
    | expr '/' expr { $$ = $1 / $3; }
    | '(' expr ')' { $$ = $2; }
    | NUMBER { $$ = $1; }
    ;
%%
"#;

#[test]
fn yacc_builds_conflict_free_lalr_tables_for_arithmetic() {
    let grammar = Grammar::parse(GRAMMAR).unwrap();
    let tables = grammar.tables().unwrap();
    assert!(tables.conflicts.is_empty(), "{:?}", tables.conflicts);
    assert!(tables.action.len() > 5);
    assert!(tables.terminals.iter().any(|t| t == "NUMBER"));
    assert!(tables.terminals.iter().any(|t| t == "'+'"));
    let number = tables.token("NUMBER").unwrap();
    let plus = tables.token("'+'").unwrap();
    let times = tables.token("'*'").unwrap();
    let newline = tables.token("'\\n'").unwrap_or_else(|| tables.token("'\n'").unwrap());
    let input = vec![number, plus, number, times, number, newline];
    let result = tables.parse(&input);
    assert!(result.accepted, "{result:?}");
    assert!(!result.reductions.is_empty());
    // Precedence makes `1 + 2 * 3` reduce multiplication first.
    let star_production = tables
        .productions
        .iter()
        .position(|p| {
            p.rhs.len() == 3 && p.rhs.get(1).is_some_and(|s| format!("{s:?}").contains("Term"))
        })
        .unwrap_or(0);
    let _ = star_production;
    assert!(tables.action.iter().flatten().any(|a| matches!(a, Action::Shift(_))));
}

#[test]
fn yacc_honors_precedence_in_the_reduction_order() {
    let grammar = Grammar::parse(GRAMMAR).unwrap();
    let tables = grammar.tables().unwrap();
    let expr = tables.nonterminals.iter().position(|n| n == "expr").unwrap();
    let production = |op: &str| {
        tables.productions.iter().position(|p| {
            p.lhs == expr
                && p.rhs.len() == 3
                && matches!(p.rhs[1], Sym::Term(t) if tables.terminals[t] == op)
        })
    };
    let star = production("'*'").unwrap();
    let plus = production("'+'").unwrap();
    let number = tables.token("NUMBER").unwrap();
    let plus_token = tables.token("'+'").unwrap();
    let star_token = tables.token("'*'").unwrap();
    let newline = tables.token("'\\n'").unwrap_or_else(|| tables.token("'\n'").unwrap());
    let result = tables.parse(&[number, plus_token, number, star_token, number, newline]);
    assert!(result.accepted);
    let star_at = result.reductions.iter().position(|p| *p == star).unwrap();
    let plus_at = result.reductions.iter().position(|p| *p == plus).unwrap();
    assert!(star_at < plus_at, "{:?}", result.reductions);
}

#[test]
fn yacc_writes_c_header_rust_and_output() {
    let dir = TempDir::new("yacc");
    let grammar = dir.write("calc.y", GRAMMAR.as_bytes());
    let output = dir.join("y.tab.c");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = devtools::run_with(
        "yacc",
        &[
            "-dvR".to_string(),
            "-o".to_string(),
            output.to_string_lossy().into_owned(),
            grammar.to_string_lossy().into_owned(),
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    let c = std::fs::read_to_string(&output).unwrap();
    assert!(c.contains("yyaction"));
    assert!(c.contains("YYSTYPE"));
    let h = std::fs::read_to_string(dir.join("y.tab.h")).unwrap();
    assert!(h.contains("#define\tNUMBER\t257"), "{h}");
    let rs = std::fs::read_to_string(dir.join("y.tab.rs")).unwrap();
    assert!(rs.contains("YYACTION"));
    let report = std::fs::read_to_string(dir.join("y.output")).unwrap();
    assert!(report.contains("state 0"));
}

const UNION_GRAMMAR: &str = r#"
%{
#include <stdio.h>
int yylex(void);
void yyerror(char*);
%}
%union {
	int num;
	char *str;
}
%token <num> NUM
%token <str> NAME
%type <num> expr
%left '+'
%%
list: /* empty */
	| list line
	;
line: expr '\n'	{ printf("=%d\n", $1); }
	| error '\n'	{ yyerrok; printf("recovered\n"); }
	;
expr: NUM
	| NAME	{ $$ = $1[0] == '"' ? 0 : 1; /* "$1" stays */ }
	| expr '+' { $<num>$ = $1 * 10; } expr	{ $$ = $<num>3 / 10 + $4; }
	;
%%
"#;

#[test]
fn yacc_union_actions_take_typed_stack_slots() {
    let grammar = Grammar::parse(UNION_GRAMMAR).unwrap();
    let codes: Vec<&str> =
        grammar.productions.iter().filter_map(|p| p.code.as_deref()).map(str::trim).collect();
    assert_eq!(
        codes,
        vec![
            r#"printf("=%d\n", yyvsp[sp-1].num);"#,
            r#"yyerrok; printf("recovered\n");"#,
            r#"yyval.num = yyvsp[sp].str[0] == '"' ? 0 : 1; /* "$1" stays */"#,
            "yyval.num = yyvsp[sp-1].num * 10;",
            "yyval.num = yyvsp[sp-1].num / 10 + yyvsp[sp].num;",
        ]
    );
    // The mid-rule action became an empty rule for a fresh nonterminal.
    assert!(grammar.nonterminals.iter().any(|n| n == "$$1"));
}

#[test]
fn yacc_union_requires_types_like_harvey() {
    let untyped = "%union { int i; }\n%token <i> N\n%%\ns: x { $$ = $1; } ;\nx: N ;\n";
    let error = Grammar::parse(untyped).unwrap_err();
    assert!(error.contains("must specify type"), "{error}");
    let clash = "%union { int i; char *s; }\n%token <s> S\n%type <i> e\n%%\ne: S ;\n";
    let error = Grammar::parse(clash).unwrap_err();
    assert!(error.contains("type clash"), "{error}");
    let beyond = "%%\ns: 'a' { x = $2; } ;\n";
    assert!(Grammar::parse(beyond).unwrap_err().contains("Illegal use of $2"));
}

#[test]
fn yacc_error_token_recovers_after_three_shifts() {
    let grammar = Grammar::parse(UNION_GRAMMAR).unwrap();
    let tables = grammar.tables().unwrap();
    assert!(tables.conflicts.is_empty(), "{:?}", tables.conflicts);
    let num = tables.token("NUM").unwrap();
    let plus = tables.token("'+'").unwrap();
    let nl = tables.token("'\\n'").unwrap();
    let input = [num, plus, num, nl, num, plus, plus, nl, num, nl];
    let result = tables.parse(&input);
    assert!(result.accepted, "{result:?}");
    assert_eq!(result.errors, 1);
    assert_eq!(result.error_at, Some(6));
    assert_eq!(result.discarded, vec![plus]);
    let line_error = tables
        .productions
        .iter()
        .position(
            |p| matches!(p.rhs.first(), Some(Sym::Term(t)) if tables.terminals[*t] == "error"),
        )
        .unwrap();
    assert!(result.reductions.contains(&line_error));
    // Without an `error` rule the same input is rejected.
    let plain = Grammar::parse(GRAMMAR).unwrap().tables().unwrap();
    let number = plain.token("NUMBER").unwrap();
    let plus = plain.token("'+'").unwrap();
    let result = plain.parse(&[number, plus, plus]);
    assert!(!result.accepted);
    assert_eq!(result.errors, 1);
}

fn run_tool(tool: &str, args: &[&str]) -> (i32, String, String) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let code = devtools::run_with(tool, &args, &mut out, &mut err);
    (code, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&err).into_owned())
}

fn yacc(_dir: &TempDir, args: &[&str]) -> (i32, String) {
    let (code, _, err) = run_tool("yacc", args);
    (code, err)
}

#[test]
fn yacc_writes_only_what_its_flags_ask_for() {
    let dir = TempDir::new("yacc-flags");
    let grammar = dir.write("g.y", UNION_GRAMMAR.as_bytes());
    let g = grammar.to_string_lossy().into_owned();
    let out = dir.join("plain.tab.c").to_string_lossy().into_owned();
    let (code, err) = yacc(&dir, &["-o", &out, &g]);
    assert_eq!(code, 0, "{err}");
    assert!(dir.join("plain.tab.c").exists());
    assert!(!dir.join("plain.tab.h").exists());
    assert!(!dir.join("plain.tab.rs").exists());
    assert!(!dir.join("y.output").exists());
    let c = std::fs::read_to_string(dir.join("plain.tab.c")).unwrap();
    assert!(!c.contains("#include <stdio.h>\n#include <stdlib.h>"), "no forced stdio");
    assert!(c.contains("#define\tyyclearin\tyychar = -1"));
    assert!(c.contains("#define\tyyerrok\t\tyyerrflag = 0"));
    assert!(c.contains("int\tyyerrflag = 0;"));
    assert!(c.contains("typedef union {"));

    let out = dir.join("x.tab.c").to_string_lossy().into_owned();
    let (code, err) = yacc(&dir, &["-d", "-v", "-D2", "-S", "-s", "x", "-o", &out, &g]);
    assert_eq!(code, 0, "{err}");
    let h = std::fs::read_to_string(dir.join("x.tab.h")).unwrap();
    assert!(h.contains("extern\tYYSTYPE\tyylval;"), "{h}");
    assert!(h.contains("#define\tNUM\t257"), "{h}");
    assert!(dir.join("x.output").exists());
    let c = std::fs::read_to_string(dir.join("x.tab.c")).unwrap();
    assert!(c.contains("#define\tyydebug\t2"));

    let (code, err) = yacc(&dir, &["-q", &g]);
    assert_eq!(code, 2);
    assert!(err.contains("illegal option: q"), "{err}");
}

const DRIVER: &str = r#"
static int toks[] = { NUM, '+', NUM, '\n', NUM, '+', '+', '\n', NUM, '\n', 0 };
static int vals[] = { 1, 0, 2, 0, 1, 0, 0, 0, 3, 0, 0 };
static int pos;
int yylex(void) { yylval.num = vals[pos]; return toks[pos++]; }
void yyerror(char *s) { printf("%s\n", s); }
int main(void) { int r = yyparse(); printf("r=%d nerrs=%d\n", r, yynerrs); return 0; }
"#;

#[test]
fn yacc_union_and_error_grammar_compiles_and_recovers_in_c() {
    let Ok(status) = std::process::Command::new("cc").arg("--version").output() else {
        eprintln!("no host cc; skipping");
        return;
    };
    if !status.status.success() {
        return;
    }
    let dir = TempDir::new("yacc-cc");
    let grammar = dir.write("calc.y", format!("{UNION_GRAMMAR}{DRIVER}").as_bytes());
    let out = dir.join("y.tab.c").to_string_lossy().into_owned();
    let (code, err) = yacc(&dir, &["-o", &out, &grammar.to_string_lossy()]);
    assert_eq!(code, 0, "{err}");
    let exe = dir.join("calc");
    let cc = std::process::Command::new("cc").arg("-o").arg(&exe).arg(&out).output().unwrap();
    assert!(cc.status.success(), "{}", String::from_utf8_lossy(&cc.stderr));
    let run = std::process::Command::new(&exe).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "=3\nsyntax error\nrecovered\n=3\nr=0 nerrs=1\n"
    );
}

const LEXER: &str = r#"
%{
#define NUMBER 257
%}
DIGIT [0-9]
%%
[ \t]+      ;
{DIGIT}+    { return NUMBER; }
"+"         { return '+'; }
"-"         { return '-'; }
"*"         { return '*'; }
"/"         { return '/'; }
"("         { return '('; }
")"         { return ')'; }
\n          { return '\n'; }
%%
"#;

#[test]
fn lex_compiles_definitions_to_a_deterministic_dfa() {
    let spec = LexSpec::parse(LEXER).unwrap();
    let tables = spec.tables().unwrap();
    assert!(tables.states > 2);
    let tokens = tables.scan("12 + 34 * (2)\n");
    let texts: Vec<&str> = tokens.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(texts, vec!["12", "+", "34", "*", "(", "2", ")", "\n"]);
    // Maximal munch: `123` is one NUMBER, not three digits.
    let tokens = tables.scan("123");
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].text, "123");
}

#[test]
fn lex_writes_c_and_rust_scanners() {
    let dir = TempDir::new("lex");
    let spec = dir.write("calc.l", LEXER.as_bytes());
    let output = dir.join("lex.yy.c");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = devtools::run_with(
        "lex",
        &[
            "-R".to_string(),
            "-o".to_string(),
            output.to_string_lossy().into_owned(),
            spec.to_string_lossy().into_owned(),
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    let c = std::fs::read_to_string(&output).unwrap();
    assert!(c.contains("yytrans"));
    assert!(c.contains("yyclass"));
    let rust = std::fs::read_to_string(dir.join("lex.yy.rs")).unwrap();
    assert!(rust.contains("YYTRANS"));
    assert!(rust.contains("YYCLASS"));
}

#[test]
fn lex_dash_t_writes_the_scanner_to_stdout_only() {
    let dir = TempDir::new("lex-t");
    let spec = dir.write("calc.l", LEXER.as_bytes());
    let output = dir.join("lex.yy.c").to_string_lossy().into_owned();
    let (code, out, err) = run_tool("lex", &["-t", "-o", &output, &spec.to_string_lossy()]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("int yylex(void)"), "{out}");
    assert!(out.starts_with("/* generated by devtools lex */\n#include <stdio.h>\n"));
    assert!(!dir.join("lex.yy.c").exists());
    assert!(!dir.join("lex.yy.rs").exists());
}

#[test]
fn lex_writes_no_rust_file_unless_asked() {
    let dir = TempDir::new("lex-norust");
    let spec = dir.write("calc.l", LEXER.as_bytes());
    let output = dir.join("lex.yy.c").to_string_lossy().into_owned();
    let (code, _, err) = run_tool("lex", &["-o", &output, &spec.to_string_lossy()]);
    assert_eq!(code, 0, "{err}");
    assert!(dir.join("lex.yy.c").exists());
    assert!(!dir.join("lex.yy.rs").exists());
}

#[test]
fn lex_dash_9_emits_plan9_headers_and_fd_input() {
    let dir = TempDir::new("lex-9");
    let spec = dir.write("calc.l", LEXER.as_bytes());
    let (code, out, err) = run_tool("lex", &["-9t", &spec.to_string_lossy()]);
    assert_eq!(code, 0, "{err}");
    let headers = "#include <u.h>\n#include <libc.h>\n#include <stdio.h>\n";
    assert!(out.contains(headers), "{out}");
    assert!(out.find(headers).unwrap() < out.find("#define NUMBER").unwrap());
    assert!(out.contains("int infd, outfd;"));
    assert!(out.contains("read(infd, &c, 1)"));
    assert!(out.contains("sysfatal(\"output: %r\")"));
    let (code, _, err) = run_tool("lex", &["-tq", &spec.to_string_lossy()]);
    assert_eq!(code, 0);
    assert!(err.contains("Unknown option q"), "{err}");
}

#[test]
fn lex_scanner_compiles_and_scans_in_c() {
    let Ok(probe) = std::process::Command::new("cc").arg("--version").output() else {
        eprintln!("no host cc; skipping");
        return;
    };
    if !probe.status.success() {
        return;
    }
    let dir = TempDir::new("lex-cc");
    let main = "int main(void){ int t; yyin = stdin; yyout = stdout; while((t = yylex()) != 0) printf(\"%d:%s\\n\", t, yytext); return 0; }\n";
    let spec = dir.write("calc.l", format!("{LEXER}{main}").as_bytes());
    let (code, source, err) = run_tool("lex", &["-t", &spec.to_string_lossy()]);
    assert_eq!(code, 0, "{err}");
    let c = dir.write("lex.yy.c", source.as_bytes());
    let exe = dir.join("scan");
    let cc = std::process::Command::new("cc").arg("-o").arg(&exe).arg(&c).output().unwrap();
    assert!(cc.status.success(), "{}", String::from_utf8_lossy(&cc.stderr));
    let mut child = std::process::Command::new(&exe)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write as _;
    child.stdin.take().unwrap().write_all(b"12 + 3\n").unwrap();
    let run = child.wait_with_output().unwrap();
    assert_eq!(String::from_utf8_lossy(&run.stdout), "257:12\n43:+\n257:3\n10:\n\n");
}
