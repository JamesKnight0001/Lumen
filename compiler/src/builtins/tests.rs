use super::{cbuf_bounds, lookup, Value};
use std::cell::RefCell;
use std::rc::Rc;

#[test]
fn math_ok() {
    let f = lookup("math", "log2").expect("math.log2 missing");
    assert!(
        matches!((f.eval)(&[Value::Float(8.0)]).unwrap(), Value::Float(x) if (x - 3.0).abs() < 1e-12)
    );
    let h = lookup("math", "hypot").expect("math.hypot missing");
    assert!(
        matches!((h.eval)(&[Value::Float(3.0), Value::Float(4.0)]).unwrap(), Value::Float(x) if (x - 5.0).abs() < 1e-12)
    );
    assert!(lookup("math", "tau").is_some());
    assert!(lookup("math", "atan2").is_some());
    assert!(lookup("math", "round").is_some());

    let gcd = lookup("math", "gcd").expect("math.gcd missing");
    assert!(matches!(
        (gcd.eval)(&[Value::Int(48), Value::Int(36)]).unwrap(),
        Value::Int(12)
    ));
    assert!(matches!(
        (gcd.eval)(&[Value::Int(-12), Value::Int(8)]).unwrap(),
        Value::Int(4)
    ));
    let lcm = lookup("math", "lcm").expect("math.lcm missing");
    assert!(matches!(
        (lcm.eval)(&[Value::Int(4), Value::Int(6)]).unwrap(),
        Value::Int(12)
    ));
    assert!(matches!(
        (lcm.eval)(&[Value::Int(0), Value::Int(5)]).unwrap(),
        Value::Int(0)
    ));
    let fac = lookup("math", "factorial").expect("math.factorial missing");
    assert!(matches!(
        (fac.eval)(&[Value::Int(5)]).unwrap(),
        Value::Int(120)
    ));
    assert!(matches!(
        (fac.eval)(&[Value::Int(-3)]).unwrap(),
        Value::Int(0)
    ));
    for n in ["fmod", "copysign", "log1p", "expm1", "isfinite"] {
        assert!(lookup("math", n).is_some(), "math.{n} missing");
    }
}

#[test]
fn cffi_utf16_roundtrips_supplementary_unicode() {
    let source = Value::Str(Rc::new("A💡Z".to_string()));
    let encoded = super::cffi_utf16_buf(&[source]).unwrap();
    let Value::CBuf(bytes) = &encoded else {
        panic!("utf16_buf must return a cbuf")
    };
    assert_eq!(
        *bytes.borrow(),
        [0x41, 0, 0x3d, 0xd8, 0xa1, 0xdc, 0x5a, 0, 0, 0]
    );
    assert!(matches!(
        super::cffi_utf16_read(&[encoded]).unwrap(),
        Value::Str(text) if text.as_str() == "A💡Z"
    ));
}

#[test]
fn cffi_utf16_rejects_invalid_or_unterminated_buffers() {
    let odd = Value::CBuf(Rc::new(RefCell::new(vec![0])));
    assert!(error_of(super::cffi_utf16_read(&[odd])).contains("size must be even"));

    let unterminated = Value::CBuf(Rc::new(RefCell::new(vec![0x41, 0])));
    assert!(
        error_of(super::cffi_utf16_read(&[unterminated])).contains("missing NUL terminator")
    );

    let unpaired = Value::CBuf(Rc::new(RefCell::new(vec![0x00, 0xd8, 0, 0])));
    assert!(error_of(super::cffi_utf16_read(&[unpaired])).contains("surrogate sequence"));

    let embedded_nul = Value::Str(Rc::new("before\0after".into()));
    assert!(error_of(super::cffi_utf16_buf(&[embedded_nul])).contains("interior NUL"));
}

#[test]
fn cbuf_helpers_report_active_mutable_pins_and_checked_offsets() {
    let value = Value::CBuf(Rc::new(RefCell::new(vec![0; 8])));
    let guard = if let Value::CBuf(buffer) = &value {
        buffer.borrow_mut()
    } else {
        unreachable!()
    };
    let get = lookup("cffi", "get_i64").unwrap();
    assert!(error_of((get.eval)(&[value.clone(), Value::Int(0)]))
        .contains("pinned by an active native call"));
    drop(guard);
    assert!(cbuf_bounds(8, i64::MAX, 8, "test").is_err());
    assert!(cbuf_bounds(8, -1, 1, "test").is_err());
}

fn error_of<T>(result: Result<T, String>) -> String {
    match result {
        Err(error) => error,
        Ok(_) => panic!("expected an error"),
    }
}

#[test]
fn os_ok() {
    for name in [
        "setenv", "cwd", "time", "clock", "getpid", "sep", "platform", "system", "exec",
        "exit", "args",
    ] {
        assert!(lookup("os", name).is_some(), "os.{name} not registered");
    }
}

