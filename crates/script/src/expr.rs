// SPDX-License-Identifier: GPL-3.0-only
//! The expressions a script may use. An equation computes a value from numbers, `b[n]` (byte `n`
//! of the reply), variables, `+ - * /`, parentheses and unary minus. A condition may also compare
//! (`== != < <= > >=`), combine with `and`, `or` and `not`, and test `last.reply`,
//! `last.negative` and `last.timeout`. There are no functions. Every value is an `f64`, and a
//! condition holds when its value is not zero.

use std::collections::BTreeMap;

use opencardev_present::{EvalProblem, ExpressionProblem};

/// A binary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

/// The outcome of the last step, as a condition names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Last {
    Reply,
    Negative,
    Timeout,
}

/// A parsed expression.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Number(f64),
    Var(String),
    /// `b[n]`: byte `n` of the last step's reply, counted from the service byte.
    Byte(usize),
    Last(Last),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Binary(Op, Box<Expr>, Box<Expr>),
}

/// What the last step did. Every flag is false before the first step.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Outcome {
    pub reply: bool,
    pub negative: bool,
    pub timeout: bool,
}

/// What an expression can read while it runs.
pub struct Env<'a> {
    pub vars: &'a BTreeMap<String, Option<f64>>,
    pub reply: Option<&'a [u8]>,
    pub outcome: Outcome,
}

