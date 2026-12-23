use super::*;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};

type FnOpen = unsafe extern "C" fn(*const c_char, *mut *mut c_void) -> c_int;
type FnClose = unsafe extern "C" fn(*mut c_void) -> c_int;
type FnExec = unsafe extern "C" fn(
    *mut c_void, *const c_char, *const c_void, *mut c_void, *mut *mut c_char,
) -> c_int;
type FnPrep = unsafe extern "C" fn(
    *mut c_void, *const c_char, c_int, *mut *mut c_void, *mut *const c_char,
) -> c_int;
type FnStep = unsafe extern "C" fn(*mut c_void) -> c_int;
type FnColCnt = unsafe extern "C" fn(*mut c_void) -> c_int;
type FnColName = unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char;
type FnColType = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type FnColI64 = unsafe extern "C" fn(*mut c_void, c_int) -> i64;
type FnColF64 = unsafe extern "C" fn(*mut c_void, c_int) -> f64;
type FnColTxt = unsafe extern "C" fn(*mut c_void, c_int) -> *const u8;
type FnFin = unsafe extern "C" fn(*mut c_void) -> c_int;
type FnFree = unsafe extern "C" fn(*mut c_void);
type FnBindI64 = unsafe extern "C" fn(*mut c_void, c_int, i64) -> c_int;
type FnBindF64 = unsafe extern "C" fn(*mut c_void, c_int, f64) -> c_int;
type FnBindTxt = unsafe extern "C" fn(*mut c_void, c_int, *const c_char, c_int, isize) -> c_int;
type FnBindNull = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type FnErrMsg = unsafe extern "C" fn(*mut c_void) -> *const c_char;

struct SqlApi {
    open: FnOpen,
    close: FnClose,
    exec: FnExec,
    prep: FnPrep,
    step: FnStep,
    col_cnt: FnColCnt,
    col_name: FnColName,
    col_type: FnColType,
    col_i64: FnColI64,
    col_f64: FnColF64,
    col_txt: FnColTxt,
    fin: FnFin,
    free: FnFree,
    // Parameter binding and error text; optional so an old library
    // still serves exec/query.
    bind_i64: Option<FnBindI64>,
    bind_f64: Option<FnBindF64>,
    bind_txt: Option<FnBindTxt>,
    bind_null: Option<FnBindNull>,
    errmsg: Option<FnErrMsg>,
}

unsafe fn api() -> Option<&'static SqlApi> {
    static API: OnceLock<Option<SqlApi>> = OnceLock::new();
    API.get_or_init(|| {
        #[cfg(windows)]
        let sym = {
            let mut m = win::system_library("winsqlite3.dll");
            if m.is_null() {
                m = win::LoadLibraryA(b"sqlite3.dll\0".as_ptr() as *const c_char);
            }
            if m.is_null() {
                return None;
            }
            move |name: &str| -> *mut c_void {
                let Ok(cs) = CString::new(name) else { return std::ptr::null_mut(); };
                win::GetProcAddress(m, cs.as_ptr())
            }
        };
        #[cfg(unix)]
        let sym = {
            let candidates = ["libsqlite3.so.0", "libsqlite3.so", "libsqlite3.dylib"];
            let library = candidates.into_iter().find(|library| {
                crate::ffi::resolve_pinned_symbol(library, "sqlite3_open").is_ok()
            })?;
            // SqlApi is process-wide, so every stored callable must come
            // from a library that remains pinned for that same lifetime.
            move |name: &str| -> *mut c_void {
                crate::ffi::resolve_pinned_symbol(library, name)
                    .unwrap_or(std::ptr::null_mut())
            }
        };
        let open = sym("sqlite3_open");
        let close = sym("sqlite3_close");
        let exec = sym("sqlite3_exec");
        let prep = sym("sqlite3_prepare_v2");
        let step = sym("sqlite3_step");
        let col_cnt = sym("sqlite3_column_count");
        let col_name = sym("sqlite3_column_name");
        let col_type = sym("sqlite3_column_type");
        let col_i64 = sym("sqlite3_column_int64");
        let col_f64 = sym("sqlite3_column_double");
        let col_txt = sym("sqlite3_column_text");
        let fin = sym("sqlite3_finalize");
        let free = sym("sqlite3_free");
        if [open, close, exec, prep, step, col_cnt, col_name, col_type, col_i64, col_f64, col_txt, fin, free]
            .iter()
            .any(|p| p.is_null())
        {
            return None;
        }
        Some(SqlApi {
            open: std::mem::transmute::<*mut c_void, FnOpen>(open),
            close: std::mem::transmute::<*mut c_void, FnClose>(close),
            exec: std::mem::transmute::<*mut c_void, FnExec>(exec),
            prep: std::mem::transmute::<*mut c_void, FnPrep>(prep),
            step: std::mem::transmute::<*mut c_void, FnStep>(step),
            col_cnt: std::mem::transmute::<*mut c_void, FnColCnt>(col_cnt),
            col_name: std::mem::transmute::<*mut c_void, FnColName>(col_name),
            col_type: std::mem::transmute::<*mut c_void, FnColType>(col_type),
            col_i64: std::mem::transmute::<*mut c_void, FnColI64>(col_i64),
            col_f64: std::mem::transmute::<*mut c_void, FnColF64>(col_f64),
            col_txt: std::mem::transmute::<*mut c_void, FnColTxt>(col_txt),
            fin: std::mem::transmute::<*mut c_void, FnFin>(fin),
            free: std::mem::transmute::<*mut c_void, FnFree>(free),
            bind_i64: opt_fn(sym("sqlite3_bind_int64")),
            bind_f64: opt_fn(sym("sqlite3_bind_double")),
            bind_txt: opt_fn(sym("sqlite3_bind_text")),
            bind_null: opt_fn(sym("sqlite3_bind_null")),
            errmsg: opt_fn(sym("sqlite3_errmsg")),
        })
    })
    .as_ref()
}

