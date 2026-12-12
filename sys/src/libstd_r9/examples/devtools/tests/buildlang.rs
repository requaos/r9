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
    assert!(h.contains("#define NUMBER 257"), "{h}");
    let rs = std::fs::read_to_string(dir.join("y.tab.rs")).unwrap();
    assert!(rs.contains("YYACTION"));
    let report = std::fs::read_to_string(dir.join("y.output")).unwrap();
    assert!(report.contains("state 0"));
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
