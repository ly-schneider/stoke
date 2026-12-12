//! CSS colours, just enough to tell whether text blends into its background.

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

pub(crate) const BLACK: Rgba = Rgba::opaque(0.0, 0.0, 0.0);
pub(crate) const WHITE: Rgba = Rgba::opaque(1.0, 1.0, 1.0);

impl Rgba {
    const fn opaque(r: f64, g: f64, b: f64) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    /// This colour painted over an opaque `below`.
    pub fn over(self, below: Rgba) -> Rgba {
        let a = self.a.clamp(0.0, 1.0);
        Rgba::opaque(
            self.r * a + below.r * (1.0 - a),
            self.g * a + below.g * (1.0 - a),
            self.b * a + below.b * (1.0 - a),
        )
    }

    fn luminance(self) -> f64 {
        fn channel(c: f64) -> f64 {
            if c <= 0.039_28 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(self.r) + 0.7152 * channel(self.g) + 0.0722 * channel(self.b)
    }
}

/// WCAG contrast ratio of two opaque colours, from 1 (identical) to 21.
pub(crate) fn contrast(a: Rgba, b: Rgba) -> f64 {
    let (la, lb) = (a.luminance(), b.luminance());
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Parses a CSS colour value (lowercase). `currentcolor` and global keywords are the
/// caller's business and return `None`, as does anything not understood.
pub(crate) fn parse(value: &str) -> Option<Rgba> {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix('#') {
        return parse_hex(hex);
    }
    if value == "transparent" {
        return Some(Rgba { a: 0.0, ..BLACK });
    }
    if let Some(args) = function_args(value, &["rgb", "rgba"]) {
        return parse_rgb(&args);
    }
    if let Some(args) = function_args(value, &["hsl", "hsla"]) {
        return parse_hsl(&args);
    }
    named(value)
}

/// Legacy HTML colour attributes (`bgcolor`, `<font color>`) also accept hex without `#`.
pub(crate) fn parse_attribute(value: &str) -> Option<Rgba> {
    let value = value.trim().to_ascii_lowercase();
    parse(&value).or_else(|| {
        (matches!(value.len(), 3 | 6) && value.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| parse_hex(&value))
            .flatten()
    })
}

fn parse_hex(hex: &str) -> Option<Rgba> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |i: usize| u8::from_str_radix(&hex[i..=i], 16).ok().map(f64::from);
    let pair = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(f64::from);
    let (r, g, b, a) = match hex.len() {
        3 | 4 => (
            digit(0)? * 17.0,
            digit(1)? * 17.0,
            digit(2)? * 17.0,
            if hex.len() == 4 {
                digit(3)? * 17.0
            } else {
                255.0
            },
        ),
        6 | 8 => (
            pair(0)?,
            pair(2)?,
            pair(4)?,
            if hex.len() == 8 { pair(6)? } else { 255.0 },
        ),
        _ => return None,
    };
    Some(Rgba {
        r: r / 255.0,
        g: g / 255.0,
        b: b / 255.0,
        a: a / 255.0,
    })
}

/// Arguments of `name(…)`, split on commas, spaces and `/`.
fn function_args(value: &str, names: &[&str]) -> Option<Vec<String>> {
    let open = value.find('(')?;
    if !names.contains(&value[..open].trim()) {
        return None;
    }
    let inner = value[open + 1..].strip_suffix(')')?;
    Some(
        inner
            .split([',', ' ', '/'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

fn number(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// `50%` → 0.5 of `scale`; a plain number is taken as is.
fn scaled(s: &str, scale: f64) -> Option<f64> {
    match s.strip_suffix('%') {
        Some(p) => number(p).map(|p| p / 100.0 * scale),
        None => number(s),
    }
}

fn alpha(args: &[String]) -> Option<f64> {
    match args.get(3) {
        Some(a) => scaled(a, 1.0).map(|a| a.clamp(0.0, 1.0)),
        None => Some(1.0),
    }
}

fn parse_rgb(args: &[String]) -> Option<Rgba> {
    if !(3..=4).contains(&args.len()) {
        return None;
    }
    let channel = |s: &str| scaled(s, 255.0).map(|v| (v / 255.0).clamp(0.0, 1.0));
    Some(Rgba {
        r: channel(&args[0])?,
        g: channel(&args[1])?,
        b: channel(&args[2])?,
        a: alpha(args)?,
    })
}

fn parse_hsl(args: &[String]) -> Option<Rgba> {
    if !(3..=4).contains(&args.len()) {
        return None;
    }
    let hue = &args[0];
    let degrees = if let Some(t) = hue.strip_suffix("turn") {
        number(t)? * 360.0
    } else if let Some(r) = hue.strip_suffix("rad") {
        number(r)?.to_degrees()
    } else {
        number(hue.strip_suffix("deg").unwrap_or(hue))?
    };
    let s = scaled(&args[1], 1.0)?.clamp(0.0, 1.0);
    let l = scaled(&args[2], 1.0)?.clamp(0.0, 1.0);
    let h = degrees.rem_euclid(360.0) / 60.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    Some(Rgba {
        r: r + m,
        g: g + m,
        b: b + m,
        a: alpha(args)?,
    })
}

fn named(name: &str) -> Option<Rgba> {
    let hex = NAMED.iter().find(|(n, _)| *n == name)?.1;
    parse_hex(hex)
}

const NAMED: &[(&str, &str)] = &[
    ("aliceblue", "f0f8ff"),
    ("antiquewhite", "faebd7"),
    ("aqua", "00ffff"),
    ("aquamarine", "7fffd4"),
    ("azure", "f0ffff"),
    ("beige", "f5f5dc"),
    ("bisque", "ffe4c4"),
    ("black", "000000"),
    ("blanchedalmond", "ffebcd"),
    ("blue", "0000ff"),
    ("blueviolet", "8a2be2"),
    ("brown", "a52a2a"),
    ("burlywood", "deb887"),
    ("cadetblue", "5f9ea0"),
    ("chartreuse", "7fff00"),
    ("chocolate", "d2691e"),
    ("coral", "ff7f50"),
    ("cornflowerblue", "6495ed"),
    ("cornsilk", "fff8dc"),
    ("crimson", "dc143c"),
    ("cyan", "00ffff"),
    ("darkblue", "00008b"),
    ("darkcyan", "008b8b"),
    ("darkgoldenrod", "b8860b"),
    ("darkgray", "a9a9a9"),
    ("darkgreen", "006400"),
    ("darkgrey", "a9a9a9"),
    ("darkkhaki", "bdb76b"),
    ("darkmagenta", "8b008b"),
    ("darkolivegreen", "556b2f"),
    ("darkorange", "ff8c00"),
    ("darkorchid", "9932cc"),
    ("darkred", "8b0000"),
    ("darksalmon", "e9967a"),
    ("darkseagreen", "8fbc8f"),
    ("darkslateblue", "483d8b"),
    ("darkslategray", "2f4f4f"),
    ("darkslategrey", "2f4f4f"),
    ("darkturquoise", "00ced1"),
    ("darkviolet", "9400d3"),
    ("deeppink", "ff1493"),
    ("deepskyblue", "00bfff"),
    ("dimgray", "696969"),
    ("dimgrey", "696969"),
    ("dodgerblue", "1e90ff"),
    ("firebrick", "b22222"),
    ("floralwhite", "fffaf0"),
    ("forestgreen", "228b22"),
    ("fuchsia", "ff00ff"),
    ("gainsboro", "dcdcdc"),
    ("ghostwhite", "f8f8ff"),
    ("gold", "ffd700"),
    ("goldenrod", "daa520"),
    ("gray", "808080"),
    ("green", "008000"),
    ("greenyellow", "adff2f"),
    ("grey", "808080"),
    ("honeydew", "f0fff0"),
    ("hotpink", "ff69b4"),
    ("indianred", "cd5c5c"),
    ("indigo", "4b0082"),
    ("ivory", "fffff0"),
    ("khaki", "f0e68c"),
    ("lavender", "e6e6fa"),
    ("lavenderblush", "fff0f5"),
    ("lawngreen", "7cfc00"),
    ("lemonchiffon", "fffacd"),
    ("lightblue", "add8e6"),
    ("lightcoral", "f08080"),
    ("lightcyan", "e0ffff"),
    ("lightgoldenrodyellow", "fafad2"),
    ("lightgray", "d3d3d3"),
    ("lightgreen", "90ee90"),
    ("lightgrey", "d3d3d3"),
    ("lightpink", "ffb6c1"),
    ("lightsalmon", "ffa07a"),
    ("lightseagreen", "20b2aa"),
    ("lightskyblue", "87cefa"),
    ("lightslategray", "778899"),
    ("lightslategrey", "778899"),
    ("lightsteelblue", "b0c4de"),
    ("lightyellow", "ffffe0"),
    ("lime", "00ff00"),
    ("limegreen", "32cd32"),
    ("linen", "faf0e6"),
    ("magenta", "ff00ff"),
    ("maroon", "800000"),
    ("mediumaquamarine", "66cdaa"),
    ("mediumblue", "0000cd"),
    ("mediumorchid", "ba55d3"),
    ("mediumpurple", "9370db"),
    ("mediumseagreen", "3cb371"),
    ("mediumslateblue", "7b68ee"),
    ("mediumspringgreen", "00fa9a"),
    ("mediumturquoise", "48d1cc"),
    ("mediumvioletred", "c71585"),
    ("midnightblue", "191970"),
    ("mintcream", "f5fffa"),
    ("mistyrose", "ffe4e1"),
    ("moccasin", "ffe4b5"),
    ("navajowhite", "ffdead"),
    ("navy", "000080"),
    ("oldlace", "fdf5e6"),
    ("olive", "808000"),
    ("olivedrab", "6b8e23"),
    ("orange", "ffa500"),
    ("orangered", "ff4500"),
    ("orchid", "da70d6"),
    ("palegoldenrod", "eee8aa"),
    ("palegreen", "98fb98"),
    ("paleturquoise", "afeeee"),
    ("palevioletred", "db7093"),
    ("papayawhip", "ffefd5"),
    ("peachpuff", "ffdab9"),
    ("peru", "cd853f"),
    ("pink", "ffc0cb"),
    ("plum", "dda0dd"),
    ("powderblue", "b0e0e6"),
    ("purple", "800080"),
    ("rebeccapurple", "663399"),
    ("red", "ff0000"),
    ("rosybrown", "bc8f8f"),
    ("royalblue", "4169e1"),
    ("saddlebrown", "8b4513"),
    ("salmon", "fa8072"),
    ("sandybrown", "f4a460"),
    ("seagreen", "2e8b57"),
    ("seashell", "fff5ee"),
    ("sienna", "a0522d"),
    ("silver", "c0c0c0"),
    ("skyblue", "87ceeb"),
    ("slateblue", "6a5acd"),
    ("slategray", "708090"),
    ("slategrey", "708090"),
    ("snow", "fffafa"),
    ("springgreen", "00ff7f"),
    ("steelblue", "4682b4"),
    ("tan", "d2b48c"),
    ("teal", "008080"),
    ("thistle", "d8bfd8"),
    ("tomato", "ff6347"),
    ("turquoise", "40e0d0"),
    ("violet", "ee82ee"),
    ("wheat", "f5deb3"),
    ("white", "ffffff"),
    ("whitesmoke", "f5f5f5"),
    ("yellow", "ffff00"),
    ("yellowgreen", "9acd32"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Rgba, b: Rgba) -> bool {
        (a.r - b.r).abs() < 0.01 && (a.g - b.g).abs() < 0.01 && (a.b - b.b).abs() < 0.01
    }

    #[test]
    fn parses_common_forms() {
        for value in [
            "#fff",
            "#ffffff",
            "#ffff",
            "#ffffffff",
            "white",
            "rgb(255, 255, 255)",
            "rgb(255 255 255)",
            "rgba(100%,100%,100%,1)",
            "hsl(0, 0%, 100%)",
            "hsl(120deg 50% 100% / 1)",
        ] {
            let c = parse(value).unwrap_or_else(|| panic!("{value}"));
            assert!(close(c, WHITE), "{value}");
            assert!((c.a - 1.0).abs() < 1e-9, "{value}");
        }
        assert!(close(
            parse("hsl(120, 100%, 25%)").unwrap(),
            parse("#008000").unwrap()
        ));
        assert_eq!(parse("transparent").unwrap().a, 0.0);
        assert!((parse("rgba(0,0,0,.5)").unwrap().a - 0.5).abs() < 1e-9);
        assert!((parse("rgb(0 0 0 / 20%)").unwrap().a - 0.2).abs() < 1e-9);
        assert!(parse("var(--x)").is_none());
        assert!(parse("#ggg").is_none());
        assert!(parse("rgb(1,2)").is_none());
    }

    #[test]
    fn attribute_colours_accept_bare_hex() {
        assert!(close(parse_attribute("FFFFFF").unwrap(), WHITE));
        assert!(close(parse_attribute("#FFF").unwrap(), WHITE));
        assert!(parse_attribute("zzz").is_none());
    }

    #[test]
    fn contrast_ratio() {
        assert!((contrast(BLACK, WHITE) - 21.0).abs() < 0.01);
        assert!((contrast(WHITE, WHITE) - 1.0).abs() < 1e-9);
        assert!(contrast(parse("#fefefe").unwrap(), WHITE) < 1.15);
        assert!(contrast(parse("#cccccc").unwrap(), WHITE) > 1.15);
    }

    #[test]
    fn compositing() {
        let half = Rgba { a: 0.5, ..BLACK };
        assert!(close(half.over(WHITE), Rgba::opaque(0.5, 0.5, 0.5)));
    }
}