/// Parses an unsigned integer written in decimal or as `0x` hexadecimal.
pub fn parse_integer(text: &str) -> Option<u64> {
    let text = text.trim();
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

/// Parses an expression. The grammar is the one in the module comment; checks that depend on
/// where an expression is used (an equation may not compare) are made by the caller.
pub fn parse(text: &str) -> Result<Expr, ExpressionProblem> {
    if text.trim().is_empty() {
        return Err(ExpressionProblem::Empty);
    }
    let mut parser = Parser {
        tokens: tokenize(text)?,
        at: 0,
    };
    let expr = parser.or()?;
    match parser.advance() {
        None => Ok(expr),
        Some(token) => Err(ExpressionProblem::Unexpected {
            at: token.text().to_owned(),
        }),
    }
}

/// Checks that an expression is an equation: no comparison, no boolean operator, no `last.*`.
pub fn check_equation(expr: &Expr) -> Result<(), ExpressionProblem> {
    match expr {
        Expr::Number(_) | Expr::Var(_) | Expr::Byte(_) => Ok(()),
        Expr::Neg(inner) => check_equation(inner),
        Expr::Binary(Op::Add | Op::Sub | Op::Mul | Op::Div, left, right) => {
            check_equation(left)?;
            check_equation(right)
        }
        Expr::Last(_) | Expr::Not(_) | Expr::Binary(..) => Err(ExpressionProblem::NotAnEquation),
    }
}

/// Every variable the expression reads, in the order they appear.
pub fn variables(expr: &Expr) -> Vec<String> {
    let mut names = Vec::new();
    collect_variables(expr, &mut names);
    names
}

fn collect_variables(expr: &Expr, names: &mut Vec<String>) {
    match expr {
        Expr::Var(name) => names.push(name.clone()),
        Expr::Neg(inner) | Expr::Not(inner) => collect_variables(inner, names),
        Expr::Binary(_, left, right) => {
            collect_variables(left, names);
            collect_variables(right, names);
        }
        Expr::Number(_) | Expr::Byte(_) | Expr::Last(_) => {}
    }
}

/// Evaluates an expression. A failure is the step's error: the run stops with it.
pub fn eval(expr: &Expr, env: &Env<'_>) -> Result<f64, EvalProblem> {
    Ok(match expr {
        Expr::Number(value) => *value,
        Expr::Var(name) => match env.vars.get(name) {
            Some(Some(value)) => *value,
            _ => return Err(EvalProblem::UnsetVariable { name: name.clone() }),
        },
        Expr::Byte(index) => match env.reply {
            None => return Err(EvalProblem::NoReply { index: *index }),
            Some(reply) => match reply.get(*index) {
                Some(byte) => f64::from(*byte),
                None => {
                    return Err(EvalProblem::IndexPastReply {
                        index: *index,
                        length: reply.len(),
                    });
                }
            },
        },
        Expr::Last(last) => flag(match last {
            Last::Reply => env.outcome.reply,
            Last::Negative => env.outcome.negative,
            Last::Timeout => env.outcome.timeout,
        }),
        Expr::Neg(inner) => -eval(inner, env)?,
        Expr::Not(inner) => flag(!holds(inner, env)?),
        Expr::Binary(op, left, right) => binary(*op, eval(left, env)?, eval(right, env)?)?,
    })
}

/// Evaluates a condition: true when its value is not zero.
pub fn holds(expr: &Expr, env: &Env<'_>) -> Result<bool, EvalProblem> {
    Ok(eval(expr, env)? != 0.0)
}

fn binary(op: Op, left: f64, right: f64) -> Result<f64, EvalProblem> {
    Ok(match op {
        Op::Add => left + right,
        Op::Sub => left - right,
        Op::Mul => left * right,
        Op::Div => {
            if right == 0.0 {
                return Err(EvalProblem::DivideByZero);
            }
            left / right
        }
        Op::Eq => flag(left == right),
        Op::Ne => flag(left != right),
        Op::Lt => flag(left < right),
        Op::Le => flag(left <= right),
        Op::Gt => flag(left > right),
        Op::Ge => flag(left >= right),
        Op::And => flag(left != 0.0 && right != 0.0),
        Op::Or => flag(left != 0.0 || right != 0.0),
    })
}

fn flag(value: bool) -> f64 {
    if value { 1.0 } else { 0.0 }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(String),
    Name(String),
    Symbol(&'static str),
}

impl Token {
    fn text(&self) -> &str {
        match self {
            Self::Number(text) | Self::Name(text) => text,
            Self::Symbol(symbol) => symbol,
        }
    }
}

/// Two-character symbols come before the one-character symbols they start with.
const SYMBOLS: [&str; 14] = [
    "==", "!=", "<=", ">=", "<", ">", "+", "-", "*", "/", "(", ")", "[", "]",
];

fn tokenize(text: &str) -> Result<Vec<Token>, ExpressionProblem> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        if c.is_whitespace() {
            at += 1;
        } else if c.is_ascii_digit() {
            let start = at;
            while at < chars.len() && (chars[at].is_ascii_alphanumeric() || chars[at] == '.') {
                at += 1;
            }
            tokens.push(Token::Number(chars[start..at].iter().collect()));
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = at;
            while at < chars.len()
                && (chars[at].is_ascii_alphanumeric() || chars[at] == '_' || chars[at] == '.')
            {
                at += 1;
            }
            tokens.push(Token::Name(chars[start..at].iter().collect()));
        } else {
            let end = (at + 2).min(chars.len());
            let ahead: String = chars[at..end].iter().collect();
            match SYMBOLS.iter().find(|symbol| ahead.starts_with(**symbol)) {
                Some(&symbol) => {
                    tokens.push(Token::Symbol(symbol));
                    at += symbol.len();
                }
                None => return Err(ExpressionProblem::Unexpected { at: c.to_string() }),
            }
        }
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn advance(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.at).cloned();
        if token.is_some() {
            self.at += 1;
        }
        token
    }

    fn take_symbol(&mut self, symbol: &str) -> bool {
        if matches!(self.peek(), Some(Token::Symbol(found)) if *found == symbol) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn take_name(&mut self, name: &str) -> bool {
        if matches!(self.peek(), Some(Token::Name(found)) if found.as_str() == name) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn or(&mut self) -> Result<Expr, ExpressionProblem> {
        let mut left = self.and()?;
        while self.take_name("or") {
            left = Expr::Binary(Op::Or, Box::new(left), Box::new(self.and()?));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Expr, ExpressionProblem> {
        let mut left = self.not()?;
        while self.take_name("and") {
            left = Expr::Binary(Op::And, Box::new(left), Box::new(self.not()?));
        }
        Ok(left)
    }

    fn not(&mut self) -> Result<Expr, ExpressionProblem> {
        if self.take_name("not") {
            return Ok(Expr::Not(Box::new(self.not()?)));
        }
        self.comparison()
    }

    fn comparison(&mut self) -> Result<Expr, ExpressionProblem> {
        let left = self.sum()?;
        let op = match self.peek() {
            Some(Token::Symbol("==")) => Op::Eq,
            Some(Token::Symbol("!=")) => Op::Ne,
            Some(Token::Symbol("<")) => Op::Lt,
            Some(Token::Symbol("<=")) => Op::Le,
            Some(Token::Symbol(">")) => Op::Gt,
            Some(Token::Symbol(">=")) => Op::Ge,
            _ => return Ok(left),
        };
        self.at += 1;
        Ok(Expr::Binary(op, Box::new(left), Box::new(self.sum()?)))
    }

    fn sum(&mut self) -> Result<Expr, ExpressionProblem> {
        let mut left = self.product()?;
        loop {
            let op = if self.take_symbol("+") {
                Op::Add
            } else if self.take_symbol("-") {
                Op::Sub
            } else {
                return Ok(left);
            };
            left = Expr::Binary(op, Box::new(left), Box::new(self.product()?));
        }
    }

    fn product(&mut self) -> Result<Expr, ExpressionProblem> {
        let mut left = self.unary()?;
        loop {
            let op = if self.take_symbol("*") {
                Op::Mul
            } else if self.take_symbol("/") {
                Op::Div
            } else {
                return Ok(left);
            };
            left = Expr::Binary(op, Box::new(left), Box::new(self.unary()?));
        }
    }

    fn unary(&mut self) -> Result<Expr, ExpressionProblem> {
        if self.take_symbol("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expr, ExpressionProblem> {
        match self.advance() {
            None => Err(ExpressionProblem::Unexpected {
                at: "the end".to_owned(),
            }),
            Some(Token::Number(text)) => number(&text).map(Expr::Number),
            Some(Token::Name(name)) => self.name(name),
            Some(Token::Symbol("(")) => {
                let inner = self.or()?;
                if self.take_symbol(")") {
                    Ok(inner)
                } else {
                    Err(ExpressionProblem::Unbalanced)
                }
            }
            Some(Token::Symbol(symbol)) => Err(ExpressionProblem::Unexpected {
                at: symbol.to_owned(),
            }),
        }
    }

    fn name(&mut self, name: String) -> Result<Expr, ExpressionProblem> {
        if name == "b" {
            if !self.take_symbol("[") {
                return Err(ExpressionProblem::Unexpected { at: name });
            }
            let index = match self.advance() {
                Some(Token::Number(text)) => match parse_integer(&text) {
                    Some(index) if index <= 255 => index as usize,
                    _ => return Err(ExpressionProblem::BadByteIndex { text }),
                },
                Some(Token::Name(text)) => return Err(ExpressionProblem::BadByteIndex { text }),
                _ => {
                    return Err(ExpressionProblem::Unexpected {
                        at: "b[".to_owned(),
                    });
                }
            };
            if !self.take_symbol("]") {
                return Err(ExpressionProblem::Unbalanced);
            }
            return Ok(Expr::Byte(index));
        }
        if let Some(field) = name.strip_prefix("last.") {
            return match field {
                "reply" => Ok(Expr::Last(Last::Reply)),
                "negative" => Ok(Expr::Last(Last::Negative)),
                "timeout" => Ok(Expr::Last(Last::Timeout)),
                _ => Err(ExpressionProblem::UnknownName { name }),
            };
        }
        if matches!(name.as_str(), "and" | "or" | "not") {
            return Err(ExpressionProblem::Unexpected { at: name });
        }
        Ok(Expr::Var(name))
    }
}

fn number(text: &str) -> Result<f64, ExpressionProblem> {
    let bad = || ExpressionProblem::BadNumber {
        text: text.to_owned(),
    };
    if text.starts_with("0x") || text.starts_with("0X") {
        return parse_integer(text)
            .map(|value| value as f64)
            .ok_or_else(bad);
    }
    text.parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(
        vars: &'a BTreeMap<String, Option<f64>>,
        reply: Option<&'a [u8]>,
        outcome: Outcome,
    ) -> Env<'a> {
        Env {
            vars,
            reply,
            outcome,
        }
    }

    fn value(text: &str, reply: Option<&[u8]>) -> Result<f64, EvalProblem> {
        let mut vars = BTreeMap::new();
        vars.insert("n".to_owned(), Some(4.0));
        vars.insert("unset".to_owned(), None);
        let expr = parse(text).expect("parses");
        eval(&expr, &env(&vars, reply, Outcome::default()))
    }

    #[test]
    fn arithmetic_follows_the_usual_precedence_and_brackets() {
        assert_eq!(value("1 + 2 * 3", None), Ok(7.0));
        assert_eq!(value("(1 + 2) * 3", None), Ok(9.0));
        assert_eq!(value("-2 * -3", None), Ok(6.0));
        assert_eq!(value("0x10 + 1", None), Ok(17.0));
    }

    #[test]
    fn a_byte_is_read_from_the_reply_and_an_index_past_it_is_an_error() {
        let reply = [0x62, 0x32, 0x75, 0x64];
        assert_eq!(
            value("b[3] * 200 / 255", Some(&reply)),
            Ok(100.0 * 200.0 / 255.0)
        );
        assert_eq!(
            value("b[9]", Some(&reply)),
            Err(EvalProblem::IndexPastReply {
                index: 9,
                length: 4
            })
        );
        assert_eq!(value("b[0]", None), Err(EvalProblem::NoReply { index: 0 }));
    }

    #[test]
    fn a_variable_must_have_a_value_and_division_by_zero_is_an_error() {
        assert_eq!(value("n + 1", None), Ok(5.0));
        assert_eq!(
            value("unset + 1", None),
            Err(EvalProblem::UnsetVariable {
                name: "unset".to_owned()
            })
        );
        assert_eq!(value("1 / (n - 4)", None), Err(EvalProblem::DivideByZero));
    }

    #[test]
    fn a_condition_compares_combines_and_reads_the_last_outcome() {
        let vars = BTreeMap::new();
        let negative = Outcome {
            reply: false,
            negative: true,
            timeout: false,
        };
        let check = |text: &str| {
            let expr = parse(text).expect("parses");
            holds(&expr, &env(&vars, None, negative)).expect("holds")
        };
        assert!(check("last.negative"));
        assert!(!check("last.reply"));
        assert!(check("last.negative and not last.timeout"));
        assert!(check("1 < 2 or 0 == 1"));
        assert!(!check("(1 >= 2) and 1 != 0"));
    }

    #[test]
    fn an_equation_may_not_compare_or_read_the_last_outcome() {
        for text in ["1 > 2", "not 1", "last.reply", "1 and 2"] {
            let expr = parse(text).expect("parses");
            assert_eq!(
                check_equation(&expr),
                Err(ExpressionProblem::NotAnEquation),
                "{text}"
            );
        }
        assert!(check_equation(&parse("b[3] * 200 / 255").unwrap()).is_ok());
    }

    #[test]
    fn a_malformed_expression_names_its_problem() {
        assert_eq!(parse("  "), Err(ExpressionProblem::Empty));
        assert_eq!(
            parse("sin(1)"),
            Err(ExpressionProblem::Unexpected { at: "(".to_owned() })
        );
        assert_eq!(parse("(1 + 2"), Err(ExpressionProblem::Unbalanced));
        assert_eq!(
            parse("b[256]"),
            Err(ExpressionProblem::BadByteIndex {
                text: "256".to_owned()
            })
        );
        assert_eq!(
            parse("b[x]"),
            Err(ExpressionProblem::BadByteIndex {
                text: "x".to_owned()
            })
        );
        assert_eq!(
            parse("last.never"),
            Err(ExpressionProblem::UnknownName {
                name: "last.never".to_owned()
            })
        );
        assert_eq!(
            parse("1.2.3"),
            Err(ExpressionProblem::BadNumber {
                text: "1.2.3".to_owned()
            })
        );
        assert_eq!(
            parse("1 2"),
            Err(ExpressionProblem::Unexpected { at: "2".to_owned() })
        );
    }

    #[test]
    fn variables_lists_every_name_an_expression_reads() {
        let expr = parse("a + b[1] * (c - 2)").unwrap();
        assert_eq!(variables(&expr), vec!["a".to_owned(), "c".to_owned()]);
    }
}
