//! `java.net.URI` parsing: RFC 2396 with Java's deviations, keeping the components `new URI(String)` exposes.
use crate::java_character::is_space_char;
use std::fmt;

const ALPHA: u8 = 1;
const DIGIT: u8 = 2;
const HEX: u8 = 4;
const MARK: u8 = 8;
const ESCAPED: u8 = 16;

/// A `URI.L_*`/`H_*` character class: named classes plus literal characters.
#[derive(Clone, Copy)]
struct Mask {
    classes: u8,
    extra: &'static str,
}

const fn mask(classes: u8, extra: &'static str) -> Mask {
    Mask { classes, extra }
}

const ALPHA_ONLY: Mask = mask(ALPHA, "");
const DIGITS: Mask = mask(DIGIT, "");
const HEX_DIGITS: Mask = mask(HEX, "");
const ALPHANUM: Mask = mask(ALPHA | DIGIT, "");
const ALPHANUM_DASH: Mask = mask(ALPHA | DIGIT, "-");
const DIGITS_DOT: Mask = mask(DIGIT, ".");
const SCHEME: Mask = mask(ALPHA | DIGIT, "+-.");
const SCOPE_ID: Mask = mask(ALPHA | DIGIT, "_.");
const URIC: Mask = mask(ALPHA | DIGIT | MARK | ESCAPED, ";/?:@&=+$,[]");
const PATH: Mask = mask(ALPHA | DIGIT | MARK | ESCAPED, ":@&=+$,;/");
const USERINFO: Mask = mask(ALPHA | DIGIT | MARK | ESCAPED, ";:&=+$,");
const REG_NAME: Mask = mask(ALPHA | DIGIT | MARK | ESCAPED, "$,;:@&=+");
const SERVER: Mask = mask(ALPHA | DIGIT | MARK | ESCAPED, ";:&=+$,.@[]-");
const SERVER_PERCENT: Mask = mask(ALPHA | DIGIT | MARK | ESCAPED, ";:&=+$,.@[]-%");

impl Mask {
    fn matches(self, c: char) -> bool {
        (self.classes & ALPHA != 0 && c.is_ascii_alphabetic())
            || (self.classes & DIGIT != 0 && c.is_ascii_digit())
            || (self.classes & HEX != 0 && c.is_ascii_hexdigit())
            || (self.classes & MARK != 0 && "-_.!~*'()".contains(c))
            || self.extra.contains(c)
    }
}

/// A non-ASCII character `URI` accepts unescaped: not a space separator and not an ISO control.
fn is_other(c: char) -> bool {
    u32::from(c) > 128 && !c.is_control() && !u16::try_from(u32::from(c)).is_ok_and(is_space_char)
}

/// `URISyntaxException`: the reason and the index in code points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UriSyntaxError {
    reason: String,
    index: usize,
    input: String,
}

impl UriSyntaxError {
    pub fn reason(&self) -> &str {
        &self.reason
    }

    pub fn index(&self) -> usize {
        self.index
    }
}

impl fmt::Display for UriSyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at index {}: {}", self.reason, self.index, self.input)
    }
}

impl std::error::Error for UriSyntaxError {}

/// A URI `new java.net.URI(String)` accepts, with its raw (still escaped) components.
#[derive(Clone, Debug)]
pub struct JavaUri {
    input: String,
    scheme: Option<String>,
    scheme_specific_part: String,
    authority: Option<String>,
    user_info: Option<String>,
    host: Option<String>,
    port: Option<i32>,
    path: Option<String>,
    query: Option<String>,
    fragment: Option<String>,
}

impl JavaUri {
    pub fn as_str(&self) -> &str {
        &self.input
    }

    pub fn scheme(&self) -> Option<&str> {
        self.scheme.as_deref()
    }

    pub fn is_absolute(&self) -> bool {
        self.scheme.is_some()
    }

    /// `isOpaque()`: an absolute URI whose scheme-specific part does not start with a slash.
    pub fn is_opaque(&self) -> bool {
        self.path.is_none()
    }

    pub fn raw_scheme_specific_part(&self) -> &str {
        &self.scheme_specific_part
    }

    pub fn raw_authority(&self) -> Option<&str> {
        self.authority.as_deref()
    }

    pub fn raw_user_info(&self) -> Option<&str> {
        self.user_info.as_deref()
    }

    /// `getHost()`: `None` for a registry-based authority such as `exa_mple.com`; an IPv6 literal keeps its brackets.
    pub fn host(&self) -> Option<&str> {
        self.host.as_deref()
    }

