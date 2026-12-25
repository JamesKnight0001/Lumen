//! Wave L.2c N-D multi-dtype tensor engine with NumPy broadcasting and
//! reverse-mode autograd tape (zero external crates). Matches `lumen_rt.c`.

use crate::builtins::{arg, as_f, int_of, list_val, str_arg, str_val};
use crate::interp::Value;
use crate::tensor_memory;
use std::sync::{Arc, Mutex, OnceLock};

mod matmul;
mod store;
mod walk;

use matmul::Product;
use store::{doubles, gradient, Store};
use walk::Walk;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DType {
    F32,
    F64,
    I32,
    I64,
    F16,
    BF16,
}

impl DType {
    pub fn parse(s: &str, who: &str) -> Result<Self, String> {
        match s {
            "f32" => Ok(DType::F32),
            "f64" => Ok(DType::F64),
            "i32" => Ok(DType::I32),
            "i64" => Ok(DType::I64),
            "f16" => Ok(DType::F16),
            "bf16" => Ok(DType::BF16),
            _ => Err(format!("{who}: unknown dtype '{s}'; use f32, f64, i32, i64, f16 or bf16")),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            DType::F32 => "f32",
            DType::F64 => "f64",
            DType::I32 => "i32",
            DType::I64 => "i64",
            DType::F16 => "f16",
            DType::BF16 => "bf16",
        }
    }

    pub fn is_int(self) -> bool {
        matches!(self, DType::I32 | DType::I64)
    }

    fn rank(self) -> u8 {
        match self {
            DType::F64 => 5,
            DType::F32 => 4,
            DType::F16 => 3,
            DType::BF16 => 2,
            DType::I64 => 1,
            DType::I32 => 0,
        }
    }

    pub fn promote(a: Self, b: Self) -> Self {
        if a.rank() >= b.rank() { a } else { b }
    }

    pub fn quantize(self, v: f64) -> f64 {
        match self {
            DType::F64 => v,
            DType::F32 => (v as f32) as f64,
            DType::I32 => (v as i32) as f64,
            DType::I64 => (v as i64) as f64,
            DType::F16 => f16_to_f64(f64_to_f16(v)),
            DType::BF16 => bf16_to_f64(f64_to_bf16(v)),
        }
    }
}

pub fn f64_to_f16(v: f64) -> u16 {
    let x = v as f32;
    let b = x.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32;
    let mant = b & 0x7f_ffff;
    if exp == 255 {
        if mant == 0 {
            return sign | 0x7c00;
        }
        return sign | 0x7e00 | ((mant >> 13) as u16);
    }
    let hexp = exp - 127 + 15;
    if hexp >= 31 {
        return sign | 0x7c00;
    }
    if hexp <= 0 {
        if hexp < -10 {
            return sign;
        }
        let m = (mant | 0x80_0000) >> (1 - hexp + 13);
        return sign | (m as u16);
    }
    let hm = (mant + 0x1000) >> 13;
    if hm >= 0x400 {
        let ne = hexp + 1;
        if ne >= 31 {
            sign | 0x7c00
        } else {
            sign | ((ne as u16) << 10)
        }
    } else {
        sign | ((hexp as u16) << 10) | (hm as u16)
    }
}

pub fn f16_to_f64(h: u16) -> f64 {
    let sign = ((h as u32) & 0x8000) << 16;
    let exp = (h >> 10) & 0x1f;
    let mant = (h & 0x3ff) as u32;
    let bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut m = mant;
            let mut e = 127 - 14;
            while (m & 0x400) == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | ((e as u32) << 23) | ((m & 0x3ff) << 13)
        }
    } else if exp == 31 {
        sign | 0x7f80_0000 | (mant << 13)
    } else {
        sign | (((exp as u32) + 127 - 15) << 23) | (mant << 13)
    };
    f32::from_bits(bits) as f64
}

pub fn f64_to_bf16(v: f64) -> u16 {
    let b = (v as f32).to_bits();
    if (b & 0x7fff_ffff) > 0x7f80_0000 {
        return ((b >> 16) as u16) | 0x0040;
    }
    let lsb = (b >> 16) & 1;
    let rounded = b.wrapping_add(0x7fff + lsb);
    (rounded >> 16) as u16
}

pub fn bf16_to_f64(bf: u16) -> f64 {
    f32::from_bits((bf as u32) << 16) as f64
}

#[derive(Clone)]
enum TapeOp {
    Leaf,
    Add(i64, i64),
    Sub(i64, i64),
    Mul(i64, i64),
    Div(i64, i64),
    Exp(i64),
    Log(i64),
    Relu(i64),
    Softmax(i64),
    Sum(i64),
    Mean(i64),
    Matmul(i64, i64),
    Reshape(i64),
    Transpose(i64, Vec<usize>),
    Slice(i64, usize, usize),
    Cast(i64),
}

