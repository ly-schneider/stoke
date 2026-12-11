//! `Authentication-Results` (RFC 8601): did DKIM or SPF pass for the From domain?

use serde::{Deserialize, Serialize};

use crate::trackers::normalize_host;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AuthOutcome {
    /// Passed for the From domain (or a parent or subdomain of it).
    AlignedPass,
    /// Passed, but for an unrelated domain (for example the sending service's own domain).
    UnalignedPass,
    /// Reported, but not as a pass.
    Fail,
    /// Not reported.
    #[default]
    Missing,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SenderVerification {
    /// True when DKIM, SPF or DMARC passed aligned with the From domain.
    /// This is `senderVerified` in the IPC contract.
    pub verified: bool,
    pub dkim: AuthOutcome,
    pub spf: AuthOutcome,
    pub dmarc: AuthOutcome,
    pub from_domain: Option<String>,
}

/// Checks the receiving server's verdict for the From address.
///
/// `headers` are the `Authentication-Results` values in message order (topmost first).
/// Senders can add forged fields further down, so by default only the topmost one counts,
/// since the receiving server adds its own on top. If `trusted_authserv_ids` is non-empty,
/// only fields whose authserv-id is in that list count instead.
///
/// Alignment is relaxed but conservative: the authenticated domain must equal the From domain
/// or be a parent or subdomain of it. Sibling subdomains are not treated as aligned (that
/// would need the public suffix list).
pub fn verify_sender(
    headers: &[&str],
    from_address: &str,
    trusted_authserv_ids: &[&str],
) -> SenderVerification {
    let from_domain = from_address
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .rsplit_once('@')
        .and_then(|(_, domain)| normalize_host(domain));
    let mut result = SenderVerification {
        from_domain: from_domain.clone(),
        ..SenderVerification::default()
    };
    let Some(from_domain) = from_domain else {
        return result;
    };

    let parsed: Vec<AuthResults> = headers.iter().map(|h| parse(h)).collect();
    let considered: Vec<&AuthResults> = if trusted_authserv_ids.is_empty() {
        parsed.first().into_iter().collect()
    } else {
        parsed
            .iter()
            .filter(|r| {
                trusted_authserv_ids
                    .iter()
                    .any(|id| r.authserv_id.eq_ignore_ascii_case(id.trim()))
            })
            .collect()
    };

    for results in considered {
        for method in &results.methods {
            let domain = match method.name.as_str() {
                "dkim" => method
                    .property("header.d")
                    .or_else(|| method.property("header.i").map(domain_part)),
                "spf" => method
                    .property("smtp.mailfrom")
                    .map(domain_part)
                    .or_else(|| method.property("smtp.helo")),
                "dmarc" => method.property("header.from").map(domain_part),
                _ => continue,
            };
            let outcome = if method.result != "pass" {
                AuthOutcome::Fail
            } else if domain
                .and_then(normalize_host)
                .is_some_and(|d| aligned(&d, &from_domain))
            {
                AuthOutcome::AlignedPass
            } else {
                AuthOutcome::UnalignedPass
            };
            let slot = match method.name.as_str() {
                "dkim" => &mut result.dkim,
                "spf" => &mut result.spf,
                _ => &mut result.dmarc,
            };
            *slot = better(*slot, outcome);
        }
    }
    result.verified = [result.dkim, result.spf, result.dmarc].contains(&AuthOutcome::AlignedPass);
    result
}

fn better(current: AuthOutcome, new: AuthOutcome) -> AuthOutcome {
    fn rank(o: AuthOutcome) -> u8 {
        match o {
            AuthOutcome::AlignedPass => 3,
            AuthOutcome::UnalignedPass => 2,
            AuthOutcome::Fail => 1,
            AuthOutcome::Missing => 0,
        }
    }
    if rank(new) > rank(current) {
        new
    } else {
        current
    }
}

fn aligned(authenticated: &str, from: &str) -> bool {
    authenticated == from
        || from.ends_with(&format!(".{authenticated}"))
        || authenticated.ends_with(&format!(".{from}"))
}

/// `user@example.com`, `@example.com` and `example.com` all give `example.com`.
fn domain_part(value: &str) -> &str {
    value.rsplit_once('@').map_or(value, |(_, d)| d)
}

struct AuthResults {
    authserv_id: String,
    methods: Vec<MethodResult>,
}

struct MethodResult {
    name: String,
    result: String,
    properties: Vec<(String, String)>,
}

impl MethodResult {
    fn property(&self, name: &str) -> Option<&str> {
        self.properties
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
    }
}

fn parse(header: &str) -> AuthResults {
    let segments = split_segments(&strip_comments(header));
    let mut segments = segments.into_iter();
    let mut authserv_id = String::new();
    let mut methods = Vec::new();
    if let Some(first) = segments.next() {
        let first_word = first.first().map(String::as_str).unwrap_or_default();
        if first_word.contains('=') {
            // Some servers (Microsoft 365) omit the authserv-id.
            methods.extend(parse_method(first));
        } else {
            authserv_id = first_word.to_owned();
        }
    }
    methods.extend(segments.filter_map(parse_method));
    AuthResults {
        authserv_id,
        methods,
    }
}

fn parse_method(words: Vec<String>) -> Option<MethodResult> {
    let mut words = words.into_iter();
    let (name, result) = words.next()?.split_once('=').map(|(n, r)| {
        let name = n.split('/').next().unwrap_or(n).trim().to_ascii_lowercase();
        (name, r.trim().to_ascii_lowercase())
    })?;
    let properties = words
        .filter_map(|word| {
            word.split_once('=')
                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        })
        .collect();
    Some(MethodResult {
        name,
        result,
        properties,
    })
}

/// Removes RFC 5322 comments (nested, with escapes), leaving quoted strings intact.
fn strip_comments(header: &str) -> String {
    let mut out = String::with_capacity(header.len());
    let mut depth = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    for ch in header.chars() {
        if escaped {
            escaped = false;
            if depth == 0 {
                out.push(ch);
            }
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                if depth == 0 && in_quotes {
                    out.push(ch);
                }
            }
            '"' if depth == 0 => {
                in_quotes = !in_quotes;
                out.push(ch);
            }
            '(' if !in_quotes => {
                depth += 1;
                out.push(' ');
            }
            ')' if !in_quotes && depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            _ => out.push(ch),
        }
    }
    out
}

