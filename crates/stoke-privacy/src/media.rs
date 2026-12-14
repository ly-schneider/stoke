//! Media queries evaluated for Stoke's reading pane, so responsive rules apply the way the
//! owner sees them. Anything not understood does not match.

use cssparser::{ParseError, Parser, Token};

/// The mail iframe: the reader column is at most 764 px with 56 px padding on each side.
pub(crate) const VIEWPORT_WIDTH: f64 = 640.0;
pub(crate) const VIEWPORT_HEIGHT: f64 = 900.0;
const DEVICE_WIDTH: f64 = 1440.0;
const DEVICE_HEIGHT: f64 = 900.0;
const PIXEL_RATIO: f64 = 2.0;

/// True if the media query list in an `@media` prelude matches the reading pane.
#[cfg(test)]
pub(crate) fn matches(prelude: &str) -> bool {
    evaluate(prelude) == Some(true)
}

/// `None` means a feature was valid CSS but cannot be evaluated by the fixed pane model.
pub(crate) fn evaluate(prelude: &str) -> Option<bool> {
    if prelude.trim().is_empty() {
        return Some(true);
    }
    let mut parser = Parser::new(prelude);
    let queries = parser
        .parse_comma_separated_ignoring_errors(|p| Ok::<_, ParseError<()>>(query(p)))
        .into_iter()
        .collect::<Vec<_>>();
    if queries.contains(&Some(true)) {
        Some(true)
    } else if queries.iter().any(Option::is_none) {
        None
    } else {
        Some(false)
    }
}

fn query(p: &mut Parser<'_>) -> Option<bool> {
    let mut negate = false;
    let mut result = Some(true);
    let mut first = true;
    while let Ok(token) = p.next() {
        let token = token.clone();
        match token {
            Token::Ident(word) => match word.to_ascii_lowercase().as_str() {
                "not" if first => negate = true,
                "only" if first => {}
                "and" | "all" | "screen" => {}
                _ => result = Some(false),
            },
            Token::ParenthesisBlock => {
                let inner = p
                    .parse_nested_block(|p| Ok::<_, ParseError<()>>(condition(p)))
                    .unwrap_or(Some(false));
                result = tri_and(result, inner);
            }
            _ => result = Some(false),
        }
        first = false;
    }
    Some(result?).map(|value| value != negate)
}

/// Inside parentheses: a feature, or `not`/`and`/`or` over nested conditions.
fn condition(p: &mut Parser<'_>) -> Option<bool> {
    let state = p.state();
    let nested = match p.next() {
        Ok(Token::ParenthesisBlock) => true,
        Ok(Token::Ident(word)) => word.eq_ignore_ascii_case("not"),
        _ => false,
    };
    p.reset(&state);
    if !nested {
        return feature(&tokens(p));
    }

    let mut result: Option<Option<bool>> = None;
    let mut and = true;
    let mut negate = false;
    while let Ok(token) = p.next() {
        let token = token.clone();
        match token {
            Token::Ident(word) => match word.to_ascii_lowercase().as_str() {
                "not" => negate = true,
                "and" => and = true,
                "or" => and = false,
                _ => return Some(false),
            },
            Token::ParenthesisBlock => {
                let value = p
                    .parse_nested_block(|p| Ok::<_, ParseError<()>>(condition(p)))
                    .unwrap_or(Some(false))
                    .map(|value| value != negate);
                negate = false;
                result = Some(match result {
                    None => value,
                    Some(r) if and => tri_and(r, value),
                    Some(r) => tri_or(r, value),
                });
            }
            _ => return Some(false),
        }
    }
    result.flatten()
}

fn tri_and(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), other) | (other, Some(true)) => other,
        (None, None) => None,
    }
}

fn tri_or(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), other) | (other, Some(false)) => other,
        (None, None) => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Value(f64, String),
    Op(String),
    Colon,
    Slash,
    Other,
}

fn tokens(p: &mut Parser<'_>) -> Vec<Tok> {
    let mut out: Vec<Tok> = Vec::new();
    while let Ok(token) = p.next() {
        let tok = match token {
            Token::Ident(w) => Tok::Ident(w.to_ascii_lowercase()),
            Token::Number { value, .. } => Tok::Value(f64::from(*value), String::new()),
            Token::Dimension { value, unit, .. } => {
                Tok::Value(f64::from(*value), unit.to_ascii_lowercase())
            }
            Token::Colon => Tok::Colon,
            Token::Delim('/') => Tok::Slash,
            Token::Delim(c @ ('<' | '>' | '=')) => {
                if let Some(Tok::Op(op)) = out.last_mut() {
                    op.push(*c);
                    continue;
                }
                Tok::Op(c.to_string())
            }
            _ => Tok::Other,
        };
        out.push(tok);
    }
    out
}