/// A symbol as an optional function pointer of type `F`.
unsafe fn opt_fn<F: Copy>(p: *mut c_void) -> Option<F> {
    if p.is_null() {
        None
    } else {
        Some(std::mem::transmute_copy::<*mut c_void, F>(&p))
    }
}

struct DbSlot(usize);
fn db_table() -> &'static Mutex<Vec<Option<DbSlot>>> {
    static T: OnceLock<Mutex<Vec<Option<DbSlot>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(vec![None]))
}

pub fn available() -> bool {
    unsafe { api().is_some() }
}

pub fn open(path: &str) -> i64 {
    let Some(a) = (unsafe { api() }) else { return -1 };
    let Ok(cp) = CString::new(path) else { return -1 };
    let mut db: *mut c_void = std::ptr::null_mut();
    if unsafe { (a.open)(cp.as_ptr(), &mut db) } != 0 || db.is_null() {
        return -1;
    }
    let mut t = db_table().lock().unwrap();
    for (i, slot) in t.iter_mut().enumerate().skip(1) {
        if slot.is_none() {
            *slot = Some(DbSlot(db as usize));
            return i as i64;
        }
    }
    t.push(Some(DbSlot(db as usize)));
    (t.len() - 1) as i64
}

pub fn exec(h: i64, sql: &str) -> bool {
    let Some(a) = (unsafe { api() }) else { return false };
    let db = {
        let t = db_table().lock().unwrap();
        let Some(DbSlot(p)) = t.get(h as usize).and_then(|s| s.as_ref()) else { return false };
        *p as *mut c_void
    };
    let Ok(cs) = CString::new(sql) else { return false };
    let mut err: *mut c_char = std::ptr::null_mut();
    let rc = unsafe { (a.exec)(db, cs.as_ptr(), std::ptr::null(), std::ptr::null_mut(), &mut err) };
    if !err.is_null() {
        unsafe { (a.free)(err as *mut c_void); }
    }
    rc == 0
}

pub fn query(h: i64, sql: &str) -> Result<Value, String> {
    let Some(a) = (unsafe { api() }) else {
        return Err("sqlite.query: sqlite3/winsqlite3 library not available".into());
    };
    let db = {
        let t = db_table().lock().unwrap();
        let Some(DbSlot(p)) = t.get(h as usize).and_then(|s| s.as_ref()) else {
            return Err("sqlite.query: invalid database handle".into());
        };
        *p as *mut c_void
    };
    let Ok(cs) = CString::new(sql) else {
        return Err("sqlite.query: interior NUL in SQL".into());
    };
    let mut stmt: *mut c_void = std::ptr::null_mut();
    if unsafe { (a.prep)(db, cs.as_ptr(), -1, &mut stmt, std::ptr::null_mut()) } != 0 || stmt.is_null() {
        return Err("sqlite.query: prepare failed".into());
    }
    rows_of(a, db, stmt, "sqlite.query")
}

fn handle(h: i64) -> Option<*mut c_void> {
    let t = db_table().lock().unwrap();
    t.get(h as usize).and_then(|s| s.as_ref()).map(|DbSlot(p)| *p as *mut c_void)
}

fn errmsg(a: &SqlApi, db: *mut c_void) -> String {
    match a.errmsg {
        Some(f) => unsafe {
            let p = f(db);
            if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
        },
        None => String::new(),
    }
}

