//! Bodies sent with `Transfer-Encoding: chunked`, decoded while they arrive.
//! `web.c` in the runtime has the same steps for native programs.

/// Room for what is not data: extensions after a size, and trailers.
const MAX_EXTRA: usize = 262_144;

#[derive(Clone, Copy)]
enum State {
    Size,
    Extension,
    SizeEnd,
    Data,
    DataCr,
    DataLf,
    /// In a trailer line; whether it has a character yet.
    Trailer(bool),
    TrailerEnd(bool),
    Done,
}

pub struct Decoder {
    state: State,
    size: usize,
    digits: usize,
    extra: usize,
    limit: usize,
    pub body: Vec<u8>,
}

impl Decoder {
    /// A decoder that refuses a body of more than `limit` bytes.
    pub fn new(limit: usize) -> Self {
        Decoder {
            state: State::Size,
            size: 0,
            digits: 0,
            extra: 0,
            limit,
            body: Vec::new(),
        }
    }

    /// Take the next bytes from the connection. `Some(true)` at the end of the
    /// body; what follows it is ignored. `None` if the body is not well formed
    /// or too large.
    pub fn feed(&mut self, mut input: &[u8]) -> Option<bool> {
        while let Some((&c, rest)) = input.split_first() {
            let next = match self.state {
                State::Done => return Some(true),
                State::Data => {
                    let n = self.size.min(input.len());
                    self.body.extend_from_slice(&input[..n]);
                    self.size -= n;
                    input = &input[n..];
                    if self.size == 0 {
                        self.state = State::DataCr;
                    }
                    continue;
                }
                State::Size if c.is_ascii_hexdigit() => {
                    self.size = self.size * 16 + (c as char).to_digit(16)? as usize;
                    self.digits += 1;
                    if self.digits > 16 || self.size > self.limit - self.body.len() {
                        return None;
                    }
                    State::Size
                }
                State::Size if self.digits == 0 => return None,
                State::Size | State::Extension => match c {
                    b'\r' => State::SizeEnd,
                    b';' | b' ' | b'\t' => State::Extension,
                    b'\n' => return None,
                    _ if matches!(self.state, State::Extension) => State::Extension,
                    _ => return None,
                },
                State::SizeEnd if c == b'\n' => {
                    self.digits = 0;
                    if self.size == 0 {
                        State::Trailer(false)
                    } else {
                        State::Data
                    }
                }
                State::DataCr if c == b'\r' => State::DataLf,
                State::DataLf if c == b'\n' => State::Size,
                State::Trailer(some) => match c {
                    b'\r' => State::TrailerEnd(some),
                    b'\n' => return None,
                    _ => State::Trailer(true),
                },
                State::TrailerEnd(some) if c == b'\n' => {
                    if some {
                        State::Trailer(false)
                    } else {
                        State::Done
                    }
                }
                _ => return None,
            };
            if matches!(next, State::Extension | State::Trailer(_)) {
                self.extra += 1;
                if self.extra > MAX_EXTRA {
                    return None;
                }
            }
            self.state = next;
            input = rest;
        }
        Some(matches!(self.state, State::Done))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(limit: usize, parts: &[&[u8]]) -> Option<(bool, Vec<u8>)> {
        let mut d = Decoder::new(limit);
        let mut done = false;
        for part in parts {
            done = d.feed(part)?;
        }
        Some((done, d.body))
    }

    #[test]
    fn a_body_can_arrive_in_any_pieces() {
        let all = b"3;a=b\r\nabc\r\n0a\r\n0123456789\r\n0\r\nX: y\r\n\r\nrest";
        for size in 1..all.len() {
            let parts: Vec<&[u8]> = all.chunks(size).collect();
            let (done, body) = decode(13, &parts).expect("well formed");
            assert!(done);
            assert_eq!(body, b"abc0123456789");
        }
    }

    #[test]
    fn sizes_and_extras_have_limits() {
        assert!(decode(12, &[b"3\r\nabc\r\na\r\n"]).is_none());
        assert!(decode(100, &[b"ffffffffffffffff"]).is_none());
        assert!(decode(100, &[b"0000000000000000000"]).is_none());
        let long = vec![b'x'; MAX_EXTRA + 1];
        assert!(decode(100, &[b"1;", &long]).is_none());
        assert!(decode(100, &[b"0\r\n", &long]).is_none());
        assert_eq!(decode(100, &[b"1\r\na"]), Some((false, b"a".to_vec())));
    }
}