#[derive(Clone)]
struct NdTensor {
    shape: Vec<usize>,
    dtype: DType,
    data: Arc<Store>,
    requires_grad: bool,
    grad: Option<Arc<Vec<f64>>>,
    op: TapeOp,
}

impl NdTensor {
    /// A tensor without a gradient that no other one was used for.
    fn leaf(shape: Vec<usize>, dtype: DType, data: Store) -> Self {
        NdTensor { shape, dtype, data: Arc::new(data), requires_grad: false, grad: None, op: TapeOp::Leaf }
    }
}

fn table() -> &'static Mutex<Vec<Option<NdTensor>>> {
    static T: OnceLock<Mutex<Vec<Option<NdTensor>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(vec![None]))
}

/// Integers below it are exact in a double.
const EXACT_INTS: f64 = 9_007_199_254_740_992.0;

/// The number of a new tensor. The elements of an i64 tensor are doubles, so
/// one that is too large to be exact is refused.
fn alloc_tensor(t: NdTensor) -> Result<i64, String> {
    if t.dtype == DType::I64 && !t.data.all_below(EXACT_INTS) {
        return Err(format!("tensor.nd: an i64 tensor holds integers from -{0} to {0}", EXACT_INTS as i64 - 1));
    }
    let mut tb = table().lock().unwrap();
    tb.push(Some(t));
    Ok((tb.len() - 1) as i64)
}

fn get_tensor(tb: &[Option<NdTensor>], h: i64, who: &str) -> Result<NdTensor, String> {
    if h <= 0 {
        return Err(format!("{who}: invalid or freed tensor handle"));
    }
    tb.get(h as usize)
        .and_then(|s| s.clone())
        .ok_or_else(|| format!("{who}: invalid or freed tensor handle"))
}

fn parse_shape(v: &Value, who: &str) -> Result<Vec<usize>, String> {
    let Value::List(xs) = v else {
        return Err(format!("{who}: a list of ints is needed, not {}", crate::interp::kind_name(v)));
    };
    let mut out = Vec::new();
    for item in xs.borrow().iter() {
        let Value::Int(d) = *item else {
            return Err(format!("{who}: a list of ints is needed, not of {}", crate::interp::kind_name(item)));
        };
        if d < 0 {
            return Err(format!("{who}: negative dimension {d}"));
        }
        out.push(d as usize);
    }
    Ok(out)
}

/// The number of elements of a new tensor, or an error when it is too large.
fn new_numel(shape: &[usize], width: usize) -> Result<usize, String> {
    tensor_memory::count(shape, width, "tensor.nd")
}

fn strides_for(shape: &[usize]) -> Vec<usize> {
    let mut st = vec![1usize; shape.len()];
    for i in (0..shape.len().saturating_sub(1)).rev() {
        // An empty tensor uses no stride, so one that does not fit is harmless.
        st[i] = st[i + 1].wrapping_mul(shape[i + 1]);
    }
    st
}

fn broadcast_shape(a: &[usize], b: &[usize], who: &str) -> Result<Vec<usize>, String> {
    let nd = a.len().max(b.len());
    let mut out = vec![0usize; nd];
    for k in 0..nd {
        let da = if k + a.len() >= nd { a[k + a.len() - nd] } else { 1 };
        let db = if k + b.len() >= nd { b[k + b.len() - nd] } else { 1 };
        if da != db && da != 1 && db != 1 {
            return Err(format!("{who}: incompatible broadcast shapes {a:?} and {b:?}"));
        }
        out[k] = if da == 0 || db == 0 { 0 } else { da.max(db) };
    }
    Ok(out)
}

// ============================================================================
// Public constructors & metadata
// ============================================================================

pub(crate) fn nd_zeros(a: &[Value]) -> Result<Value, String> {
    let shape = parse_shape(arg(a, 0)?, "tensor.nd_zeros")?;
    let dtype = DType::parse(&str_arg(a, 1)?, "tensor.nd_zeros")?;
    let n = new_numel(&shape, Store::width(dtype))?;
    let h = alloc_tensor(NdTensor::leaf(shape, dtype, Store::zeros(dtype, n)?))?;
    Ok(Value::Int(h))
}

pub(crate) fn nd_ones(a: &[Value]) -> Result<Value, String> {
    let shape = parse_shape(arg(a, 0)?, "tensor.nd_ones")?;
    let dtype = DType::parse(&str_arg(a, 1)?, "tensor.nd_ones")?;
    let n = new_numel(&shape, Store::width(dtype))?;
    let h = alloc_tensor(NdTensor::leaf(shape, dtype, Store::collect(dtype, n, std::iter::repeat(1.0))?))?;
    Ok(Value::Int(h))
}