/// Prepare `sql` and bind `params` to its `?` placeholders in order. The
/// values go to SQLite as data, never into the SQL text.
fn prepare_bound(a: &SqlApi, db: *mut c_void, sql: &str, params: &Value) -> Result<*mut c_void, String> {
    let (Some(bi), Some(bf), Some(bt), Some(bn)) = (a.bind_i64, a.bind_f64, a.bind_txt, a.bind_null) else {
        return Err("sqlite library has no parameter binding".into());
    };
    let Value::List(items) = params else { return Err("params must be a list".into()) };
    let cs = CString::new(sql).map_err(|_| "interior NUL in SQL".to_string())?;
    let mut stmt: *mut c_void = std::ptr::null_mut();
    if unsafe { (a.prep)(db, cs.as_ptr(), -1, &mut stmt, std::ptr::null_mut()) } != 0 || stmt.is_null() {
        return Err(errmsg(a, db));
    }
    for (i, v) in items.borrow().iter().enumerate() {
        let idx = (i + 1) as c_int;
        let rc = unsafe {
            match v {
                Value::Nil => bn(stmt, idx),
                Value::Bool(b) => bi(stmt, idx, *b as i64),
                Value::Int(n) => bi(stmt, idx, *n),
                Value::Float(x) => bf(stmt, idx, *x),
                // -1 is SQLITE_TRANSIENT: SQLite copies the bytes.
                Value::Str(st) => bt(stmt, idx, st.as_ptr() as *const c_char, st.len() as c_int, -1),
                _ => {
                    (a.fin)(stmt);
                    return Err("params may hold only int, float, str, bool or nil".into());
                }
            }
        };
        if rc != 0 {
            let m = errmsg(a, db);
            unsafe { (a.fin)(stmt) };
            return Err(m);
        }
    }
    Ok(stmt)
}

pub fn query_params(h: i64, sql: &str, params: &Value) -> Result<Value, String> {
    let Some(a) = (unsafe { api() }) else {
        return Err("sqlite.query_params: sqlite3/winsqlite3 library not available".into());
    };
    let Some(db) = handle(h) else { return Err("sqlite.query_params: invalid database handle".into()) };
    let stmt = prepare_bound(a, db, sql, params).map_err(|e| format!("sqlite.query_params: {e}"))?;
    rows_of(a, db, stmt, "sqlite.query_params")
}

pub fn exec_params(h: i64, sql: &str, params: &Value) -> bool {
    let Some(a) = (unsafe { api() }) else { return false };
    let Some(db) = handle(h) else { return false };
    let Ok(stmt) = prepare_bound(a, db, sql, params) else { return false };
    let mut rc;
    loop {
        rc = unsafe { (a.step)(stmt) };
        if rc != 100 {
            break;
        }
    }
    unsafe { (a.fin)(stmt) };
    rc == 101 // SQLITE_DONE
}

pub fn error(h: i64) -> String {
    let Some(a) = (unsafe { api() }) else { return String::new() };
    let Some(db) = handle(h) else { return String::new() };
    errmsg(a, db)
}

/// Every result row of a prepared statement as a list of maps; finalizes it.
/// A step that fails raises, so that a part of the rows is never the answer.
fn rows_of(a: &SqlApi, db: *mut c_void, stmt: *mut c_void, who: &str) -> Result<Value, String> {
    let ncols = unsafe { (a.col_cnt)(stmt) };
    let mut rows = Vec::new();
    loop {
        let rc = unsafe { (a.step)(stmt) };
        if rc == 100 {
            // SQLITE_ROW
            let mut row = LumenMap::default();
            for c in 0..ncols {
                let cname = unsafe {
                    let p = (a.col_name)(stmt, c);
                    if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
                };
                let val = match unsafe { (a.col_type)(stmt, c) } {
                    1 => Value::Int(unsafe { (a.col_i64)(stmt, c) }),
                    2 => Value::Float(unsafe { (a.col_f64)(stmt, c) }),
                    3 | 4 => unsafe {
                        let p = (a.col_txt)(stmt, c);
                        if p.is_null() { Value::Nil } else { str_val(CStr::from_ptr(p as *const c_char).to_string_lossy().into_owned()) }
                    },
                    _ => Value::Nil,
                };
                row.set(str_val(cname), val);
            }
            rows.push(Value::new_map(row));
        } else if rc == 101 {
            // SQLITE_DONE
            break;
        } else {
            let message = errmsg(a, db);
            unsafe { (a.fin)(stmt) };
            return Err(format!("{who}: {message}"));
        }
    }
    unsafe { (a.fin)(stmt); }
    Ok(list_val(rows))
}

pub fn close(h: i64) {
    if let Some(a) = unsafe { api() } {
        let mut t = db_table().lock().unwrap();
        if let Some(slot) = t.get_mut(h as usize) {
            if let Some(DbSlot(p)) = slot.take() {
                unsafe { (a.close)(p as *mut c_void); }
            }
        }
    }
}
