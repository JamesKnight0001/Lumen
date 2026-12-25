//! TLS under a WebSocket (`wss://`) and `net.tls_*`. `runtime/lumen_rt/ws_tls.c` does the same
//! for native programs, with the same messages.

use super::os_net::{closesocket, Socket, TlsSession};

pub(super) enum Refusal {
    #[cfg_attr(windows, allow(dead_code))]
    NoLibrary,
    NoTls,
    Untrusted,
    WrongName,
    WrongDate,
    Refused,
}

impl Refusal {
    fn text(&self, host: &str) -> String {
        match self {
            Refusal::NoLibrary => {
                "ws.connect: a wss:// address needs the OpenSSL library (libssl), which is not installed".into()
            }
            Refusal::Untrusted => format!(
                "ws.connect: the certificate of {host} is not signed by an authority that this computer trusts; \
                 SSL_CERT_FILE can name a PEM file with a private authority"
            ),
            Refusal::WrongName => format!(
                "ws.connect: the certificate of the server is not for {host}; use a name that is in the certificate"
            ),
            Refusal::WrongDate => format!(
                "ws.connect: the certificate of {host} has expired or is not valid yet; \
                 renew it, or set the clock of this computer"
            ),
            Refusal::Refused => format!("ws.connect: the certificate of {host} is not valid for a server"),
            Refusal::NoTls => format!(
                "ws.connect: the TLS handshake with {host} failed; does the server use TLS on this port?"
            ),
        }
    }
}

#[cfg(windows)]
fn refusal(error: i32) -> Refusal {
    match error as u32 {
        0x8009_0325 | 0x800B_0109 | 0x800B_010A | 0x800B_0112 => Refusal::Untrusted,
        0x8009_0322 | 0x800B_010F => Refusal::WrongName,
        0x8009_0328 | 0x800B_0101 | 0x800B_0102 => Refusal::WrongDate,
        // The other errors about certificates: CERT_E_* and CRYPT_E_REVOKED on.
        0x8009_0327 | 0x8009_0349 | 0x800B_0100..=0x800B_01FF | 0x8009_2000..=0x8009_20FF => Refusal::Refused,
        _ => Refusal::NoTls,
    }
}

#[cfg(unix)]
fn refusal(error: super::unix::TlsError) -> Refusal {
    use super::unix::TlsError;
    match error {
        TlsError::NoLibrary => Refusal::NoLibrary,
        TlsError::Setup(_) | TlsError::Handshake(0) => Refusal::NoTls,
        // X509_V_ERR_*
        TlsError::Handshake(2 | 18 | 19 | 20 | 21 | 27) => Refusal::Untrusted,
        TlsError::Handshake(62 | 64) => Refusal::WrongName,
        TlsError::Handshake(9 | 10) => Refusal::WrongDate,
        TlsError::Handshake(_) => Refusal::Refused,
    }
}

pub(super) struct TlsStream {
    /// Only `drop` takes it.
    session: Option<TlsSession>,
    /// What arrived and was not asked for yet, from `at` on.
    plain: Vec<u8>,
    at: usize,
    ended: bool,
}

impl TlsStream {
    /// TLS over the connected `sock` with the checked server `host`. It takes
    /// the socket and closes it if the server cannot be trusted. `private` is
    /// for `TlsSession::open`.
    pub(super) fn over(sock: Socket, host: &str, private: bool) -> Result<TlsStream, Refusal> {
        match TlsSession::open(sock, host, private) {
            Ok(session) => Ok(TlsStream { session: Some(session), plain: Vec::new(), at: 0, ended: false }),
            Err(error) => {
                unsafe { closesocket(sock) };
                Err(refusal(error))
            }
        }
    }

    /// The same for a WebSocket. The error says why the server cannot be trusted.
    pub(super) fn open(sock: Socket, host: &str) -> Result<TlsStream, String> {
        TlsStream::over(sock, host, true).map_err(|refusal| refusal.text(host))
    }

    pub(super) fn send(&mut self, data: &[u8]) -> bool {
        self.session.as_mut().is_some_and(|s| s.send(data))
    }

    /// Waits for up to `most` bytes. None at the end of the connection.
    pub(super) fn recv_some(&mut self, most: usize) -> Vec<u8> {
        // A record may be empty, which is not the end.
        while most > 0 && self.at == self.plain.len() && !self.ended {
            let record = self.session.as_mut().and_then(TlsSession::recv_record);
            self.ended = record.is_none();
            self.plain = record.unwrap_or_default();
            self.at = 0;
        }
        let end = self.plain.len().min(self.at.saturating_add(most));
        let some = self.plain[self.at..end].to_vec();
        self.at = end;
        some
    }

    pub(super) fn recv_exact(&mut self, need: usize) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        while out.len() < need {
            let some = self.recv_some(need - out.len());
            if some.is_empty() {
                return None;
            }
            out.extend(some);
        }
        Some(out)
    }

    /// Whether the server accepts the handshake of a WebSocket.
    pub(super) fn accepted(&mut self, key: &str) -> bool {
        answer_accepts(key, || self.recv_exact(1))
    }
}

/// Reads the answer to the handshake of a WebSocket, and nothing after it: the
/// server may have sent messages already. `next` receives one byte. Returns
/// whether the server accepts.
pub(super) fn answer_accepts(key: &str, mut next: impl FnMut() -> Option<Vec<u8>>) -> bool {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        match next() {
            Some(byte) if head.len() < 16383 => head.extend(byte),
            _ => return false,
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.split("\r\n");
    lines.next().is_some_and(|status| status.starts_with("HTTP/1.1 101"))
        && lines
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-accept"))
            .is_some_and(|(_, value)| value.trim() == key)
}

impl Drop for TlsStream {
    fn drop(&mut self) {
        if let Some(mut session) = self.session.take() {
            if !self.ended {
                session.goodbye();
            }
            session.close();
        }
    }
}