#[derive(Clone, Copy)]
enum Actual {
    Number(f64),
    Keyword(&'static str),
}

/// The reading pane's value for a feature, by base name (no `min-`/`max-` prefix).
fn actual(name: &str) -> Option<Actual> {
    Some(match name {
        "width" => Actual::Number(VIEWPORT_WIDTH),
        "height" => Actual::Number(VIEWPORT_HEIGHT),
        "device-width" => Actual::Number(DEVICE_WIDTH),
        "device-height" => Actual::Number(DEVICE_HEIGHT),
        "resolution" | "device-pixel-ratio" => Actual::Number(PIXEL_RATIO),
        "color" => Actual::Number(8.0),
        "monochrome" | "grid" => Actual::Number(0.0),
        "orientation" => Actual::Keyword(if VIEWPORT_WIDTH > VIEWPORT_HEIGHT {
            "landscape"
        } else {
            "portrait"
        }),
        "prefers-color-scheme" => Actual::Keyword("light"),
        "prefers-reduced-motion" => Actual::Keyword("no-preference"),
        "hover" | "any-hover" => Actual::Keyword("hover"),
        "pointer" | "any-pointer" => Actual::Keyword("fine"),
        _ => return None,
    })
}

fn to_number(value: f64, unit: &str) -> Option<f64> {
    Some(match unit {
        "" | "px" | "dppx" | "x" => value,
        "em" | "rem" => value * 16.0,
        "pt" => value * 4.0 / 3.0,
        "dpi" => value / 96.0,
        "dpcm" => value * 2.54 / 96.0,
        _ => return None,
    })
}

fn compare(actual: f64, op: &str, value: f64) -> bool {
    match op {
        "<" => actual < value,
        "<=" | "=<" => actual <= value,
        ">" => actual > value,
        ">=" | "=>" => actual >= value,
        "=" => (actual - value).abs() < 0.5,
        _ => false,
    }
}

fn reversed(op: &str) -> &str {
    match op {
        "<" => ">",
        "<=" => ">=",
        ">" => "<",
        ">=" => "<=",
        other => other,
    }
}

fn base_name(name: &str) -> &str {
    name.strip_prefix("-webkit-")
        .or_else(|| name.strip_prefix("-moz-"))
        .unwrap_or(name)
}

fn range(name: &str, op: &str, value: f64, unit: &str) -> Option<bool> {
    let actual = actual(base_name(name))?;
    let Some(value) = to_number(value, unit) else {
        return Some(false);
    };
    match actual {
        Actual::Number(a) => Some(compare(a, op, value)),
        Actual::Keyword(_) => Some(false),
    }
}

fn feature(tokens: &[Tok]) -> Option<bool> {
    match tokens {
        [Tok::Ident(name)] => actual(base_name(name)).map(|actual| match actual {
            Actual::Number(n) => n != 0.0,
            Actual::Keyword(k) => k != "none",
        }),
        [Tok::Ident(name), Tok::Colon, rest @ ..] => {
            let name = base_name(name);
            let (op, base) = if let Some(b) = name.strip_prefix("min-") {
                (">=", b)
            } else if let Some(b) = name.strip_prefix("max-") {
                ("<=", b)
            } else {
                ("=", name)
            };
            let actual = actual(base)?;
            Some(match (actual, rest) {
                (Actual::Number(a), [Tok::Value(v, unit)]) => {
                    to_number(*v, unit).is_some_and(|v| compare(a, op, v))
                }
                (Actual::Keyword(k), [Tok::Ident(v)]) => op == "=" && k == v,
                _ => false,
            })
        }
        [Tok::Ident(name), Tok::Op(op), Tok::Value(v, unit)] => range(name, op, *v, unit),
        [Tok::Value(v, unit), Tok::Op(op), Tok::Ident(name)] => range(name, reversed(op), *v, unit),
        [
            Tok::Value(lo, lo_unit),
            Tok::Op(lo_op),
            Tok::Ident(name),
            Tok::Op(hi_op),
            Tok::Value(hi, hi_unit),
        ] => tri_and(
            range(name, reversed(lo_op), *lo, lo_unit),
            range(name, hi_op, *hi, hi_unit),
        ),
        _ => Some(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_against_the_reading_pane() {
        assert!(!matches("only screen and (max-width: 600px)"));
        assert!(matches("only screen and (min-width: 600px)"));
        assert!(matches("screen and (max-width:700px)"));
        assert!(matches("(max-width: 45em)"));
        assert!(!matches("(max-width: 30em)"));
        assert!(matches("(width >= 600px)"));
        assert!(!matches("(width < 600px)"));
        assert!(matches("(400px <= width <= 700px)"));
        assert!(!matches("(700px <= width)"));
    }

    #[test]
    fn media_types_and_lists() {
        assert!(matches(""));
        assert!(matches("all"));
        assert!(matches("screen"));
        assert!(!matches("print"));
        assert!(matches("print, screen"));
        assert!(!matches("not screen"));
        assert!(matches("not print"));
        assert!(!matches("speech and (min-width: 1px)"));
    }

    #[test]
    fn other_features() {
        assert!(matches("(prefers-color-scheme: light)"));
        assert!(!matches("(prefers-color-scheme: dark)"));
        assert!(matches("(-webkit-min-device-pixel-ratio: 2)"));
        assert!(!matches("(min-resolution: 3dppx)"));
        assert!(matches("(min-resolution: 192dpi)"));
        assert!(!matches("(max-device-width: 480px)"));
        assert!(matches("(hover: hover)"));
        assert!(matches("(color)"));
        assert!(!matches("(orientation: landscape)"));
    }

    #[test]
    fn nested_conditions() {
        assert!(matches("((min-width: 500px) and (max-width: 700px))"));
        assert!(matches("((max-width: 300px) or (min-width: 600px))"));
        assert!(matches("(not (max-width: 600px))"));
        assert!(!matches("(not (min-width: 600px))"));
    }

    #[test]
    fn unknown_does_not_match() {
        assert!(!matches("(min-aspect-ratio: 16/9)"));
        assert!(!matches("(scripting: enabled)"));
        assert!(!matches("(max-width: calc(100px))"));
        assert!(!matches("tv"));
        assert!(!matches("{{{"));
    }
}
