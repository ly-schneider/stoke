//! Turns user search input into a safe FTS5 query. Every term becomes a quoted string, so
//! FTS operators, column filters and special characters in the input have no effect.

/// Builds the MATCH expression, or `None` when the input has nothing searchable.
pub(crate) fn to_fts_query(input: &str) -> Option<String> {
    let terms = split_terms(input);
    let last_plain = terms.iter().rposition(|t| !t.phrase);
    let parts: Vec<String> = terms
        .iter()
        .enumerate()
        .filter(|(_, t)| t.text.chars().any(char::is_alphanumeric))
        .map(|(i, t)| {
            let quoted = format!("\"{}\"", t.text.replace('"', "\"\""));
            let prefix = if Some(i) == last_plain { "*" } else { "" };
            match t.column {
                Some(col) => format!("{col} : {quoted}{prefix}"),
                None => format!("{quoted}{prefix}"),
            }
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

struct Term {
    text: String,
    column: Option<&'static str>,
    phrase: bool,
}

fn column_for(prefix: &str) -> Option<&'static str> {
    match prefix.to_lowercase().as_str() {
        "from" | "von" => Some("sender"),
        "to" | "an" => Some("recipients"),
        "subject" | "betreff" => Some("subject"),
        _ => None,
    }
}

fn split_terms(input: &str) -> Vec<Term> {
    let mut terms = Vec::new();
    let mut chars = input.chars().filter(|c| !c.is_control()).peekable();
    let mut column: Option<&'static str> = None;
    while chars.peek().is_some() {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let Some(&first) = chars.peek() else { break };
        if first == '"' {
            chars.next();
            let text: String = chars.by_ref().take_while(|&c| c != '"').collect();
            terms.push(Term {
                text,
                column: column.take(),
                phrase: true,
            });
            continue;
        }
        let mut word = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() || c == '"' {
                break;
            }
            word.push(c);
            chars.next();
        }
        if let Some((prefix, rest)) = word.split_once(':')
            && let Some(col) = column_for(prefix)
        {
            if rest.is_empty() {
                column = Some(col);
                continue;
            }
            terms.push(Term {
                text: rest.to_owned(),
                column: Some(col),
                phrase: false,
            });
            column = None;
            continue;
        }
        terms.push(Term {
            text: word,
            column: column.take(),
            phrase: false,
        });
    }
    terms
}

#[cfg(test)]
mod tests {
    use super::to_fts_query;

    #[test]
    fn quotes_every_term() {
        assert_eq!(
            to_fts_query("hallo welt").as_deref(),
            Some("\"hallo\" \"welt\"*")
        );
        assert_eq!(
            to_fts_query("from:anna rechnung").as_deref(),
            Some("sender : \"anna\" \"rechnung\"*")
        );
        assert_eq!(
            to_fts_query("an: beat").as_deref(),
            Some("recipients : \"beat\"*")
        );
        assert_eq!(
            to_fts_query("\"genau so\" x").as_deref(),
            Some("\"genau so\" \"x\"*")
        );
        assert_eq!(to_fts_query("a\"b").as_deref(), Some("\"a\"* \"b\""));
        assert_eq!(
            to_fts_query("NEAR(a b)").as_deref(),
            Some("\"NEAR(a\" \"b)\"*")
        );
        assert_eq!(to_fts_query("x:y").as_deref(), Some("\"x:y\"*"));
        assert_eq!(to_fts_query("  * - \" "), None);
    }
}