    /// `getPort()`: `None` where Java returns -1.
    pub fn port(&self) -> Option<i32> {
        self.port
    }

    pub fn raw_path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub fn raw_query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    pub fn raw_fragment(&self) -> Option<&str> {
        self.fragment.as_deref()
    }
}

impl fmt::Display for JavaUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.input)
    }
}

/// `new URI(input)`.
pub fn parse(input: &str) -> Result<JavaUri, UriSyntaxError> {
    let mut parser = Parser {
        s: input.chars().collect(),
        input,
        scheme: None,
        scheme_specific_part: String::new(),
        authority: None,
        user_info: None,
        host: None,
        port: None,
        path: None,
        query: None,
        fragment: None,
        ipv6_bytes: 0,
    };
    parser.parse()?;
    Ok(JavaUri {
        input: input.to_owned(),
        scheme: parser.scheme,
        scheme_specific_part: parser.scheme_specific_part,
        authority: parser.authority,
        user_info: parser.user_info,
        host: parser.host,
        port: parser.port,
        path: parser.path,
        query: parser.query,
        fragment: parser.fragment,
    })
}

type Parsed<T> = Result<T, UriSyntaxError>;

struct Parser<'a> {
    s: Vec<char>,
    input: &'a str,
    scheme: Option<String>,
    scheme_specific_part: String,
    authority: Option<String>,
    user_info: Option<String>,
    host: Option<String>,
    port: Option<i32>,
    path: Option<String>,
    query: Option<String>,
    fragment: Option<String>,
    ipv6_bytes: usize,
}

