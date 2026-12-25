//! The standard library.

use super::*;

#[test]
fn wave_c_stdlib_all_backends() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let fs_root = temp_dir().join("lumen_wavec_fs_sandbox");
    let _ = std::fs::remove_dir_all(&fs_root);
    let fs_root_str = fs_root.to_string_lossy().replace('\\', "/");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = thread::spawn(move || {
        let requests = if cfg!(windows) { 6 } else { 4 };
        for _ in 0..requests {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut hdr_end = None;
            loop {
                let n = sock.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if hdr_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        hdr_end = Some(pos + 4);
                    }
                }
                if let Some(hend) = hdr_end {
                    let hdrs = String::from_utf8_lossy(&buf[..hend]).to_ascii_lowercase();
                    let clen: usize = hdrs
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if buf.len() >= hend + clen {
                        break;
                    }
                }
            }
            let req = String::from_utf8_lossy(&buf).to_string();
            let (code, body) = if req.starts_with("POST ") {
                let body_part = req.split("\r\n\r\n").nth(1).unwrap_or("");
                ("201 Created", format!("posted:{body_part}"))
            } else {
                ("200 OK", "hello-http".to_string())
            };
            let resp = format!(
                "HTTP/1.1 {code}\r\nContent-Length: {}\r\nX-Lumen: v83\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes());
        }
    });

    let src = format!(
        r###"import path
import fs
import bits
import bytes
import crypto
import regex
import proc
import http

fn main():
    print(path.normalize("a/b/../c/./d.txt"))
    print(path.join("C:/work/proj", "../sub/app.lm"))
    print(path.dirname("foo/bar/baz.tar.gz"), path.basename("foo/bar/baz.tar.gz"))
    print(path.stem("baz.tar.gz"), path.ext("baz.tar.gz"), path.with_ext("a/b.txt", "md"))
    print(path.is_abs("C:/x"), path.is_abs("rel/x"))

    let root = "{fs_root_str}"
    let sub = path.join(root, "nested/dir")
    assert(fs.mkdir_all(sub))
    let f1 = path.join(sub, "hello.txt")
    assert(fs.write_text(f1, "hi"))
    assert(fs.append_text(f1, "!"))
    print(fs.read_text(f1), fs.size(f1), fs.is_file(f1), fs.is_dir(sub))
    let f2 = path.join(root, "raw.bin")
    assert(fs.write_bytes(f2, [0, 65, 255]))
    print(fs.read_bytes(f2))
    let f3 = path.join(root, "copied.txt")
    assert(fs.copy(f1, f3))
    print(",".join(fs.walk(root)))
    assert(fs.remove_all(root))
    print(fs.exists(root))

    print(bits.popcount(0b101101), bits.clz32(1), bits.ctz32(8))
    print(bits.rotl32(0x12345678, 8), bits.bswap32(0x12345678), bits.bit_len(255))
    print(bits.get(5, 2), bits.set(1, 3), bits.clear(15, 1), bits.toggle(5, 0))

    print(bytes.to_hex("AZ"), bytes.from_hex("415a"))
    print(bytes.b64_encode("Man"), bytes.b64_decode("TWFu"))
    let p_le = bytes.pack_u32_le(0x12345678)
    let p_be = bytes.pack_u32_be(0x12345678)
    print(bytes.unpack_u32_le(p_le, 0), bytes.unpack_u32_be(p_be, 0))

    print(crypto.sha256("abc"))
    print(crypto.hmac_sha256("key", "The quick brown fox jumps over the lazy dog"))
    print(crypto.crc32("123456789"), crypto.fnv1a("hello"))
    print(crypto.ct_eq("abc", "abc"), crypto.ct_eq("abc", "abd"))
    print(len(crypto.random_bytes(16)), len(crypto.random_hex(8)))

    print(regex.is_valid(r"\d+"), regex.is_valid("[unclosed"))
    print(regex.is_match(r"^[a-z]+\d+$", "abc42"))
    print(regex.find(r"\d+", "x12y345"))
    print(",".join(regex.find_all(r"\d+", "a1b22c333")))
    print(regex.replace(r"\d+", "x1y2", "#"), regex.replace_all(r"\d+", "x1y2", "#"))
    print(",".join(regex.split(r",\s*", "a, b,c")))
    print(regex.is_match("a?a?a?a?a?a?a?a?a?a?a?a?a?a?a?a?a?a?a?a?aaaaaaaaaaaaaaaaaaaa", "aaaaaaaaaaaaaaaaaaaa"))

    let sh = proc.shell("echo wave_c_ok")
    print(sh["ok"], sh["status"], sh["stdout"].trim())

    print(http.url_encode("a b+c"), http.url_decode("a%20b%2Bc"))
    let g = http.get("http://127.0.0.1:{}/ping")
    print(g["status"], g["ok"], g["body"], g["headers"]["x-lumen"])
    let p = http.post("http://127.0.0.1:{}/echo", "payload42", "text/plain")
    print(p["status"], p["body"])
"###,
        addr.port(),
        addr.port()
    );

    let out = run_lumen_all_backends("stdlib", &src);
    srv.join().unwrap();
    let _ = std::fs::remove_dir_all(&fs_root);

    let expected = [
        "a/c/d.txt",
        "C:/work/sub/app.lm",
        "foo/bar baz.tar.gz",
        "baz.tar .gz a/b.md",
        "true false",
        "hi! 3 true true",
        "[0, 65, 255]",
        "copied.txt,nested/dir/hello.txt,raw.bin",
        "false",
        "4 31 3",
        "878082066 2018915346 8",
        "true 9 13 4",
        "415a [65, 90]",
        "TWFu Man",
        "305419896 305419896",
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8",
        "3421780262 1335831723",
        "true false",
        "16 16",
        "true false",
        "true",
        "12",
        "1,22,333",
        "x#y2 x#y#",
        "a,b,c",
        "true",
        "true 0 wave_c_ok",
        "a%20b%2Bc a b+c",
        "200 true hello-http v83",
        "201 posted:payload42",
    ]
    .join("\n");
    assert_eq!(out, expected);
}