pub(crate) fn nd_from_list(a: &[Value]) -> Result<Value, String> {
    let shape = parse_shape(arg(a, 0)?, "tensor.nd_from_list")?;
    let dtype = DType::parse(&str_arg(a, 1)?, "tensor.nd_from_list")?;
    let Value::List(vs) = arg(a, 2)? else {
        return Err("tensor.nd_from_list: the values must be a list of numbers".into());
    };
    let n = new_numel(&shape, Store::width(dtype))?;
    let vb = vs.borrow();
    if vb.len() != n {
        return Err(format!(
            "tensor.nd_from_list: expected {n} elements for shape {shape:?}, got {}",
            vb.len()
        ));
    }
    for v in vb.iter() {
        as_f(v).map_err(|_| "tensor.nd_from_list: the values must be a list of numbers")?;
    }
    let data = Store::collect(dtype, n, vb.iter().map(|v| as_f(v).unwrap_or_default()))?;
    let h = alloc_tensor(NdTensor::leaf(shape, dtype, data))?;
    Ok(Value::Int(h))
}

pub(crate) fn nd_shape(h: i64) -> Result<Value, String> {
    let tb = table().lock().unwrap();
    let t = get_tensor(&tb, h, "tensor.nd_shape")?;
    Ok(list_val(t.shape.iter().map(|&d| Value::Int(d as i64)).collect()))
}
pub(crate) fn nd_ndim(h: i64) -> Result<Value, String> {
    let tb = table().lock().unwrap();
    let t = get_tensor(&tb, h, "tensor.nd_ndim")?;
    Ok(Value::Int(t.shape.len() as i64))
}
pub(crate) fn nd_dtype(h: i64) -> Result<Value, String> {
    let tb = table().lock().unwrap();
    let t = get_tensor(&tb, h, "tensor.nd_dtype")?;
    Ok(str_val(t.dtype.name()))
}
pub(crate) fn nd_numel(h: i64) -> Result<Value, String> {
    let tb = table().lock().unwrap();
    let t = get_tensor(&tb, h, "tensor.nd_numel")?;
    Ok(Value::Int(t.data.len() as i64))
}
pub(crate) fn nd_to_list(h: i64) -> Result<Value, String> {
    let tb = table().lock().unwrap();
    let t = get_tensor(&tb, h, "tensor.nd_to_list")?;
    let whole = t.dtype.is_int();
    let value = |x: f64| if whole { Value::Int(x as i64) } else { Value::Float(x) };
    Ok(list_val((0..t.data.len()).map(|i| value(t.data.get(i))).collect()))
}
pub(crate) fn nd_free(h: i64) -> Value {
    let mut tb = table().lock().unwrap();
    if let Some(slot) = tb.get_mut(h as usize) {
        *slot = None;
    }
    Value::Nil
}

// ============================================================================
// Shape, view & cast ops
// ============================================================================

pub(crate) fn nd_reshape(a: &[Value]) -> Result<Value, String> {
    let h = int_of(arg(a, 0)?);
    let new_shape = parse_shape(arg(a, 1)?, "tensor.nd_reshape")?;
    let t = {
        let tb = table().lock().unwrap();
        get_tensor(&tb, h, "tensor.nd_reshape")?
    };
    if new_numel(&new_shape, t.data.element_width())? != t.data.len() {
        return Err("tensor.nd_reshape: the new shape has another number of elements".into());
    }
    let out_h = alloc_tensor(NdTensor {
        shape: new_shape,
        dtype: t.dtype,
        data: t.data,
        requires_grad: t.requires_grad,
        grad: None,
        op: if t.requires_grad { TapeOp::Reshape(h) } else { TapeOp::Leaf },
    })?;
    Ok(Value::Int(out_h))
}