impl Parser<'_> {
    fn fail(&self, reason: &str, index: usize) -> UriSyntaxError {
        UriSyntaxError {
            reason: reason.to_owned(),
            index,
            input: self.input.to_owned(),
        }
    }

    fn expecting(&self, what: &str, index: usize) -> UriSyntaxError {
        self.fail(&format!("Expected {what}"), index)
    }

    fn sub(&self, start: usize, end: usize) -> String {
        self.s[start..end].iter().collect()
    }

    fn at(&self, p: usize, n: usize, c: char) -> bool {
        p < n && self.s[p] == c
    }

    fn at_str(&self, p: usize, n: usize, pattern: &str) -> bool {
        let len = pattern.chars().count();
        p + len <= n && self.s[p..p + len].iter().copied().eq(pattern.chars())
    }

    /// The first index in `start..end` holding a char of `stop`, or `end`.
    fn scan_stop(&self, start: usize, end: usize, stop: &str) -> usize {
        (start..end)
            .find(|&p| stop.contains(self.s[p]))
            .unwrap_or(end)
    }

    /// Like [`Self::scan_stop`], but `None` when a char of `err` comes first.
    fn scan_err_stop(&self, start: usize, end: usize, err: &str, stop: &str) -> Option<usize> {
        for p in start..end {
            if err.contains(self.s[p]) {
                return None;
            }
            if stop.contains(self.s[p]) {
                return Some(p);
            }
        }
        Some(end)
    }

    /// `start + 1` when the char at `start` is `c`, else `start`.
    fn scan_char(&self, start: usize, end: usize, c: char) -> usize {
        start + usize::from(self.at(start, end, c))
    }

    fn scan_mask(&self, start: usize, end: usize, mask: Mask) -> Parsed<usize> {
        let mut p = start;
        while p < end {
            let c = self.s[p];
            if mask.matches(c) {
                p += 1;
            } else if mask.classes & ESCAPED != 0 && c == '%' {
                let hex = |i: usize| self.s[i].is_ascii_hexdigit();
                if p + 3 <= end && hex(p + 1) && hex(p + 2) {
                    p += 3;
                } else {
                    return Err(self.fail("Malformed escape pair", p));
                }
            } else if mask.classes & ESCAPED != 0 && is_other(c) {
                p += 1;
            } else {
                break;
            }
        }
        Ok(p)
    }

    fn check_chars(&self, start: usize, end: usize, mask: Mask, what: &str) -> Parsed<()> {
        let p = self.scan_mask(start, end, mask)?;
        if p < end {
            return Err(self.fail(&format!("Illegal character in {what}"), p));
        }
        Ok(())
    }

    fn parse(&mut self) -> Parsed<()> {
        let n = self.s.len();
        let (ssp_start, mut p) = match self.scan_err_stop(0, n, "/?#", ":") {
            Some(colon) if self.at(colon, n, ':') => {
                if colon == 0 {
                    return Err(self.expecting("scheme name", 0));
                }
                self.check_chars(0, 1, ALPHA_ONLY, "scheme name")?;
                self.check_chars(1, colon, SCHEME, "scheme name")?;
                self.scheme = Some(self.sub(0, colon));
                let p = colon + 1;
                if self.at(p, n, '/') {
                    (p, self.parse_hierarchical(p, n)?)
                } else {
                    let q = self.scan_stop(p, n, "#");
                    if q <= p {
                        return Err(self.expecting("scheme-specific part", p));
                    }
                    self.check_chars(p, q, URIC, "opaque part")?;
                    (p, q)
                }
            }
            _ => (0, self.parse_hierarchical(0, n)?),
        };
        self.scheme_specific_part = self.sub(ssp_start, p);
        if self.at(p, n, '#') {
            self.check_chars(p + 1, n, URIC, "fragment")?;
            self.fragment = Some(self.sub(p + 1, n));
            p = n;
        }
        if p < n {
            return Err(self.fail("end of URI", p));
        }
        Ok(())
    }

    fn parse_hierarchical(&mut self, start: usize, n: usize) -> Parsed<usize> {
        let mut p = start;
        if self.at(p, n, '/') && self.at(p + 1, n, '/') {
            p += 2;
            let q = self.scan_stop(p, n, "/?#");
            if q > p {
                p = self.parse_authority(p, q)?;
            } else if q >= n {
                return Err(self.expecting("authority", p));
            }
        }
        let q = self.scan_stop(p, n, "?#");
        self.check_chars(p, q, PATH, "path")?;
        self.path = Some(self.sub(p, q));
        p = q;
        if self.at(p, n, '?') {
            p += 1;
            let q = self.scan_stop(p, n, "#");
            self.check_chars(p, q, URIC, "query")?;
            self.query = Some(self.sub(p, q));
            p = q;
        }
        Ok(p)
    }

    fn parse_authority(&mut self, p: usize, n: usize) -> Parsed<usize> {
        let server_mask = if self.scan_stop(p, n, "]") > p {
            SERVER_PERCENT
        } else {
            SERVER
        };
        let server_chars = self.scan_mask(p, n, server_mask)? == n;
        let reg_end = self.scan_mask(p, n, REG_NAME)?;
        let reg_chars = reg_end == n;
        if reg_chars && !server_chars {
            self.authority = Some(self.sub(p, n));
            return Ok(n);
        }
        let mut failure = None;
        let mut parsed = false;
        if server_chars {
            match self.parse_server(p, n) {
                Ok(_) => {
                    self.authority = Some(self.sub(p, n));
                    parsed = true;
                }
                Err(error) => {
                    self.user_info = None;
                    self.host = None;
                    self.port = None;
                    failure = Some(error);
                }
            }
        }
        if !parsed {
            if reg_chars {
                self.authority = Some(self.sub(p, n));
            } else if let Some(error) = failure {
                return Err(error);
            } else {
                return Err(self.fail("Illegal character in authority", reg_end));
            }
        }
        Ok(n)
    }

    fn parse_server(&mut self, start: usize, n: usize) -> Parsed<usize> {
        let mut p = start;
        if let Some(q) = self.scan_err_stop(p, n, "/?#", "@")
            && self.at(q, n, '@')
        {
            self.check_chars(p, q, USERINFO, "user info")?;
            self.user_info = Some(self.sub(p, q));
            p = q + 1;
        }
        if self.at(p, n, '[') {
            p += 1;
            let q = self.scan_err_stop(p, n, "/?#", "]");
            let Some(q) = q.filter(|&q| q > p && self.at(q, n, ']')) else {
                return Err(self.expecting("closing bracket for IPv6 address", q.unwrap_or(p)));
            };
            let percent = self.scan_stop(p, q, "%");
            if percent > p {
                self.parse_ipv6_reference(p, percent)?;
                if percent + 1 == q {
                    return Err(self.fail("scope id expected", percent + 1));
                }
                self.check_chars(percent + 1, q, SCOPE_ID, "scope id")?;
            } else {
                self.parse_ipv6_reference(p, q)?;
            }
            self.host = Some(self.sub(p - 1, q + 1));
            p = q + 1;
        } else {
            p = match self.parse_ipv4_address(p, n) {
                Some(q) => q,
                None => self.parse_hostname(p, n)?,
            };
        }
        if self.at(p, n, ':') {
            p += 1;
            let q = self.scan_stop(p, n, "/");
            if q > p {
                self.check_chars(p, q, DIGITS, "port number")?;
                let Ok(port) = self.sub(p, q).parse::<i32>() else {
                    return Err(self.fail("Malformed port number", p));
                };
                self.port = Some(port);
                p = q;
            }
        }
        if p < n {
            return Err(self.expecting("port number", p));
        }
        Ok(p)
    }

    fn parse_ipv4_address(&mut self, start: usize, n: usize) -> Option<usize> {
        let p = self.scan_ipv4_address(start, n, false).ok().flatten()?;
        if p < n && self.s[p] != ':' {
            return None;
        }
        self.host = Some(self.sub(start, p));
        Some(p)
    }

    fn scan_ipv4_address(&self, start: usize, n: usize, strict: bool) -> Parsed<Option<usize>> {
        let mut p = start;
        let m = self.scan_mask(p, n, DIGITS_DOT)?;
        if m <= p || (strict && m != n) {
            return Ok(None);
        }
        let mut q = p;
        for step in 0..7 {
            q = if step % 2 == 0 {
                self.scan_byte(p, m)?
            } else {
                self.scan_char(p, m, '.')
            };
            if q <= p {
                return Err(self.fail("Malformed IPv4 address", q));
            }
            p = q;
        }
        if q < m {
            return Err(self.fail("Malformed IPv4 address", q));
        }
        Ok(Some(q))
    }

    /// Up to a byte value; a digit run that overflows `i32` also stops here, where Java throws `NumberFormatException`.
    fn scan_byte(&self, start: usize, n: usize) -> Parsed<usize> {
        let q = self.scan_mask(start, n, DIGITS)?;
        if q <= start {
            return Ok(q);
        }
        Ok(match self.sub(start, q).parse::<i32>() {
            Ok(value) if value <= 255 => q,
            _ => start,
        })
    }

    fn parse_hostname(&mut self, start: usize, n: usize) -> Parsed<usize> {
        let mut p = start;
        let mut last_label = None;
        loop {
            let q = self.scan_mask(p, n, ALPHANUM)?;
            if q <= p {
                break;
            }
            last_label = Some(p);
            p = q;
            let q = self.scan_mask(p, n, ALPHANUM_DASH)?;
            if q > p {
                if self.s[q - 1] == '-' {
                    return Err(self.fail("Illegal character in hostname", q - 1));
                }
                p = q;
            }
            let q = self.scan_char(p, n, '.');
            if q <= p {
                break;
            }
            p = q;
            if p >= n {
                break;
            }
        }
        if p < n && !self.at(p, n, ':') {
            return Err(self.fail("Illegal character in hostname", p));
        }
        let Some(label) = last_label else {
            return Err(self.expecting("hostname", start));
        };
        if label > start && !self.s[label].is_ascii_alphabetic() {
            return Err(self.fail("Illegal character in hostname", label));
        }
        self.host = Some(self.sub(start, p));
        Ok(p)
    }

    fn parse_ipv6_reference(&mut self, start: usize, n: usize) -> Parsed<()> {
        let mut p = start;
        let mut compressed = false;
        self.ipv6_bytes = 0;
        let q = self.scan_hex_seq(p, n)?;
        if let Some(q) = q {
            p = q;
            if self.at_str(p, n, "::") {
                compressed = true;
                p = self.scan_hex_post(p + 2, n)?;
            } else if self.at(p, n, ':') {
                p = self.take_ipv4_address(p + 1, n, "hex digits or IPv4 address")?;
                self.ipv6_bytes += 4;
            }
        } else if self.at_str(p, n, "::") {
            compressed = true;
            p = self.scan_hex_post(p + 2, n)?;
        }
        if p < n {
            return Err(self.fail("Malformed IPv6 address", start));
        }
        if self.ipv6_bytes > 16 {
            return Err(self.fail("IPv6 address too long", start));
        }
        if !compressed && self.ipv6_bytes < 16 {
            return Err(self.fail("IPv6 address too short", start));
        }
        if compressed && self.ipv6_bytes == 16 {
            return Err(self.fail("Malformed IPv6 address", start));
        }
        Ok(())
    }

    fn take_ipv4_address(&self, start: usize, n: usize, expected: &str) -> Parsed<usize> {
        match self.scan_ipv4_address(start, n, true)? {
            Some(p) if p > start => Ok(p),
            _ => Err(self.expecting(expected, start)),
        }
    }

    fn scan_hex_seq(&mut self, start: usize, n: usize) -> Parsed<Option<usize>> {
        let mut p = start;
        let q = self.scan_mask(p, n, HEX_DIGITS)?;
        if q <= p || self.at(q, n, '.') {
            return Ok(None);
        }
        if q > p + 4 {
            return Err(self.fail("IPv6 hexadecimal digit sequence too long", p));
        }
        self.ipv6_bytes += 2;
        p = q;
        while p < n {
            if !self.at(p, n, ':') || self.at(p + 1, n, ':') {
                break;
            }
            p += 1;
            let q = self.scan_mask(p, n, HEX_DIGITS)?;
            if q <= p {
                return Err(self.expecting("digits for an IPv6 address", p));
            }
            if self.at(q, n, '.') {
                p -= 1;
                break;
            }
            if q > p + 4 {
                return Err(self.fail("IPv6 hexadecimal digit sequence too long", p));
            }
            self.ipv6_bytes += 2;
            p = q;
        }
        Ok(Some(p))
    }

    fn scan_hex_post(&mut self, start: usize, n: usize) -> Parsed<usize> {
        let mut p = start;
        if p == n {
            return Ok(p);
        }
        if let Some(q) = self.scan_hex_seq(p, n)? {
            p = q;
            if self.at(p, n, ':') {
                p = self.take_ipv4_address(p + 1, n, "hex digits or IPv4 address")?;
                self.ipv6_bytes += 4;
            }
        } else {
            p = self.take_ipv4_address(p, n, "hex digits or IPv4 address")?;
            self.ipv6_bytes += 4;
        }
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: Option<&str>) -> &str {
        value.unwrap_or("null")
    }

    fn describe(input: &str) -> String {
        match parse(input) {
            Ok(uri) => format!(
                "scheme={} ssp={} auth={} ui={} host={} port={} path={} query={} frag={}",
                text(uri.scheme()),
                uri.raw_scheme_specific_part(),
                text(uri.raw_authority()),
                text(uri.raw_user_info()),
                text(uri.host()),
                uri.port().unwrap_or(-1),
                text(uri.raw_path()),
                text(uri.raw_query()),
                text(uri.raw_fragment()),
            ),
            Err(error) => format!("ERR {} @{}", error.reason(), error.index()),
        }
    }

    // Every expected line was printed by `new java.net.URI(input)` on OpenJDK 27 from its raw getters.
    #[test]
    fn components_and_errors_match_java_net_uri() {
        let cases = [
            (
                "https://user:pw@example.com:8080/a/b?q=1#frag",
                "scheme=https ssp=//user:pw@example.com:8080/a/b?q=1 auth=user:pw@example.com:8080 ui=user:pw host=example.com port=8080 path=/a/b query=q=1 frag=frag",
            ),
            (
                "http://example.com",
                "scheme=http ssp=//example.com auth=example.com ui=null host=example.com port=-1 path= query=null frag=null",
            ),
            (
                "http://[::1]:25565/x",
                "scheme=http ssp=//[::1]:25565/x auth=[::1]:25565 ui=null host=[::1] port=25565 path=/x query=null frag=null",
            ),
            (
                "http://[fe80::1%eth0]/",
                "scheme=http ssp=//[fe80::1%eth0]/ auth=[fe80::1%eth0] ui=null host=[fe80::1%eth0] port=-1 path=/ query=null frag=null",
            ),
            (
                "mailto:a@b.c",
                "scheme=mailto ssp=a@b.c auth=null ui=null host=null port=-1 path=null query=null frag=null",
            ),
            ("http:", "ERR Expected scheme-specific part @5"),
            (
                "//host/path",
                "scheme=null ssp=//host/path auth=host ui=null host=host port=-1 path=/path query=null frag=null",
            ),
            (
                "http://exa_mple.com/p",
                "scheme=http ssp=//exa_mple.com/p auth=exa_mple.com ui=null host=null port=-1 path=/p query=null frag=null",
            ),
            ("http://a b/", "ERR Illegal character in authority @8"),
            ("http://host/%zz", "ERR Malformed escape pair @12"),
            (
                "http://host/\u{fc}?q",
                "scheme=http ssp=//host/\u{fc}?q auth=host ui=null host=host port=-1 path=/\u{fc} query=q frag=null",
            ),
            (
                "HTTP://1.2.3.4:99999/",
                "scheme=HTTP ssp=//1.2.3.4:99999/ auth=1.2.3.4:99999 ui=null host=1.2.3.4 port=99999 path=/ query=null frag=null",
            ),
            (
                "file:///etc/passwd",
                "scheme=file ssp=///etc/passwd auth=null ui=null host=null port=-1 path=/etc/passwd query=null frag=null",
            ),
            (
                "http://[::1.2.3.4]/",
                "scheme=http ssp=//[::1.2.3.4]/ auth=[::1.2.3.4] ui=null host=[::1.2.3.4] port=-1 path=/ query=null frag=null",
            ),
            (
                "http://[1:2:3:4:5:6:7::]/",
                "scheme=http ssp=//[1:2:3:4:5:6:7::]/ auth=[1:2:3:4:5:6:7::] ui=null host=[1:2:3:4:5:6:7::] port=-1 path=/ query=null frag=null",
            ),
            (
                "http://[1:2:3:4:5:6:7:8::]/",
                "ERR Malformed IPv6 address @8",
            ),
            (
                "/rel/path",
                "scheme=null ssp=/rel/path auth=null ui=null host=null port=-1 path=/rel/path query=null frag=null",
            ),
            (
                "a:b:c",
                "scheme=a ssp=b:c auth=null ui=null host=null port=-1 path=null query=null frag=null",
            ),
            (":x", "ERR Expected scheme name @0"),
            (
                "http://host:port/",
                "scheme=http ssp=//host:port/ auth=host:port ui=null host=null port=-1 path=/ query=null frag=null",
            ),
            (
                "http://host:/x",
                "scheme=http ssp=//host:/x auth=host: ui=null host=host port=-1 path=/x query=null frag=null",
            ),
            ("x#y#z", "ERR Illegal character in fragment @3"),
            (
                "",
                "scheme=null ssp= auth=null ui=null host=null port=-1 path= query=null frag=null",
            ),
            ("http://", "ERR Expected authority @7"),
            (
                "http:///x",
                "scheme=http ssp=///x auth=null ui=null host=null port=-1 path=/x query=null frag=null",
            ),
            ("1http://x", "ERR Illegal character in scheme name @0"),
            ("ht tp://x", "ERR Illegal character in scheme name @2"),
            (
                "http://us%20er@host/",
                "scheme=http ssp=//us%20er@host/ auth=us%20er@host ui=us%20er host=host port=-1 path=/ query=null frag=null",
            ),
            (
                "http://999.1.1.1/",
                "scheme=http ssp=//999.1.1.1/ auth=999.1.1.1 ui=null host=null port=-1 path=/ query=null frag=null",
            ),
            (
                "http://a.1/",
                "scheme=http ssp=//a.1/ auth=a.1 ui=null host=null port=-1 path=/ query=null frag=null",
            ),
            (
                "http://-a.com/",
                "scheme=http ssp=//-a.com/ auth=-a.com ui=null host=null port=-1 path=/ query=null frag=null",
            ),
            (
                "http://a-.com/",
                "scheme=http ssp=//a-.com/ auth=a-.com ui=null host=null port=-1 path=/ query=null frag=null",
            ),
            (
                "http://[::1",
                "ERR Expected closing bracket for IPv6 address @11",
            ),
            ("http://[1:2:3]/", "ERR IPv6 address too short @8"),
            (
                "http://[::g]/",
                "ERR Expected hex digits or IPv4 address @10",
            ),
            (
                "http://host:99999999999/",
                "scheme=http ssp=//host:99999999999/ auth=host:99999999999 ui=null host=null port=-1 path=/ query=null frag=null",
            ),
            (
                "http://a.b.c.d:80/p;x=1/q?a=b?c#d",
                "scheme=http ssp=//a.b.c.d:80/p;x=1/q?a=b?c auth=a.b.c.d:80 ui=null host=a.b.c.d port=80 path=/p;x=1/q query=a=b?c frag=d",
            ),
            (
                "urn:isbn:0451450523",
                "scheme=urn ssp=isbn:0451450523 auth=null ui=null host=null port=-1 path=null query=null frag=null",
            ),
            ("http://h/\u{2003}", "ERR Illegal character in path @9"),
            ("x:#f", "ERR Expected scheme-specific part @2"),
        ];
        for (input, expected) in cases {
            assert_eq!(describe(input), expected, "{input:?}");
        }
    }

    #[test]
    fn only_a_hierarchical_uri_has_a_path() {
        assert!(parse("mailto:a@b.c").unwrap().is_opaque());
        assert!(!parse("http://h/p").unwrap().is_opaque());
        assert!(parse("http://h/p").unwrap().is_absolute());
        assert!(!parse("/p").unwrap().is_absolute());
    }
}