/// Splits on `;` outside quotes, then each segment into words; `key = value` is joined and
/// quotes are removed from values.
fn split_segments(header: &str) -> Vec<Vec<String>> {
    let mut segments = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let flush_word = |word: &mut String, words: &mut Vec<String>| {
        if !word.is_empty() {
            words.push(std::mem::take(word));
        }
    };
    for ch in header.chars() {
        if escaped {
            word.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                flush_word(&mut word, &mut words);
                segments.push(join_assignments(std::mem::take(&mut words)));
            }
            c if c.is_whitespace() && !in_quotes => flush_word(&mut word, &mut words),
            c => word.push(c),
        }
    }
    flush_word(&mut word, &mut words);
    segments.push(join_assignments(words));
    segments.retain(|s| !s.is_empty());
    segments
}

/// `dkim = pass` arrives as three words; join it back into `dkim=pass`.
fn join_assignments(words: Vec<String>) -> Vec<String> {
    let mut joined: Vec<String> = Vec::new();
    for word in words {
        let previous_open = joined.last().is_some_and(|w| w.ends_with('='));
        if (previous_open || word.starts_with('='))
            && let Some(last) = joined.last_mut()
        {
            last.push_str(&word);
            continue;
        }
        joined.push(word);
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;

    const GMAIL: &str = "mx.google.com;\r\n       dkim=pass header.i=@news.example.com header.s=s1 header.b=AbCd;\r\n       spf=pass (google.com: domain of bounce-1@mail.esp.example designates 192.0.2.1 as permitted sender) smtp.mailfrom=bounce-1@mail.esp.example;\r\n       dmarc=pass (p=REJECT sp=REJECT dis=NONE) header.from=example.com";

    #[test]
    fn gmail_style_dkim_aligned_to_parent() {
        let v = verify_sender(&[GMAIL], "News <hello@example.com>", &[]);
        assert!(v.verified);
        assert_eq!(v.dkim, AuthOutcome::AlignedPass);
        assert_eq!(v.spf, AuthOutcome::UnalignedPass);
        assert_eq!(v.dmarc, AuthOutcome::AlignedPass);
        assert_eq!(v.from_domain.as_deref(), Some("example.com"));
    }

    #[test]
    fn microsoft_style_without_authserv_id() {
        let header = "spf=pass (sender IP is 192.0.2.7) smtp.mailfrom=shop.example; dkim=pass (signature was verified) header.d=shop.example;dmarc=pass action=none header.from=shop.example;compauth=pass reason=100";
        let v = verify_sender(&[header], "orders@shop.example", &[]);
        assert!(v.verified);
        assert_eq!(v.spf, AuthOutcome::AlignedPass);
        assert_eq!(v.dkim, AuthOutcome::AlignedPass);
    }

    #[test]
    fn pass_for_another_domain_is_not_verification() {
        let header = "mx.example.net; dkim=pass header.d=esp.example; spf=pass smtp.mailfrom=bounces@esp.example; dmarc=none header.from=bank.example";
        let v = verify_sender(&[header], "security@bank.example", &[]);
        assert!(!v.verified);
        assert_eq!(v.dkim, AuthOutcome::UnalignedPass);
        assert_eq!(v.dmarc, AuthOutcome::Fail);
    }

    #[test]
    fn lookalike_domains_do_not_align() {
        let header = "mx.example.net; dkim=pass header.d=notexample.com; spf=pass smtp.mailfrom=example.com.evil.test";
        let v = verify_sender(&[header], "a@example.com", &[]);
        assert!(!v.verified);
    }

    #[test]
    fn failures_and_missing() {
        let header = "mx.example.net; dkim=fail (bad signature) header.d=example.com; spf=softfail smtp.mailfrom=example.com";
        let v = verify_sender(&[header], "a@example.com", &[]);
        assert!(!v.verified);
        assert_eq!(v.dkim, AuthOutcome::Fail);
        assert_eq!(v.spf, AuthOutcome::Fail);
        assert_eq!(v.dmarc, AuthOutcome::Missing);
        let none = verify_sender(&["mx.example.net; none"], "a@example.com", &[]);
        assert!(!none.verified);
        assert_eq!(
            verify_sender(&[], "a@example.com", &[]),
            SenderVerification {
                from_domain: Some("example.com".into()),
                ..SenderVerification::default()
            }
        );
    }

    #[test]
    fn one_passing_signature_among_several_is_enough() {
        let header = "mx.example.net; dkim=fail header.d=example.com; dkim=pass header.d=example.com; dkim=pass header.d=esp.example";
        let v = verify_sender(&[header], "a@example.com", &[]);
        assert_eq!(v.dkim, AuthOutcome::AlignedPass);
    }

    #[test]
    fn forged_lower_header_is_ignored_by_default() {
        let real = "mx.example.net; dkim=none; spf=fail smtp.mailfrom=bank.example";
        let forged = "mx.example.net; dkim=pass header.d=bank.example";
        let v = verify_sender(&[real, forged], "a@bank.example", &[]);
        assert!(!v.verified);
    }

    #[test]
    fn trusted_authserv_ids_select_headers() {
        let ours = "mx.mail.example; spf=pass smtp.mailfrom=a@example.com";
        let theirs = "evil.example; dkim=pass header.d=example.com";
        let v = verify_sender(&[theirs, ours], "a@example.com", &["MX.MAIL.EXAMPLE"]);
        assert!(v.verified);
        assert_eq!(v.dkim, AuthOutcome::Missing);
        assert_eq!(v.spf, AuthOutcome::AlignedPass);
        let v = verify_sender(&[theirs], "a@example.com", &["mx.mail.example"]);
        assert!(!v.verified);
    }

    #[test]
    fn quoted_values_versions_and_spacing() {
        let header = "mx.example.net 1; dkim/1 = pass (good; really) header.d = \"example.com\"; spf=pass smtp.mailfrom=\"user;x@example.com\"";
        let v = verify_sender(&[header], "user@example.com", &[]);
        assert_eq!(v.dkim, AuthOutcome::AlignedPass);
        assert_eq!(v.spf, AuthOutcome::AlignedPass);
    }

    #[test]
    fn idn_and_case_are_normalised() {
        let header = "mx.example.net; dkim=pass header.d=XN--BCHER-KVA.example";
        let v = verify_sender(&[header], "info@Bücher.example", &[]);
        assert!(v.verified);
    }

    #[test]
    fn garbage_does_not_verify() {
        for header in [
            "",
            ";;;",
            "(((",
            "\"unterminated",
            "=pass",
            "dkim=pass header.d=",
        ] {
            let v = verify_sender(&[header], "a@example.com", &[]);
            assert!(!v.verified, "{header:?}");
        }
        assert!(!verify_sender(&[GMAIL], "not-an-address", &[]).verified);
    }

    #[test]
    fn serializes_camel_case() {
        let v = verify_sender(&[GMAIL], "hello@example.com", &[]);
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(json["dkim"], "alignedPass");
        assert_eq!(json["fromDomain"], "example.com");
    }
}