#[test]
fn net_ok() {
    for (name, arity) in [
        ("listen", 2u8),
        ("accept", 1),
        ("connect", 2),
        ("udp", 2),
        ("send", 2),
        ("recv", 2),
        ("sendto", 4),
        ("recvfrom", 2),
        ("close", 1),
        ("shutdown", 2),
        ("set_timeout", 2),
        ("set_blocking", 2),
        ("set_opt", 3),
        ("poll", 2),
        ("resolve", 1),
        ("local_port", 1),
        ("errno", 0),
    ] {
        let f = lookup("net", name).unwrap_or_else(|| panic!("net.{name} missing"));
        assert_eq!(f.arity, arity, "net.{name} arity");
    }
}

#[test]
fn rand_seedable() {
    let seed = lookup("rand", "seed").expect("rand.seed missing");
    let rint = lookup("rand", "int").expect("rand.int missing");
    assert!(lookup("rand", "float").is_some());
    let roll = |args: &[Value]| match (rint.eval)(args).unwrap() {
        Value::Int(n) => n,
        _ => panic!("rand.int did not return an int"),
    };
    (seed.eval)(&[Value::Int(42)]).unwrap();
    let a1 = roll(&[Value::Int(1), Value::Int(1000)]);
    let a2 = roll(&[Value::Int(1), Value::Int(1000)]);
    (seed.eval)(&[Value::Int(42)]).unwrap();
    let b1 = roll(&[Value::Int(1), Value::Int(1000)]);
    let b2 = roll(&[Value::Int(1), Value::Int(1000)]);
    assert_eq!((a1, a2), (b1, b2), "same seed must reproduce the sequence");

    for _ in 0..1000 {
        let r = roll(&[Value::Int(5), Value::Int(7)]);
        assert!((5..=7).contains(&r), "out of range: {r}");
    }
}

#[test]
fn json_roundtrip() {
    use std::rc::Rc;
    let strn = lookup("json", "stringify").expect("json.stringify missing");
    let parse = lookup("json", "parse").expect("json.parse missing");

    let list = Value::new_list(vec![Value::Int(1), Value::Int(2), Value::Int(3)]);
    let out = (strn.eval)(&[list]).unwrap();
    assert!(matches!(&out, Value::Str(s) if s.as_str() == "[1,2,3]"));

    let parsed =
        (parse.eval)(&[Value::Str(Rc::new("{\"a\": 1, \"b\": [2, 3]}".to_string()))]).unwrap();
    let re = (strn.eval)(&[parsed]).unwrap();
    assert!(matches!(&re, Value::Str(s) if s.as_str() == "{\"a\":1,\"b\":[2,3]}"));

    assert!(matches!(
        (parse.eval)(&[Value::Str(Rc::new("{nope".to_string()))]).unwrap(),
        Value::Nil
    ));
}

#[test]
fn time_utc() {
    let fmt = lookup("time", "format").expect("time.format missing");
    let f = |secs: i64| match (fmt.eval)(&[Value::Int(secs)]).unwrap() {
        Value::Str(s) => s.to_string(),
        _ => panic!("time.format did not return a string"),
    };
    assert_eq!(f(0), "1970-01-01 00:00:00");
    assert_eq!(f(1_700_000_000), "2023-11-14 22:13:20");

    assert_eq!(f(951_782_400), "2000-02-29 00:00:00");
    assert_eq!(f(1_582_934_400), "2020-02-29 00:00:00");
    assert!(lookup("time", "now").is_some());
    assert!(lookup("time", "sleep").is_some());
}

#[test]
fn symbols_unique() {
    let mut syms: Vec<&str> = super::MODULE_FUNCS.iter().map(|f| f.symbol).collect();
    let n = syms.len();
    syms.sort_unstable();
    syms.dedup();
    assert_eq!(syms.len(), n, "duplicate runtime symbol in MODULE_FUNCS");
}

#[test]
fn mem_ok() {
    let alloc = lookup("mem", "alloc").unwrap();
    let free = lookup("mem", "free").unwrap();
    let set = lookup("mem", "set").unwrap();
    let copy = lookup("mem", "copy").unwrap();
    let cmp = lookup("mem", "cmp").unwrap();
    let wi32 = lookup("mem", "write_i32").unwrap();
    let ri32 = lookup("mem", "read_i32").unwrap();
    let wf32 = lookup("mem", "write_f32").unwrap();
    let rf32 = lookup("mem", "read_f32").unwrap();

    let p = (alloc.eval)(&[Value::Int(32)]).unwrap();
    let q = (alloc.eval)(&[Value::Int(32)]).unwrap();
    (set.eval)(&[p.clone(), Value::Int(0), Value::Int(32)]).unwrap();
    (wi32.eval)(&[p.clone(), Value::Int(-42)]).unwrap();
    assert!(matches!(
        (ri32.eval)(std::slice::from_ref(&p)).unwrap(),
        Value::Int(-42)
    ));
    (copy.eval)(&[q.clone(), p.clone(), Value::Int(32)]).unwrap();
    assert!(matches!(
        (cmp.eval)(&[p.clone(), q.clone(), Value::Int(32)]).unwrap(),
        Value::Int(0)
    ));
    (wf32.eval)(&[q.clone(), Value::Float(1.5)]).unwrap();
    assert!(matches!(
        (rf32.eval)(std::slice::from_ref(&q)).unwrap(),
        Value::Float(x) if (x - 1.5).abs() < 1e-6
    ));
    (free.eval)(&[p]).unwrap();
    (free.eval)(&[q]).unwrap();
}