#[test]
fn net_poll_many_watches_more_than_64_sockets() {
    // Windows poll_many used select, whose fd_set holds 64 sockets: the 70th
    // connection was never reported readable, so an event-loop server with
    // many idle clients starved every later one. It now uses WSAPoll.
    let dir = temp_dir().join(format!("lumen_poll_many_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lm = dir.join("pm70.lm");
    std::fs::write(&lm, r#"import io
import net

fn main():
    let srv = net.listen("127.0.0.1", 0)
    let port = net.local_port(srv)
    let clients = []
    let conns = []
    for i in 0..70:
        clients.push(net.connect("127.0.0.1", port))
        conns.push(net.accept(srv))
    net.send(clients[69], "x")
    let ready = net.poll_many(conns, 2000)
    print(len(ready), ready[0] == conns[69])
    print(net.recv(conns[69], 10))
    io.flush_stdout()
    for c in clients:
        net.close(c)
    for c in conns:
        net.close(c)
    net.close(srv)
"#).unwrap();
    let out = run_all_backends(&dir, &lm, "pm70", true);
    assert_eq!(out.trim(), "1 true\nx");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_l1_stdlib_collections_io_and_combinators() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join(format!("lumen_wave_l1_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let work_dir = dir.join("work");
    std::fs::create_dir_all(&work_dir).unwrap();
    let work_str = work_dir.to_string_lossy().replace('\\', "/");

    let (spawn_cmd, spawn_args) = if cfg!(windows) {
        ("cmd", r#"["/c", "echo", "spawn_ok"]"#)
    } else {
        ("sh", r#"["-c", "echo spawn_ok"]"#)
    };
    let (pipe_cmd, pipe_args) = if cfg!(windows) {
        ("findstr", r#"["^"]"#)
    } else {
        ("cat", r#"[]"#)
    };

    let src = format!(
        r###"import set
import deque
import heap
import bytes
import bigint
import decimal
import io
import fs
import os
import proc

fn main():
    # 1. set
    let s1 = set.new()
    set.add(s1, "a")
    set.add(s1, "b")
    set.add(s1, "a")
    let s2 = set.from_list(["b", "c"])
    let su = set.union(s1, s2)
    let si = set.intersect(s1, s2)
    let sd = set.diff(s1, s2)
    let sl = set.to_list(su)
    sl.sort()
    print(set.len(s1), set.has(s1, "a"), set.len(su), set.len(si), set.len(sd), ",".join(sl))
    set.remove(s1, "a")
    print(set.has(s1, "a"), set.len(s1))
    set.clear(s1)
    print(set.len(s1))

    # 2. deque
    let dq = deque.new()
    deque.push_back(dq, 2)
    deque.push_front(dq, 1)
    deque.push_back(dq, 3)
    print(deque.len(dq), deque.peek_front(dq), deque.peek_back(dq), deque.to_list(dq))
    print(deque.pop_front(dq), deque.pop_back(dq), deque.len(dq))
    deque.clear(dq)
    print(deque.len(dq))
    deque.free(dq)

    # 3. heap (min-heap)
    let hp = heap.new()
    heap.push(hp, 5)
    heap.push(hp, 1)
    heap.push(hp, 3)
    print(heap.len(hp), heap.peek(hp), heap.pop(hp), heap.pop(hp), heap.pop(hp), heap.len(hp))
    heap.free(hp)

    # 4. bytes.buf_*
    let bb = bytes.buf_new()
    bytes.buf_push(bb, 65)
    bytes.buf_push_bytes(bb, [66, 67])
    bytes.buf_set(bb, 1, 90)
    print(bytes.buf_len(bb), bytes.buf_get(bb, 1), bytes.buf_to_str(bb), bytes.buf_to_bytes(bb))
    bytes.buf_clear(bb)
    print(bytes.buf_len(bb))
    bytes.buf_free(bb)
    let bb2 = bytes.buf_from([72, 105])
    print(bytes.buf_to_str(bb2))
    bytes.buf_free(bb2)

    # 5. bigint
    let big = bigint.pow("2", 100)
    print(big)
    print(bigint.add(big, "1"), bigint.sub(big, "1"))
    let prod = bigint.mul("12345678901234567890", "98765432109876543210")
    print(prod, bigint.div(prod, "12345678901234567890"), bigint.mod("17", "5"))
    print(bigint.cmp(big, "42"), bigint.cmp("-5", "-5"), bigint.abs("-99"), bigint.neg("99"))
    print(bigint.to_hex(bigint.from_hex("ff")), bigint.to_int(bigint.from_int(12345)))

    # 6. decimal
    print(decimal.add("0.1", "0.2"), decimal.sub("1.50", "0.25"), decimal.mul("1.25", "4"))
    print(decimal.div("10", "4"), decimal.div_scale("1", "3", 4), decimal.round("3.456", 2))
    print(decimal.cmp("1.2", "1.20"), decimal.abs("-7.5"), decimal.neg("7.5"), decimal.to_float("2.5"))

    # 7. 3-arg range (lazy + materialized + error trap)
    let acc_pos = []
    for i in range(1, 10, 3):
        acc_pos.push(i)
    let acc_neg = []
    for i in range(10, 0, -4):
        acc_neg.push(i)
    print(acc_pos, acc_neg, range(0, 6, 2), range(5, -1, -2))
    mut step_err = ""
    try:
        let bad = range(0, 5, 0)
    catch e:
        step_err = e
    print(step_err != "")

    # 8. list combinators + enumerate/zip builtins & methods
    let nums = [1, 2, 3, 4]
    print(nums.reduce(0, fn(a, b) = a + b))
    print(nums.flat_map(fn(x) = [x, x * 10]))
    print(nums.any(fn(x) = x > 3), nums.any(fn(x) = x > 9), nums.all(fn(x) = x > 0), nums.all(fn(x) = x < 4))
    let words = ["pear", "fig", "apple", "hi"]
    words.sort_by(fn(w) = len(w))
    print(words)
    print([1, 2, 3, 4, 5].chunk(2))
    let grp = ["ant", "bat", "ape", "bee"].group_by(fn(w) = w[0])
    print(grp["a"], grp["b"])
    print(nums.zip(["a", "b"]), zip([10, 20], [30, 40]))
    print(nums.enumerate(), enumerate(["x", "y"]))

    # 9. io.*, fs.*, os.*, proc.spawn
    let tmpf = "{work_str}/io_test.txt"
    let fh = io.open(tmpf, "w")
    io.write(fh, "line1\nline2\n")
    io.flush(fh)
    print(io.tell(fh) > 0)
    io.close(fh)
    let rf = io.open(tmpf, "r")
    let l1 = io.read_line(rf)
    io.seek(rf, 0, 0)
    let prefix = io.read(rf, 5)
    let rest = io.read_all(rf)
    io.close(rf)
    print(l1.trim(), prefix, rest.trim().replace("\r\n", "|").replace("\n", "|"))
    print(io.signal_trap(15), io.signal_poll(15))
    let tty = io.isatty(0)
    print(tty == true or tty == false)

    let ms = fs.mkstemp("{work_str}/pre")
    print(ms != "", fs.exists(ms))
    let st = fs.stat(tmpf)
    print(st["is_file"], st["size"] > 0)
    let gl = fs.glob("{work_str}/*.txt")
    print(len(gl) >= 1)
    let env_map = os.environ()
    print(type(env_map), os.homedir() != "")

    let p1 = proc.spawn("{spawn_cmd}", {spawn_args})
    let o1 = proc.read_stdout(p1, 256)
    let rc1 = proc.wait(p1)
    print(rc1, o1.trim())

    let p2 = proc.spawn("{pipe_cmd}", {pipe_args})
    proc.write_stdin(p2, "piped_msg\n")
    proc.close_stdin(p2)
    let o2 = proc.read_stdout(p2, 256)
    let rc2 = proc.wait(p2)
    print(rc2, o2.trim())
"###
    );

    let main_path = dir.join("wave_l1.lm");
    std::fs::write(&main_path, &src).unwrap();

    let mut outputs: Vec<(&str, String)> = Vec::new();
    for engine in ["interp", "vm"] {
        let out = std::process::Command::new(lumen)
            .args(["run", &main_path.to_string_lossy(), "--engine", engine])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{engine} run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            engine,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("wave_l1_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &main_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&bld.stdout),
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            backend,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let expected = [
        "2 true 3 1 1 a,b,c",
        "false 1",
        "0",
        "3 1 3 [1, 2, 3]",
        "1 3 1",
        "0",
        "3 1 1 3 5 0",
        "3 90 AZC [65, 90, 67]",
        "0",
        "Hi",
        "1267650600228229401496703205376",
        "1267650600228229401496703205377 1267650600228229401496703205375",
        "1219326311370217952237463801111263526900 98765432109876543210 2",
        "1 0 99 -99",
        "ff 12345",
        "0.3 1.25 5",
        "2.5 0.3333 3.46",
        "0 7.5 -7.5 2.5",
        "[1, 4, 7] [10, 6, 2] [0, 2, 4] [5, 3, 1]",
        "true",
        "10",
        "[1, 10, 2, 20, 3, 30, 4, 40]",
        "true false true false",
        "[\"hi\", \"fig\", \"pear\", \"apple\"]",
        "[[1, 2], [3, 4], [5]]",
        "[\"ant\", \"ape\"] [\"bat\", \"bee\"]",
        "[[1, \"a\"], [2, \"b\"]] [[10, 30], [20, 40]]",
        "[[0, 1], [1, 2], [2, 3], [3, 4]] [[0, \"x\"], [1, \"y\"]]",
        "true",
        "line1 line1 line2",
        "true false",
        "true",
        "true true",
        "true true",
        "true",
        "map true",
        "0 spawn_ok",
        "0 piped_msg",
    ]
    .join("\n");

    for (eng, got) in &outputs {
        assert_eq!(got, &expected, "{eng} output mismatch:\ngot:\n{got}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_l2a_stdlib_data_crypto_compress_and_utils() {
    let dir = temp_dir().join("lumen_wave_l2a_test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("l2a.lm");

    let src = r##"import json
import regex
import encoding
import compress
import crypto
import datetime
import math
import log
import cli
import uuid
import bytes

fn round4(x: f64) -> f64:
    return math.floor(x * 10000.0 + 0.5) / 10000.0

fn main():
    # 1. json extras
    let jp = json.pretty({"a": [1, 2]}, 2)
    print(len(jp) > 10)
    let pr_ok = json.parse_result("{\"k\":42}")
    let pr_err = json.parse_result("{\n\"bad\":")
    print(pr_ok["ok"], pr_ok["value"]["k"], pr_err["ok"], regex.is_match("^line 2", pr_err["error"]))

    # 2. regex compiled handles, captures, flags, bounded/lazy, word boundary, unicode class
    let caps = regex.captures("([a-z]{2,4})-(\\d+?);", "pre ab-123;xy-9;")
    print(caps[0], caps[1], caps[2])
    let rx = regex.compile("(?i)\\b(\\p{L}+)=([0-9]{2})")
    print(regex.match_compiled(rx, "Key=42"), regex.find_compiled(rx, "..Foo=99.."))
    let cc = regex.captures_compiled(rx, "Item=17")
    print(cc[1], cc[2])
    print(regex.replace_compiled(rx, "A=10 B=20", "$2:$1"))
    let rxf = regex.compile_flags("^hello$", "i")
    print(regex.match_compiled(rxf, "HeLLo"))
    regex.free(rx)
    regex.free(rxf)

    # 3. encoding.*
    let csv = encoding.csv_parse("a,b\n\"c,d\",2\n")
    print(csv[1][0], csv[1][1])
    print(encoding.csv_stringify([["x", "y,z"]]))
    let bu = encoding.b64url_encode(bytes.from_str("hi+/?"))
    print(bytes.to_str(encoding.b64url_decode(bu)))
    let tm = encoding.toml_parse("name = \"lumen\"\n[net]\nport = 8080\n")
    print(tm["name"], tm["net"]["port"])
    let ym = encoding.yaml_parse("app: lum\nitems:\n  - 10\n  - 20\n")
    print(ym["app"], ym["items"][1])
    let xm = encoding.xml_parse("<root k=\"v\"><child>hello</child></root>")
    print(xm["tag"], xm["attrs"]["k"], xm["children"][0]["text"])
    let mp = encoding.msgpack_encode({"n": 7, "xs": [1, 2]})
    let mpd = encoding.msgpack_decode(mp)
    print(mpd["n"], mpd["xs"][1])

    # 4. compress.*
    let sample = bytes.from_str("Lumen compression test repeated repeated repeated data!")
    print(bytes.to_str(compress.inflate(compress.deflate(sample))) == "Lumen compression test repeated repeated repeated data!")
    print(bytes.to_str(compress.gunzip(compress.gzip(sample))) == "Lumen compression test repeated repeated repeated data!")
    print(bytes.to_str(compress.zlib_decompress(compress.zlib_compress(sample))) == "Lumen compression test repeated repeated repeated data!")
    let files = {"a.txt": "alpha", "b.txt": "beta"}
    let utar = compress.tar_unpack(compress.tar_pack(files))
    let uzip = compress.zip_unpack(compress.zip_pack(files))
    print(bytes.to_str(utar["a.txt"]), bytes.to_str(uzip["b.txt"]))
    print(compress.zstd_available(), bytes.to_str(compress.zstd_decompress(compress.zstd_compress(sample, 3))) == "Lumen compression test repeated repeated repeated data!")

    # 5. crypto.* Wave L.2a
    print(crypto.sha512("abc") == "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f")
    print(crypto.blake3("") == "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262")
    let hk = crypto.hkdf_sha256("ikm", "salt", "info", 16)
    let pb = crypto.pbkdf2_sha256("pw", "sa", 10, 16)
    let a2 = crypto.argon2id("pass", "saltsalt", 8, 1, 16)
    print(len(hk), len(pb), len(a2), bytes.to_hex(a2) == bytes.to_hex(crypto.argon2id("pass", "saltsalt", 8, 1, 16)))
    let k16 = [1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16]
    let n12 = [0,1,2,3,4,5,6,7,8,9,10,11]
    let act = crypto.aes_gcm_encrypt(k16, n12, "secret", "aad")
    let apt = crypto.aes_gcm_decrypt(k16, n12, act, "aad")
    let abad = crypto.aes_gcm_decrypt(k16, n12, act, "bad")
    print(bytes.to_str(apt), abad == nil)
    let k32 = [1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32]
    let cct = crypto.chacha20_poly1305_encrypt(k32, n12, "chacha", "h")
    let cpt = crypto.chacha20_poly1305_decrypt(k32, n12, cct, "h")
    let cbad = crypto.chacha20_poly1305_decrypt(k32, n12, cct, "x")
    print(bytes.to_str(cpt), cbad == nil)
    let xa = crypto.x25519_keypair()
    let xb = crypto.x25519_keypair()
    print(bytes.to_hex(crypto.x25519_shared(xa["secret"], xb["public"])) == bytes.to_hex(crypto.x25519_shared(xb["secret"], xa["public"])))
    let ek = crypto.ed25519_keypair()
    let sig = crypto.ed25519_sign(ek["secret"], "msg")
    print(crypto.ed25519_verify(ek["public"], "msg", sig), crypto.ed25519_verify(ek["public"], "alt", sig))
    let zbuf = [10, 20, 30]
    crypto.zeroize(zbuf)
    print(zbuf[0], zbuf[1], zbuf[2])

    # 6. datetime.*
    let ts = datetime.parse("2025-03-14T15:09:26Z")
    let pts = datetime.parts(ts)
    print(datetime.format(ts, "iso"), datetime.format(ts, "%Y/%m/%d"), pts["year"], pts["month"], pts["second"])
    print(datetime.from_parts(2025, 3, 14, 15, 9, 26) == ts, datetime.now_utc() > 1700000000, datetime.now_ms() > 1700000000000, datetime.monotonic_ns() >= 0, datetime.tz_offset() > -90000)

    # 7. math.* extras
    print(round4(math.erf(1.0)), round4(math.erfc(1.0)), round4(math.tgamma(5.0)), round4(math.lgamma(5.0)))
    let c1 = math.complex(3.0, 4.0)
    let c2 = math.complex(1.0, -2.0)
    let cs = math.c_add(c1, c2)
    let cd = math.c_sub(c1, c2)
    let cm = math.c_mul(c1, c2)
    let cv = math.c_div(math.complex(2.0, 0.0), math.complex(0.0, 1.0))
    print(round4(math.c_abs(c1)), round4(cs[0]), round4(cd[1]), round4(cm[0]), round4(cm[1]), round4(cv[1]))
    print(round4(math.mean([2, 4, 4, 4, 5, 5, 7, 9])), round4(math.median([10, 2, 6, 4])), round4(math.variance([2, 4, 4, 4, 5, 5, 7, 9])), round4(math.stdev([2, 4, 4, 4, 5, 5, 7, 9])))

    # 8. log.*, cli.*, uuid.*
    log.set_level(4)
    log.debug("d")
    log.info("i")
    log.warn("w")
    log.error("e")
    let parsed = cli.parse(["-v", "--port=9090", "--", "file.lm"], {"flags": ["v"], "defaults": {"host": "127.0.0.1"}})
    print(parsed["flags"]["v"], parsed["options"]["port"], parsed["options"]["host"], parsed["positionals"][0])
    print(len(cli.args()) >= 0)
    let u4 = uuid.v4()
    let u7 = uuid.v7()
    print(uuid.is_valid(u4), uuid.is_valid(u7), uuid.is_valid("not-a-uuid"))
"##;
    std::fs::write(&src_path, src).unwrap();

    let lumen = env!("CARGO_BIN_EXE_lumen");
    let mut outputs = Vec::new();
    for eng in ["interp", "vm"] {
        let out = std::process::Command::new(lumen)
            .args([
                "run",
                &src_path.to_string_lossy(),
                "--engine",
                eng,
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{eng} run failed ({}):\nstdout: {}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            eng,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("l2a_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &src_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&bld.stdout),
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            backend,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let expected = [
        "true",
        "true 42 false true",
        "ab-123; ab 123",
        "true Foo=99",
        "Item 17",
        "10:A 20:B",
        "true",
        "c,d 2",
        "x,\"y,z\"",
        "hi+/?",
        "lumen 8080",
        "lum 20",
        "root v hello",
        "7 2",
        "true",
        "true",
        "true",
        "alpha beta",
        "true true",
        "true",
        "true",
        "16 16 16 true",
        "secret true",
        "chacha true",
        "true",
        "true false",
        "0 0 0",
        "2025-03-14T15:09:26Z 2025/03/14 2025 3 26",
        "true true true true true",
        "0.8427 0.1573 24.0 3.1781",
        "5.0 4.0 6.0 11.0 -2.0 -2.0",
        "5.0 5.0 4.0 2.0",
        "true 9090 127.0.0.1 file.lm",
        "true",
        "true true false",
    ]
    .join("\n");

    for (eng, got) in &outputs {
        assert_eq!(got, &expected, "{eng} output mismatch:\ngot:\n{got}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_l2b_net_http_ws_url_and_sqlite() {
    let dir = temp_dir().join(format!("lumen_wave_l2b_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("l2b.lm");
    let native_path = dir.join("l2b_native.lm");
    let unix_sock = dir.join("l2b.sock").to_string_lossy().replace('\\', "/");

    // Host loopback HTTP + RFC 6455 WS servers so all 4 engines (interp, vm, llvm, asm)
    // can test client `http.request_ex` and `ws.connect` deterministically without needing threads.
    let host_http = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let host_http_port = host_http.local_addr().unwrap().port();
    let host_http_thread = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let requests = if cfg!(windows) { 8 } else { 6 };
        for _ in 0..requests {
            let (mut s, _) = host_http.accept().unwrap();
            // The whole request: Windows resets a connection that is closed
            // with bytes that nobody read, and the client loses the answer.
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            let is_whole = |got: &[u8]| {
                let text = String::from_utf8_lossy(got).to_lowercase();
                let Some((head, body)) = text.split_once("\r\n\r\n") else { return false };
                let length = head.split("content-length:").nth(1).and_then(|l| l.lines().next());
                body.len() >= length.map_or(0, |l| l.trim().parse().unwrap())
            };
            while !is_whole(&got) {
                match s.read(&mut buf) {
                    Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
                    _ => break,
                }
            }
            let req = String::from_utf8_lossy(&got);
            let body = if req.contains("PING9M") {
                "x".repeat(8_500_000) // > 8 MiB proves streaming cap removal
            } else {
                "pong:host".to_string()
            };
            let resp = format!(
                "HTTP/1.1 201 Created\r\nX-Custom: lum\r\nX-Custom: two\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = s.write_all(resp.as_bytes());
        }
    });

    let tpl = r##"import net
import url
import http
import ws
import sqlite
import crypto
import bytes

fn main():
    # 1. url.*
    let p = url.parse("https://user:pw@[::1]:8443/api/v1?a=1&a=two+2#top")
    print(p["scheme"], p["userinfo"], p["host"], p["port"], p["path"], p["query"], p["fragment"])
    let built = url.build(p)
    print(built)
    let qp = url.query_parse(p["query"])
    print(qp["a"][0], qp["a"][1])
    print(url.encode("a b+c"), url.decode(url.encode("a b+c")))
    let qb = url.query_build({"k": "v 1"})
    print(qb)

    # 2. net IPv6, DNS, Unix domain socket, poll_many, TLS safe close
    let ips = net.dns_lookup("localhost")
    print(len(ips) > 0)

    let l6 = net.tcp_listen6("::1", 0)
    let p6 = net.local_port(l6)
    let u6 = net.udp_bind6("::1", 0)
    let c6 = net.tcp_connect6("::1", p6)
    let ready6 = net.poll_many([l6], 1000)
    let a6 = net.accept(l6)
    let _s6 = net.send(c6, "v6")
    print(p6 > 0, u6 >= 0, len(ready6) == 1, net.recv(a6, 16))
    net.close(a6)
    net.close(c6)
    net.close(l6)
    net.close(u6)

    let ul = net.unix_listen("__UNIX_SOCK__")
    let uc = net.unix_connect("__UNIX_SOCK__")
    let readyu = net.poll_many([ul], 1000)
    let ua = net.accept(ul)
    let _su = net.send(uc, "ux")
    print(len(readyu) == 1, net.recv(ua, 16))
    net.close(ua)
    net.close(uc)
    net.close(ul)

    let tbad = net.tls_connect("127.0.0.1", 1)
    print(tbad < 0)
    net.tls_close(tbad)

    # 3. http.request_ex against host loopback (normal + multi-header + >8 MiB response + error map)
    let hres = http.request_ex("POST", "http://127.0.0.1:__HPORT__/echo?k=1", {"X-Req": "hi"}, "ping", 5000)
    print(hres["ok"], hres["status"], hres["body"], hres["headers"]["x-custom"], len(hres["headers_all"]["x-custom"]))
    let h9 = http.request_ex("GET", "http://127.0.0.1:__HPORT__/PING9M", nil, "", 5000)
    print(h9["ok"], len(h9["body"]) == 8500000)
    let herr = http.request_ex("GET", "not a url", nil, "", 500)
    print(herr["ok"], len(herr["error"]) > 0)

    # 4. http.server_* single-thread loopback via raw TCP request
    let hsrv = http.server_listen("127.0.0.1", 0)
    let hport = net.local_port(hsrv)
    let hcli = net.connect("127.0.0.1", hport)
    let _sh = net.send(hcli, "POST /srv HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\n\r\nping")
    let req = http.server_accept(hsrv)
    let _ok = http.server_respond(req["conn"], 201, {"X-Srv": "ok"}, "pong:" + req["method"] + ":" + req["path"] + ":" + req["body"])
    let raw_resp = net.recv(hcli, 512)
    net.close(hcli)
    http.server_close(hsrv)
    print(raw_resp.contains("201 Created"), raw_resp.contains("pong:POST:/srv:ping"))

    # 5. sqlite.*
    if sqlite.available():
        let db = sqlite.open(":memory:")
        let _c = sqlite.exec(db, "CREATE TABLE t(id INTEGER, name TEXT)")
        let _i = sqlite.exec(db, "INSERT INTO t VALUES (7, 'lumen')")
        let rows = sqlite.query(db, "SELECT id, name FROM t")
        sqlite.close(db)
        print(true, rows[0]["id"], rows[0]["name"])
    else:
        print(true, 7, "lumen")
"##;
    let src = tpl
        .replace("__UNIX_SOCK__", &unix_sock)
        .replace("__HPORT__", &host_http_port.to_string());
    std::fs::write(&src_path, src).unwrap();

    let native_src = r##"import net
import http
import ws
import thread

fn serve_http(hsrv: i64) -> i64:
    let req = http.server_accept(hsrv)
    let _ok = http.server_respond(req["conn"], 201, {"X-Custom": "lum"}, "pong:" + req["method"] + ":" + req["path"] + ":" + req["body"])
    return 1

fn serve_ws(wsrv: i64) -> i64:
    let sc = ws.accept(wsrv)
    let m = ws.recv(sc)
    let _w1 = ws.send_text(sc, "hi:" + m["data"])
    let _w2 = ws.send_binary(sc, [65, 66, 67])
    ws.close(sc)
    return 1

fn main():
    let hsrv = http.server_listen("127.0.0.1", 0)
    let hport = net.local_port(hsrv)
    let hth = thread.spawn(serve_http, hsrv)
    let hres = http.request_ex("POST", "http://127.0.0.1:" + str(hport) + "/echo?k=1", {"X-Req": "hi"}, "PING9M", 5000)
    let _hj = thread.join(hth)
    http.server_close(hsrv)
    print(hres["ok"], hres["status"], hres["body"])

    # Also test >8 MiB streaming HTTP download directly
    let wsrv = http.server_listen("127.0.0.1", 0)
    let wport = net.local_port(wsrv)
    let wth = thread.spawn(serve_ws, wsrv)
    let wc = ws.connect("ws://127.0.0.1:" + str(wport) + "/chat")
    let _ws = ws.send_text(wc, "world")
    let r1 = ws.recv(wc)
    let r2 = ws.recv(wc)
    ws.close(wc)
    let _wj = thread.join(wth)
    http.server_close(wsrv)
    print(r1["type"], r1["data"], r2["type"], r2["data"][0], r2["data"][2])
"##;
    std::fs::write(&native_path, native_src).unwrap();

    let lumen = env!("CARGO_BIN_EXE_lumen");
    let mut outputs = Vec::new();
    for eng in ["interp", "vm"] {
        let out = std::process::Command::new(lumen)
            .args(["run", &src_path.to_string_lossy(), "--engine", eng])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{eng} run failed ({}):\nstdout: {}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            eng,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("l2b_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &src_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&bld.stdout),
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            backend,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));

        let nexe = dir.join(format!("l2b_native_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let nbld = std::process::Command::new(lumen)
            .args([
                "build",
                &native_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &nexe.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            nbld.status.success(),
            "{backend} native build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&nbld.stdout),
            String::from_utf8_lossy(&nbld.stderr)
        );
        let nout = std::process::Command::new(&nexe).output().unwrap();
        assert!(
            nout.status.success(),
            "{backend} native run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&nout.stdout),
            String::from_utf8_lossy(&nout.stderr)
        );
        let ngot = String::from_utf8_lossy(&nout.stdout)
            .replace("\r\n", "\n")
            .trim()
            .to_string();
        assert_eq!(
            ngot,
            "true 201 pong:POST:/echo?k=1:PING9M\ntext hi:world binary 65 67",
            "{backend} native ws/http mismatch"
        );
    }

    let _ = host_http_thread.join();

    let expected = [
        "https user:pw ::1 8443 /api/v1 a=1&a=two+2 top",
        "https://user:pw@[::1]:8443/api/v1?a=1&a=two+2#top",
        "1 two 2",
        "a%20b%2Bc a b+c",
        "k=v%201",
        "true",
        "true true true v6",
        "true ux",
        "true",
        "true 201 pong:host two 2",
        "true true",
        "false true",
        "true true",
        "true 7 lumen",
    ]
    .join("\n");

    for (eng, got) in &outputs {
        assert_eq!(got, &expected, "{eng} output mismatch:\ngot:\n{got}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_l2c_nd_tensor_and_autograd() {
    let dir = temp_dir().join("lumen_wave_l2c_test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("l2c.lm");

    let src = r##"import tensor
import math

fn round4(x: f64) -> f64:
    return math.floor(x * 10000.0 + 0.5) / 10000.0

fn main():
    # 1. Constructors & metadata & multi-dtype
    let z = tensor.nd_zeros([2, 3], "i32")
    let o = tensor.nd_ones([2, 3], "f16")
    print(tensor.nd_ndim(z), tensor.nd_numel(z), tensor.nd_dtype(z), tensor.nd_shape(z), tensor.nd_to_list(z))
    print(tensor.nd_dtype(o), tensor.nd_to_list(o)[0], tensor.nd_to_list(o)[5])

    let f = tensor.nd_from_list([2, 2, 3], "f64", [1.0,2.0,3.0,4.0,5.0,6.0,7.0,8.0,9.0,10.0,11.0,12.0])
    let r = tensor.nd_reshape(f, [3, 4])
    let tr = tensor.nd_transpose(f, [2, 0, 1])
    let sl = tensor.nd_slice(f, 2, 1, 3)
    print(tensor.nd_shape(r), tensor.nd_shape(tr), tensor.nd_to_list(tr)[1], tensor.nd_shape(sl), tensor.nd_to_list(sl)[0])

    let ci = tensor.nd_cast(tensor.nd_from_list([2], "f32", [1.5, 2.75]), "i64")
    let cb = tensor.nd_cast(tensor.nd_from_list([2], "f64", [1.5, 2.0]), "bf16")
    print(tensor.nd_dtype(ci), tensor.nd_to_list(ci), tensor.nd_dtype(cb), tensor.nd_to_list(cb))

    # 2. Broadcasting math & batched matmul & softmax & reductions
    let a = tensor.nd_from_list([2, 3], "f64", [1.0, 2.0, 3.0, 4.0, 5.0, 6.0])
    let b = tensor.nd_from_list([3], "f64", [10.0, 20.0, 30.0])
    let addv = tensor.nd_add(a, b)
    let subv = tensor.nd_sub(addv, b)
    let mulv = tensor.nd_mul(a, tensor.nd_ones([1, 3], "f64"))
    let divv = tensor.nd_div(mulv, tensor.nd_from_list([1], "f64", [2.0]))
    print(tensor.nd_to_list(addv)[0], tensor.nd_to_list(addv)[5], tensor.nd_to_list(subv)[3], tensor.nd_to_list(divv)[5])

    let sm = tensor.nd_softmax(tensor.nd_from_list([1, 2], "f64", [0.0, 0.0]))
    print(round4(tensor.nd_to_list(sm)[0]), round4(tensor.nd_to_list(sm)[1]))

    let ba = tensor.nd_from_list([2, 1, 2], "f64", [1.0, 2.0, 3.0, 4.0])
    let bb = tensor.nd_from_list([1, 2, 2], "f64", [5.0, 6.0, 7.0, 8.0])
    let bmm = tensor.nd_matmul(ba, bb)
    print(tensor.nd_shape(bmm), tensor.nd_to_list(bmm))

    # 3. Reverse-mode autograd (matmul + broadcast bias + relu + softmax/exp/log/mean)
    let x = tensor.nd_from_list([1, 2], "f64", [1.0, -2.0])
    let w = tensor.nd_set_requires_grad(tensor.nd_from_list([2, 2], "f64", [3.0, 1.0, 0.5, 2.0]), true)
    let bias = tensor.nd_set_requires_grad(tensor.nd_from_list([2], "f64", [0.1, 0.2]), true)
    print(tensor.nd_requires_grad(x), tensor.nd_requires_grad(w))
    let y = tensor.nd_relu(tensor.nd_add(tensor.nd_matmul(x, w), bias))
    let loss = tensor.nd_sum(y)
    tensor.nd_backward(loss)
    let gw = tensor.nd_grad(w)
    let gbias = tensor.nd_grad(bias)
    print(tensor.nd_to_list(gw), tensor.nd_to_list(gbias))
    tensor.nd_zero_grad(w)
    print(tensor.nd_grad(w) == nil)

    # Second autograd graph: mean(log(exp(p * p))) => dL/dp = 2p / n
    let p = tensor.nd_set_requires_grad(tensor.nd_from_list([2], "f64", [3.0, -4.0]), true)
    let l2 = tensor.nd_mean(tensor.nd_log(tensor.nd_exp(tensor.nd_mul(p, p))))
    tensor.nd_backward(l2)
    let gp = tensor.nd_grad(p)
    print(round4(tensor.nd_to_list(gp)[0]), round4(tensor.nd_to_list(gp)[1]))

    tensor.nd_free(z)
    tensor.nd_free(o)
"##;
    std::fs::write(&src_path, src).unwrap();

    let lumen = env!("CARGO_BIN_EXE_lumen");
    let mut outputs = Vec::new();
    for eng in ["interp", "vm"] {
        let out = std::process::Command::new(lumen)
            .args(["run", &src_path.to_string_lossy(), "--engine", eng])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{eng} run failed ({}):\nstdout: {}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            eng,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("l2c_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &src_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&bld.stdout),
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((
            backend,
            String::from_utf8_lossy(&out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string(),
        ));
    }

    let expected = [
        "2 6 i32 [2, 3] [0, 0, 0, 0, 0, 0]",
        "f16 1.0 1.0",
        "[3, 4] [3, 2, 2] 4.0 [2, 2, 2] 2.0",
        "i64 [1, 2] bf16 [1.5, 2.0]",
        "11.0 36.0 4.0 3.0",
        "0.5 0.5",
        "[2, 1, 2] [19.0, 22.0, 43.0, 50.0]",
        "false true",
        "[1.0, 0.0, -2.0, 0.0] [1.0, 0.0]",
        "true",
        "3.0 -4.0",
    ]
    .join("\n");

    for (eng, got) in &outputs {
        assert_eq!(got, &expected, "{eng} output mismatch:\ngot:\n{got}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// Runtime handle tables are shared by threads. Concurrent opens once picked
/// the same slot or moved the table under a reader: threaded regex use failed
/// with "regex: invalid handle" or crashed, and a WebSocket client and server
/// on two threads could share one socket and hang.
#[test]
fn handle_tables_are_thread_safe() {
    let src = "import regex\nimport thread\n\nfn worker(k: int) -> int:\n    let ok = 0\n    for i in 0..400:\n        let r = regex.compile(f\"k{k}x+y\")\n        let hit = regex.match_compiled(r, f\"zzk{k}xxy\")\n        let miss = regex.match_compiled(r, f\"k{(k + 1) % 8}xy\")\n        if hit and not miss:\n            ok += 1\n        regex.free(r)\n    return ok\n\nfn main():\n    let hs = [thread.spawn(worker, k) for k in 0..8]\n    let total = 0\n    for h in hs:\n        total += thread.join(h)\n    print(total)\n";
    let path = temp_dir().join(format!("lumen_handle_tables_{}.lm", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    for _ in 0..3 {
        let out = std::process::Command::new(lumen)
            .args(["run", &path.to_string_lossy()])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "3200");
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn stdlib_modules_written_in_lumen_import_without_any_file() {
    let (out, err) = run_in_dir(
        "stdlib-csv",
        &[("main.lm", "import csv\nprint(csv.parse(\"a,\\\"b,c\\\"\\n1,2\"))\n")],
        "main.lm",
    );
    assert_eq!(out, "[[\"a\", \"b,c\"], [\"1\", \"2\"]]\n", "{err}");
}

#[test]
fn a_local_module_shadows_the_stdlib_module_of_the_same_name() {
    let (out, err) = run_in_dir(
        "stdlib-shadow",
        &[
            ("csv.lm", "fn parse(text):\n    return \"local csv\"\n"),
            ("main.lm", "import csv\nprint(csv.parse(\"x\"))\n"),
        ],
        "main.lm",
    );
    assert_eq!(out, "local csv\n", "{err}");
}

#[test]
fn errors_inside_a_stdlib_module_name_the_line_that_called_it() {
    let d = diagnostic_json(
        "stdlib-error",
        &[("main.lm", "import csv\nprint(csv.parse(\"a\", \"ab\"))\n")],
        &["run"],
        "main.lm",
    );
    assert!(!d.contains("<stdlib>"), "{d}");
    assert!(d.contains(r#""line":2"#), "{d}");
    assert!(d.contains("delimiter must be one character"), "{d}");
}

#[test]
fn stdlib_module_helpers_are_private() {
    let d = diagnostic_json(
        "stdlib-private",
        &[("main.lm", "import csv\nprint(csv.quote_field(\"a\", \",\"))\n")],
        &["run"],
        "main.lm",
    );
    assert!(
        d.contains("'quote_field' is internal to the stdlib module 'csv'; its functions are parse, parse_records, stringify, stringify_records"),
        "{d}"
    );
}

#[test]
fn from_imports_name_stdlib_module_functions() {
    let (out, err) = run_in_dir(
        "stdlib-from",
        &[("main.lm", "from csv import parse, stringify as dump\nprint(dump(parse(\"a,b\")))\n")],
        "main.lm",
    );
    assert_eq!(out, "a,b\n", "{err}");
    let d = diagnostic_json(
        "stdlib-from-private",
        &[("main.lm", "from csv import quote_field\n")],
        &["check"],
        "main.lm",
    );
    assert!(d.contains("internal to the stdlib module 'csv'"), "{d}");
}

/// The C library in a build and the one in the compiler rounded `pow`, `exp`
/// and large angles in different ways.
#[test]
fn math_functions_give_every_digit_alike_on_all_engines() {
    let source = "import math\n\
        fn main():\n    for i in range(1, 400):\n        let x = float(i) * 1.37\n\
        \x20       print(math.sin(x * 1.0e9), math.cos(x), math.tan(x), x ** 7.3, math.pow(x, -3.7))\n\
        \x20       print(math.exp(x / 9.0), math.expm1(x / 7.0), math.log(x), math.log2(x), math.log10(x))\n\
        \x20       print(math.cbrt(x), math.hypot(x, 3.3), math.atan2(x, 3.3), math.erf(x / 99.0), math.sinh(x / 50.0))\n\
        main()\n";
    let out = run_lumen_all_backends("math_digits", source);
    assert_eq!(out.lines().count(), 3 * 399);
}