pub(crate) fn nd_transpose(a: &[Value]) -> Result<Value, String> {
    let h = int_of(arg(a, 0)?);
    let axes = parse_shape(arg(a, 1)?, "tensor.nd_transpose")?;
    let t = {
        let tb = table().lock().unwrap();
        get_tensor(&tb, h, "tensor.nd_transpose")?
    };
    let nd = t.shape.len();
    let axes = if axes.is_empty() {
        (0..nd).rev().collect::<Vec<_>>()
    } else {
        axes
    };
    if axes.len() != nd {
        return Err("tensor.nd_transpose: give each axis once".into());
    }
    let mut seen = vec![false; nd];
    for &ax in &axes {
        if ax >= nd || seen[ax] {
            return Err("tensor.nd_transpose: give each axis once".into());
        }
        seen[ax] = true;
    }
    let out_shape: Vec<usize> = axes.iter().map(|&ax| t.shape[ax]).collect();
    let in_st = strides_for(&t.shape);
    let out_st = strides_for(&out_shape);
    let out_data = t.data.pick(t.data.len(), (0..t.data.len()).map(|flat| {
        let mut rem = flat;
        let mut in_idx = 0usize;
        for (k, &ax) in axes.iter().enumerate() {
            let coord = rem.checked_div(out_st[k]).unwrap_or(0);
            rem = rem.checked_rem(out_st[k]).unwrap_or(0);
            in_idx += coord * in_st[ax];
        }
        in_idx
    }))?;
    let out_h = alloc_tensor(NdTensor {
        shape: out_shape,
        dtype: t.dtype,
        data: Arc::new(out_data),
        requires_grad: t.requires_grad,
        grad: None,
        op: if t.requires_grad { TapeOp::Transpose(h, axes) } else { TapeOp::Leaf },
    })?;
    Ok(Value::Int(out_h))
}

pub(crate) fn nd_slice(a: &[Value]) -> Result<Value, String> {
    let h = int_of(arg(a, 0)?);
    let dim_i = int_of(arg(a, 1)?);
    let start_i = int_of(arg(a, 2)?);
    let end_i = int_of(arg(a, 3)?);
    let t = {
        let tb = table().lock().unwrap();
        get_tensor(&tb, h, "tensor.nd_slice")?
    };
    if dim_i < 0 || (dim_i as usize) >= t.shape.len() {
        return Err("tensor.nd_slice: the tensor has no such axis".into());
    }
    let dim = dim_i as usize;
    let dlen = t.shape[dim];
    let s = start_i.max(0).min(dlen as i64) as usize;
    let e = end_i.max(s as i64).min(dlen as i64) as usize;
    let mut out_shape = t.shape.clone();
    out_shape[dim] = e - s;
    let in_st = strides_for(&t.shape);
    let out_st = strides_for(&out_shape);
    let n = new_numel(&out_shape, t.data.element_width())?;
    let out_data = t.data.pick(n, (0..n).map(|flat| {
        let mut rem = flat;
        let mut in_idx = 0usize;
        for k in 0..out_shape.len() {
            let mut coord = rem.checked_div(out_st[k]).unwrap_or(0);
            rem = rem.checked_rem(out_st[k]).unwrap_or(0);
            if k == dim {
                coord += s;
            }
            in_idx += coord * in_st[k];
        }
        in_idx
    }))?;
    let out_h = alloc_tensor(NdTensor {
        shape: out_shape,
        dtype: t.dtype,
        data: Arc::new(out_data),
        requires_grad: t.requires_grad,
        grad: None,
        op: if t.requires_grad { TapeOp::Slice(h, dim, s) } else { TapeOp::Leaf },
    })?;
    Ok(Value::Int(out_h))
}

pub(crate) fn nd_cast(a: &[Value]) -> Result<Value, String> {
    let h = int_of(arg(a, 0)?);
    let dtype = DType::parse(&str_arg(a, 1)?, "tensor.nd_cast")?;
    let t = {
        let tb = table().lock().unwrap();
        get_tensor(&tb, h, "tensor.nd_cast")?
    };
    let data = Arc::new(t.data.map(dtype, |v| v)?);
    let rg = t.requires_grad && !dtype.is_int();
    let out_h = alloc_tensor(NdTensor {
        shape: t.shape,
        dtype,
        data,
        requires_grad: rg,
        grad: None,
        op: if rg { TapeOp::Cast(h) } else { TapeOp::Leaf },
    })?;
    Ok(Value::Int(out_h))
}

// ============================================================================
// Binary / unary math & matmul with broadcasting + tape recording
// ============================================================================

