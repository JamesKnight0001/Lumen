//! `net.tls_*` under `lumen run`. `runtime/lumen_rt/net_tls.c` does the same for
//! native programs.

use super::os_net::tcp_connect_any;
use super::ws_tls::TlsStream;
use std::sync::{Mutex, OnceLock};

fn table() -> &'static Mutex<Vec<Option<TlsStream>>> {
    static T: OnceLock<Mutex<Vec<Option<TlsStream>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(vec![None]))
}

fn with<R>(h: i64, act: impl FnOnce(&mut TlsStream) -> R) -> Option<R> {
    let mut table = table().lock().unwrap();
    table.get_mut(usize::try_from(h).ok()?)?.as_mut().map(act)
}

pub(crate) fn connect(host: &str, port: i64) -> i64 {
    let Some(sock) = tcp_connect_any(host, port as u16) else { return -1 };
    // On Windows it trusts the authorities of the system alone (decision 0035).
    let Ok(stream) = TlsStream::over(sock, host, false) else { return -1 };
    let mut table = table().lock().unwrap();
    let at = match table.iter().skip(1).position(Option::is_none) {
        Some(free) => free + 1,
        None => {
            table.push(None);
            table.len() - 1
        }
    };
    table[at] = Some(stream);
    at as i64
}

pub(crate) fn send(h: i64, data: &[u8]) -> i64 {
    if with(h, |s| s.send(data)) == Some(true) { data.len() as i64 } else { -1 }
}

/// Waits for up to `most` bytes. None at the end of the connection.
pub(crate) fn recv(h: i64, most: i64) -> Vec<u8> {
    with(h, |s| s.recv_some(most.clamp(0, 1 << 20) as usize)).unwrap_or_default()
}

pub(crate) fn close(h: i64) {
    let closed = usize::try_from(h).ok().and_then(|h| table().lock().unwrap().get_mut(h).and_then(Option::take));
    drop(closed);
}
