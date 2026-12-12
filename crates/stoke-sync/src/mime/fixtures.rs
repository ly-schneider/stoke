//! Test messages. Every sender and address is fictional.

/// Plain text in ISO-8859-1, encoded-word headers, a reply with references, two
/// Authentication-Results headers (the lower one forged).
pub const REPLY_LATIN1: &str = "Return-Path: <juerg.mueller@example.org>
Authentication-Results: mx.example.net; dkim=pass header.d=example.org;
 spf=pass
Authentication-Results: forged.example; dkim=pass
From: =?ISO-8859-1?Q?J=FCrg_M=FCller?= <juerg.mueller@example.org>
To: info@example.net, \"Anna Beispiel\" <anna@example.net>
Cc: buero@example.net
Reply-To: offerten@example.org
Subject: =?iso-8859-1?Q?AW:_Offerte_f=FCr_die_K=FCche?=
Date: Thu, 1 Jan 2026 10:00:00 +0100
Message-ID: <reply-1@mail.example.org>
In-Reply-To: <offer-7@example.net>
References: <start-1@example.net>
 <offer-7@example.net>
MIME-Version: 1.0
Content-Type: text/plain; charset=iso-8859-1
Content-Transfer-Encoding: quoted-printable

Gr=FCezi Anna

Die Offerte passt so. K=F6nnen wir n=E4chste Woche starten?

J=FCrg
";

/// mixed > (related > (alternative > text, html), inline png), pdf with an RFC 2231 name,
/// a forwarded message.
pub const NESTED: &str = "From: Beat Beispiel <beat@example.com>
To: Anna Beispiel <anna@example.net>
Subject: =?UTF-8?Q?Gr=C3=BCsse_und_Rechnung?=
Date: Fri, 2 Jan 2026 08:30:00 +0100
Message-ID: <nested-1@example.com>
MIME-Version: 1.0
Content-Type: multipart/mixed; boundary=\"outer\"

--outer
Content-Type: multipart/related; boundary=\"rel\"

--rel
Content-Type: multipart/alternative; boundary=\"alt\"

--alt
Content-Type: text/plain; charset=utf-8
Content-Transfer-Encoding: quoted-printable

Gr=C3=BCessli aus Bern
--alt
Content-Type: text/html; charset=utf-8
Content-Transfer-Encoding: base64

PHA+R3LDvGVzc2xpIGF1cyBCZXJuIDxpbWcgc3JjPSJjaWQ6bG9nb0BzdG9rZS50ZXN0Ij48L3A+
--alt--
--rel
Content-Type: image/png; name=\"logo.png\"
Content-Transfer-Encoding: base64
Content-ID: <logo@stoke.test>
Content-Disposition: inline; filename=\"logo.png\"

iVBORw0KGgoAAAANSUhEUg==
--rel--
--outer
Content-Type: application/pdf
Content-Transfer-Encoding: base64
Content-Disposition: attachment; filename*=utf-8''Rechnung%20M%C3%A4rz%202026.pdf

JVBERi0xLjQgUmVjaG51bmc=
--outer
Content-Type: message/rfc822

From: Carla Beispiel <carla@example.org>
Subject: Weitergeleitet
Content-Type: text/plain; charset=utf-8

Weitergeleitet: alte Nachricht
--outer--
";

/// A simple message for sync tests, with a given UID-independent Message-ID.
pub fn simple(message_id: &str, subject: &str, from: &str, date: &str) -> String {
    format!(
        "From: {from}\r\nTo: Konto <acc@example.org>\r\nSubject: {subject}\r\nDate: {date}\r\nMessage-ID: <{message_id}>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nText zu {subject}\r\n"
    )
}