pub(crate) fn nd_binop(op_code: u8, a: &[Value]) -> Result<Value, String> {
    let ah = int_of(arg(a, 0)?);
    let bh = int_of(arg(a, 1)?);
    let (ta, tb_t) = {
        let tb = table().lock().unwrap();
        (
            get_tensor(&tb, ah, "tensor.nd_binop")?,
            get_tensor(&tb, bh, "tensor.nd_binop")?,
        )
    };
    let out_shape = broadcast_shape(&ta.shape, &tb_t.shape, "tensor.nd_binop")?;
    let dtype = DType::promote(ta.dtype, tb_t.dtype);
    let n = new_numel(&out_shape, Store::width(dtype))?;
    let runs = Walk::new(&out_shape, &ta.shape, &tb_t.shape);
    let out_data = match op_code {
        0 => Store::combine(dtype, n, runs, &ta.data, &tb_t.data, |x, y| x + y),
        1 => Store::combine(dtype, n, runs, &ta.data, &tb_t.data, |x, y| x - y),
        2 => Store::combine(dtype, n, runs, &ta.data, &tb_t.data, |x, y| x * y),
        _ => Store::combine(dtype, n, runs, &ta.data, &tb_t.data, |x, y| x / y),
    }?;
    let rg = ta.requires_grad || tb_t.requires_grad;
    let op = if rg {
        match op_code {
            0 => TapeOp::Add(ah, bh),
            1 => TapeOp::Sub(ah, bh),
            2 => TapeOp::Mul(ah, bh),
            _ => TapeOp::Div(ah, bh),
        }
    } else {
        TapeOp::Leaf
    };
    Ok(Value::Int(alloc_tensor(NdTensor {
        shape: out_shape,
        dtype,
        data: Arc::new(out_data),
        requires_grad: rg,
        grad: None,
        op,
    })?))
}

pub(crate) fn nd_unary(op_code: u8, h: i64) -> Result<Value, String> {
    let t = {
        let tb = table().lock().unwrap();
        get_tensor(&tb, h, "tensor.nd_unary")?
    };
    let dtype = if t.dtype.is_int() && op_code <= 1 { DType::F64 } else { t.dtype };
    let data = match op_code {
        0 => t.data.map(dtype, f64::exp)?,
        1 => t.data.map(dtype, f64::ln)?,
        2 => t.data.map(dtype, |x| if x > 0.0 { x } else { 0.0 })?,
        _ => t.data.softmax(dtype, *t.shape.last().unwrap_or(&1).max(&1))?,
    };
    let rg = t.requires_grad;
    let op = if rg {
        match op_code {
            0 => TapeOp::Exp(h),
            1 => TapeOp::Log(h),
            2 => TapeOp::Relu(h),
            _ => TapeOp::Softmax(h),
        }
    } else {
        TapeOp::Leaf
    };
    Ok(Value::Int(alloc_tensor(NdTensor {
        shape: t.shape,
        dtype,
        data: Arc::new(data),
        requires_grad: rg,
        grad: None,
        op,
    })?))
}

pub(crate) fn nd_reduce(is_mean: bool, h: i64) -> Result<Value, String> {
    let t = {
        let tb = table().lock().unwrap();
        get_tensor(&tb, h, "tensor.nd_reduce")?
    };
    let s = t.data.sum();
    let v = if is_mean && t.data.len() > 0 {
        s / (t.data.len() as f64)
    } else {
        s
    };
    let dtype = if t.dtype.is_int() { DType::F64 } else { t.dtype };
    let rg = t.requires_grad;
    Ok(Value::Int(alloc_tensor(NdTensor {
        shape: Vec::new(),
        dtype,
        data: Arc::new(Store::collect(dtype, 1, std::iter::once(v))?),
        requires_grad: rg,
        grad: None,
        op: if rg {
            if is_mean { TapeOp::Mean(h) } else { TapeOp::Sum(h) }
        } else {
            TapeOp::Leaf
        },
    })?))
}

pub(crate) fn nd_matmul(a: &[Value]) -> Result<Value, String> {
    let ah = int_of(arg(a, 0)?);
    let bh = int_of(arg(a, 1)?);
    let (ta, tb_t) = {
        let tb = table().lock().unwrap();
        (
            get_tensor(&tb, ah, "tensor.nd_matmul")?,
            get_tensor(&tb, bh, "tensor.nd_matmul")?,
        )
    };
    if ta.shape.len() < 2 || tb_t.shape.len() < 2 {
        return Err("tensor.nd_matmul: both operands must be at least 2-D".into());
    }
    let m = ta.shape[ta.shape.len() - 2];
    let k = ta.shape[ta.shape.len() - 1];
    let kb = tb_t.shape[tb_t.shape.len() - 2];
    let n = tb_t.shape[tb_t.shape.len() - 1];
    if k != kb {
        return Err(format!("tensor.nd_matmul: inner dim mismatch {k} vs {kb}"));
    }
    let ba_shape = &ta.shape[..ta.shape.len() - 2];
    let bb_shape = &tb_t.shape[..tb_t.shape.len() - 2];
    let batch_shape = broadcast_shape(ba_shape, bb_shape, "tensor.nd_matmul")?;
    let dtype = DType::promote(ta.dtype, tb_t.dtype);
    let mut out_shape = batch_shape;
    out_shape.push(m);
    out_shape.push(n);
    let numel = new_numel(&out_shape, Store::width(dtype))?;
    let mut out_data = Store::zeros(dtype, numel)?;
    if numel > 0 {
        let runs = Walk::new(&out_shape[..out_shape.len() - 2], ba_shape, bb_shape);
        for (i, (ba, bb)) in runs.flat_map(|run| run.pairs()).enumerate() {
            let at = Product { a: ba * m * k, b: bb * k * n, out: i * m * n, m, k, n };
            matmul::multiply(dtype, &ta.data, &tb_t.data, &mut out_data, at);
        }
    }
    let rg = ta.requires_grad || tb_t.requires_grad;
    Ok(Value::Int(alloc_tensor(NdTensor {
        shape: out_shape,
        dtype,
        data: Arc::new(out_data),
        requires_grad: rg,
        grad: None,
        op: if rg { TapeOp::Matmul(ah, bh) } else { TapeOp::Leaf },
    })?))
}

