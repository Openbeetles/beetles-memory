#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Token {
    Ident(String),
    RawIdent(String),
    Str(String),
    OtherLit,
    Pound,
    Bang,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    LParen,
    RParen,
    LAngle,
    RAngle,
    Semi,
    Comma,
    Eq,
    Other,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn parse_raw_string(bytes: &[u8], start: usize) -> Option<(usize, String)> {
    let mut j = start;
    let mut hashes = 0usize;
    while j < bytes.len() && bytes[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    if j >= bytes.len() || bytes[j] != b'"' {
        return None;
    }
    j += 1;
    let content_start = j;
    while j < bytes.len() {
        if bytes[j] == b'"' {
            let mut k = j + 1;
            let mut matched = 0usize;
            while matched < hashes && k < bytes.len() && bytes[k] == b'#' {
                matched += 1;
                k += 1;
            }
            if matched == hashes {
                let s = String::from_utf8_lossy(&bytes[content_start..j]).into_owned();
                return Some((k, s));
            }
        }
        j += 1;
    }
    Some((bytes.len(), String::new()))
}

fn parse_quoted_string(src: &str, bytes: &[u8], open_quote: usize) -> (usize, String) {
    let mut j = open_quote + 1;
    let mut out = String::new();
    while j < bytes.len() {
        let b = bytes[j];
        if b == b'\\' && j + 1 < bytes.len() {
            let esc = bytes[j + 1];
            match esc {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                _ => out.push(esc as char),
            }
            j += 2;
            continue;
        }
        if b == b'"' {
            return (j + 1, out);
        }
        if let Some(c) = src[j..].chars().next() {
            out.push(c);
            j += c.len_utf8();
        } else {
            j += 1;
        }
    }
    (bytes.len(), out)
}

fn skip_char_literal(src: &str, bytes: &[u8], open_quote: usize) -> Option<usize> {
    let j = open_quote + 1;
    if j >= bytes.len() {
        return None;
    }
    if bytes[j] == b'\\' {
        let mut k = j + 1;
        if k < bytes.len() {
            k += 1;
        }
        while k < bytes.len() && bytes[k] != b'\'' && bytes[k] != b'\n' {
            k += 1;
        }
        if k < bytes.len() && bytes[k] == b'\'' {
            return Some(k + 1);
        }
        return None;
    }
    let ch = src[j..].chars().next()?;
    let after = j + ch.len_utf8();
    if after < bytes.len() && bytes[after] == b'\'' {
        Some(after + 1)
    } else {
        None
    }
}

pub(super) fn tokenize(src: &str) -> Vec<Token> {
    let bytes = src.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if (b == b'b' || b == b'c') && i + 1 < bytes.len() && bytes[i + 1] == b'r' {
            if let Some((next, _)) = parse_raw_string(bytes, i + 2) {
                tokens.push(Token::OtherLit);
                i = next;
                continue;
            }
        }
        if b == b'r' {
            if let Some((next, s)) = parse_raw_string(bytes, i + 1) {
                tokens.push(Token::Str(s));
                i = next;
                continue;
            }
            if i + 2 < bytes.len() && bytes[i + 1] == b'#' && is_ident_start(bytes[i + 2]) {
                let start = i + 2;
                let mut end = start + 1;
                while end < bytes.len() && is_ident_continue(bytes[end]) {
                    end += 1;
                }
                tokens.push(Token::RawIdent(src[start..end].to_string()));
                i = end;
                continue;
            }
        }
        if (b == b'b' || b == b'c') && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
            let (next, _) = parse_quoted_string(src, bytes, i + 1);
            tokens.push(Token::OtherLit);
            i = next;
            continue;
        }
        if b == b'b' && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
            if let Some(next) = skip_char_literal(src, bytes, i + 1) {
                tokens.push(Token::OtherLit);
                i = next;
                continue;
            }
        }
        if b == b'"' {
            let (next, s) = parse_quoted_string(src, bytes, i);
            tokens.push(Token::Str(s));
            i = next;
            continue;
        }
        if b == b'\'' {
            if let Some(next) = skip_char_literal(src, bytes, i) {
                tokens.push(Token::OtherLit);
                i = next;
            } else {
                i += 1;
                while i < bytes.len() && is_ident_continue(bytes[i]) {
                    i += 1;
                }
                tokens.push(Token::Other);
            }
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            tokens.push(Token::Ident(src[start..i].to_string()));
            continue;
        }
        if i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if (b == b'-' && next == b'>')
                || (b == b'=' && next == b'>')
                || (b == b'>' && next == b'=')
            {
                tokens.push(Token::Other);
                i += 2;
                continue;
            }
        }
        tokens.push(match b {
            b'#' => Token::Pound,
            b'!' => Token::Bang,
            b'[' => Token::LBracket,
            b']' => Token::RBracket,
            b'{' => Token::LBrace,
            b'}' => Token::RBrace,
            b'(' => Token::LParen,
            b')' => Token::RParen,
            b'<' => Token::LAngle,
            b'>' => Token::RAngle,
            b';' => Token::Semi,
            b',' => Token::Comma,
            b'=' => Token::Eq,
            _ => Token::Other,
        });
        i += 1;
    }
    tokens
}