// ============================================================================
// Reverse-mode autograd
// ============================================================================

pub(crate) fn nd_set_requires_grad(h: i64, flag: bool) -> Result<Value, String> {
    let mut tb = table().lock().unwrap();
    let slot = tb
        .get_mut(h as usize)
        .and_then(|s| s.as_mut())
        .ok_or_else(|| "tensor.nd_set_requires_grad: invalid or freed tensor handle".to_string())?;
    slot.requires_grad = flag;
    Ok(Value::Int(h))
}

pub(crate) fn nd_requires_grad(h: i64) -> Result<Value, String> {
    let tb = table().lock().unwrap();
    Ok(Value::Bool(get_tensor(&tb, h, "tensor.nd_requires_grad")?.requires_grad))
}

pub(crate) fn nd_zero_grad(h: i64) -> Result<Value, String> {
    let mut tb = table().lock().unwrap();
    let slot = tb
        .get_mut(h as usize)
        .and_then(|s| s.as_mut())
        .ok_or_else(|| "tensor.nd_zero_grad: invalid or freed tensor handle".to_string())?;
    slot.grad = None;
    Ok(Value::Nil)
}

pub(crate) fn nd_grad(h: i64) -> Result<Value, String> {
    let g = {
        let tb = table().lock().unwrap();
        let t = get_tensor(&tb, h, "tensor.nd_grad")?;
        t.grad.map(|g| (t.shape, t.dtype, g))
    };
    let Some((shape, dtype, grad_data)) = g else {
        return Ok(Value::Nil);
    };
    let gd = if dtype.is_int() { DType::F64 } else { dtype };
    let data = Store::F64(doubles(grad_data.len(), grad_data.iter().copied())?);
    Ok(Value::Int(alloc_tensor(NdTensor::leaf(shape, gd, data))?))
}

fn add_grad(tb: &mut [Option<NdTensor>], h: i64, delta: &[f64]) -> Result<(), String> {
    let Some(Some(t)) = tb.get_mut(h as usize) else { return Ok(()) };
    if !t.requires_grad {
        return Ok(());
    }
    if t.grad.is_none() {
        t.grad = Some(Arc::new(gradient(t.data.len())?));
    }
    // Only the tensor being visited is shared, and it is no operand of itself.
    if let Some(g) = t.grad.as_mut() {
        for (dst, &d) in Arc::make_mut(g).iter_mut().zip(delta) {
            *dst += d;
        }
    }
    Ok(())
}

/// The shape and the elements of an operand, unless the program freed it.
fn operand(tb: &[Option<NdTensor>], h: i64) -> Option<(Vec<usize>, Arc<Store>)> {
    let t = tb.get(h as usize)?.as_ref()?;
    Some((t.shape.clone(), t.data.clone()))
}

pub(crate) fn nd_backward(loss_h: i64) -> Result<Value, String> {
    let mut tb = table().lock().unwrap();
    let mut visited = std::collections::HashSet::new();
    let mut topo = Vec::new();

    fn dfs(
        tb: &[Option<NdTensor>],
        h: i64,
        visited: &mut std::collections::HashSet<i64>,
        topo: &mut Vec<i64>,
    ) -> Result<(), String> {
        if !visited.insert(h) {
            return Ok(());
        }
        let Some(Some(t)) = tb.get(h as usize) else {
            return Err("tensor.nd_backward: a tensor that this result was computed from is freed; free it afterwards".into());
        };
        match &t.op {
            TapeOp::Leaf => {}
            TapeOp::Add(a, b) | TapeOp::Sub(a, b) | TapeOp::Mul(a, b) | TapeOp::Div(a, b) | TapeOp::Matmul(a, b) => {
                dfs(tb, *a, visited, topo)?;
                dfs(tb, *b, visited, topo)?;
            }
            TapeOp::Exp(x)
            | TapeOp::Log(x)
            | TapeOp::Relu(x)
            | TapeOp::Softmax(x)
            | TapeOp::Sum(x)
            | TapeOp::Mean(x)
            | TapeOp::Reshape(x)
            | TapeOp::Transpose(x, _)
            | TapeOp::Slice(x, _, _)
            | TapeOp::Cast(x) => dfs(tb, *x, visited, topo)?,
        }
        topo.push(h);
        Ok(())
    }

    let loss = get_tensor(&tb, loss_h, "tensor.nd_backward")?;
    dfs(&tb, loss_h, &mut visited, &mut topo)?;
    let ones = doubles(loss.data.len(), std::iter::repeat(1.0))?;
    if let Some(Some(slot)) = tb.get_mut(loss_h as usize) {
        slot.grad = Some(Arc::new(ones));
    }

    for &node_h in topo.iter().rev() {
        let Some(Some(node)) = tb.get(node_h as usize).cloned() else { continue };
        let Some(dout) = node.grad.clone() else { continue };
        let n = node.data.len();
        let y = |i: usize| node.data.get(i);
        match &node.op {
            TapeOp::Leaf => {}
            TapeOp::Add(ah, bh) | TapeOp::Sub(ah, bh) | TapeOp::Mul(ah, bh) | TapeOp::Div(ah, bh) => {
                let (Some((sa, a)), Some((sb, b))) = (operand(&tb, *ah), operand(&tb, *bh)) else { continue };
                let mut ga = gradient(a.len())?;
                let mut gb = gradient(b.len())?;
                let pairs = Walk::new(&node.shape, &sa, &sb).flat_map(|run| run.pairs());
                for ((ia, ib), &dy) in pairs.zip(dout.iter()) {
                    match node.op {
                        TapeOp::Add(_, _) => { ga[ia] += dy; gb[ib] += dy; }
                        TapeOp::Sub(_, _) => { ga[ia] += dy; gb[ib] -= dy; }
                        TapeOp::Mul(_, _) => { ga[ia] += dy * b.get(ib); gb[ib] += dy * a.get(ia); }
                        _ => {
                            let y = b.get(ib);
                            ga[ia] += dy / y;
                            gb[ib] -= dy * a.get(ia) / (y * y);
                        }
                    }
                }
                add_grad(&mut tb, *ah, &ga)?;
                add_grad(&mut tb, *bh, &gb)?;
            }
            TapeOp::Exp(xh) => {
                let d = doubles(n, dout.iter().enumerate().map(|(i, &dy)| dy * y(i)))?;
                add_grad(&mut tb, *xh, &d)?;
            }
            TapeOp::Log(xh) => {
                let Some((_, x)) = operand(&tb, *xh) else { continue };
                let d = doubles(n, dout.iter().enumerate().map(|(i, &dy)| dy / x.get(i)))?;
                add_grad(&mut tb, *xh, &d)?;
            }
            TapeOp::Relu(xh) => {
                let Some((_, x)) = operand(&tb, *xh) else { continue };
                let d = doubles(n, dout.iter().enumerate().map(|(i, &dy)| if x.get(i) > 0.0 { dy } else { 0.0 }))?;
                add_grad(&mut tb, *xh, &d)?;
            }
            TapeOp::Softmax(xh) => {
                let last = *node.shape.last().unwrap_or(&1).max(&1);
                let mut d = gradient(n)?;
                for (row, (d, dy)) in d.chunks_exact_mut(last).zip(dout.chunks_exact(last)).enumerate() {
                    let dot: f64 = dy.iter().enumerate().map(|(j, &dy)| y(row * last + j) * dy).sum();
                    for (j, (d, &dy)) in d.iter_mut().zip(dy).enumerate() {
                        *d = y(row * last + j) * (dy - dot);
                    }
                }
                add_grad(&mut tb, *xh, &d)?;
            }
            TapeOp::Sum(xh) | TapeOp::Mean(xh) => {
                let Some((_, x)) = operand(&tb, *xh) else { continue };
                let scale = if matches!(node.op, TapeOp::Mean(_)) && x.len() > 0 {
                    dout[0] / (x.len() as f64)
                } else {
                    dout[0]
                };
                add_grad(&mut tb, *xh, &doubles(x.len(), std::iter::repeat(scale))?)?;
            }
            TapeOp::Matmul(ah, bh) => {
                let (Some((sa, a)), Some((sb, b))) = (operand(&tb, *ah), operand(&tb, *bh)) else { continue };
                let (batch_a, batch_b) = (&sa[..sa.len() - 2], &sb[..sb.len() - 2]);
                let (m, k, cols) = (sa[sa.len() - 2], sa[sa.len() - 1], sb[sb.len() - 1]);
                let mut ga = gradient(a.len())?;
                let mut gb = gradient(b.len())?;
                if n > 0 {
                    let runs = Walk::new(&node.shape[..node.shape.len() - 2], batch_a, batch_b);
                    for (i, (ba, bb)) in runs.flat_map(|run| run.pairs()).enumerate() {
                        let at = Product { a: ba * m * k, b: bb * k * cols, out: i * m * cols, m, k, n: cols };
                        matmul::add_gradients(&a, &b, &dout, at, &mut ga, &mut gb);
                    }
                }
                add_grad(&mut tb, *ah, &ga)?;
                add_grad(&mut tb, *bh, &gb)?;
            }
            TapeOp::Reshape(xh) | TapeOp::Cast(xh) => {
                add_grad(&mut tb, *xh, &dout)?;
            }
            TapeOp::Transpose(xh, axes) => {
                let Some((shape, x)) = operand(&tb, *xh) else { continue };
                let in_st = strides_for(&shape);
                let out_st = strides_for(&node.shape);
                let mut gx = gradient(x.len())?;
                for (flat, &dy) in dout.iter().enumerate() {
                    let mut rem = flat;
                    let mut in_idx = 0usize;
                    for (k, &ax) in axes.iter().enumerate() {
                        let coord = rem.checked_div(out_st[k]).unwrap_or(0);
                        rem = rem.checked_rem(out_st[k]).unwrap_or(0);
                        in_idx += coord * in_st[ax];
                    }
                    gx[in_idx] += dy;
                }
                add_grad(&mut tb, *xh, &gx)?;
            }
            TapeOp::Slice(xh, dim, start) => {
                let Some((shape, x)) = operand(&tb, *xh) else { continue };
                let in_st = strides_for(&shape);
                let out_st = strides_for(&node.shape);
                let mut gx = gradient(x.len())?;
                for (flat, &dy) in dout.iter().enumerate() {
                    let mut rem = flat;
                    let mut in_idx = 0usize;
                    for k in 0..node.shape.len() {
                        let mut coord = rem.checked_div(out_st[k]).unwrap_or(0);
                        rem = rem.checked_rem(out_st[k]).unwrap_or(0);
                        if k == *dim {
                            coord += *start;
                        }
                        in_idx += coord * in_st[k];
                    }
                    gx[in_idx] += dy;
                }
                add_grad(&mut tb, *xh, &gx)?;
            }
        }
    }
    Ok(Value::Nil)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_l2c_autograd_and_dtypes() {
        assert!((DType::F16.quantize(1.5) - 1.5).abs() < 1e-4);
        assert!((DType::BF16.quantize(1.5) - 1.5).abs() < 1e-4);
        let x = nd_from_list(&[
            list_val(vec![Value::Int(1), Value::Int(2)]),
            str_val("f64"),
            list_val(vec![Value::Float(1.0), Value::Float(-2.0)]),
        ])
        .unwrap();
        let w = nd_from_list(&[
            list_val(vec![Value::Int(2), Value::Int(2)]),
            str_val("f64"),
            list_val(vec![Value::Float(3.0), Value::Float(1.0), Value::Float(0.5), Value::Float(2.0)]),
        ])
        .unwrap();
        nd_set_requires_grad(int_of(&w), true).unwrap();
        let b = nd_from_list(&[
            list_val(vec![Value::Int(2)]),
            str_val("f64"),
            list_val(vec![Value::Float(0.1), Value::Float(0.2)]),
        ])
        .unwrap();
        nd_set_requires_grad(int_of(&b), true).unwrap();
        let mm = nd_matmul(&[x, w.clone()]).unwrap();
        let added = nd_binop(0, &[mm, b.clone()]).unwrap();
        let rel = nd_unary(2, int_of(&added)).unwrap();
        let loss = nd_reduce(false, int_of(&rel)).unwrap();
        nd_backward(int_of(&loss)).unwrap();
        let gw = nd_grad(int_of(&w)).unwrap();
        let gb = nd_grad(int_of(&b)).unwrap();
        // Batch: x = [1, -2]; y1 = 1*3 + (-2)*0.5 + 0.1 = 2.1 (>0), y2 = 1*1 + (-2)*2 + 0.2 = -2.8 (<=0 -> masked)
        // So dL/dw = [[1, 0], [-2, 0]], dL/db = [1, 0]
        assert_eq!(
            format!("{}", nd_to_list(int_of(&gw)).unwrap()),
            "[1.0, 0.0, -2.0, 0.0]"
        );
        assert_eq!(
            format!("{}", nd_to_list(int_of(&gb)).unwrap()),
            "[1.0, 0.0]"
        );
    }
}
