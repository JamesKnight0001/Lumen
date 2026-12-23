//! Wave L.2c N-D multi-dtype tensor engine with NumPy broadcasting and
//! reverse-mode autograd tape (zero external crates). Matches `lumen_rt.c`.

use crate::builtins::{arg, as_f, int_of, list_val, str_arg, str_val};
use crate::interp::Value;
use std::sync::{Mutex, OnceLock};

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
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "f32" => Ok(DType::F32),
            "f64" => Ok(DType::F64),
            "i32" => Ok(DType::I32),
            "i64" => Ok(DType::I64),
            "f16" => Ok(DType::F16),
            "bf16" => Ok(DType::BF16),
            _ => Err(format!("tensor.nd: unknown dtype '{s}'")),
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
        sign | (((exp as u32) - 15 + 127) << 23) | (mant << 13)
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
    data: Vec<f64>,
    requires_grad: bool,
    grad: Option<Vec<f64>>,
    op: TapeOp,
}

fn table() -> &'static Mutex<Vec<Option<NdTensor>>> {
    static T: OnceLock<Mutex<Vec<Option<NdTensor>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(vec![None]))
}

fn alloc_tensor(t: NdTensor) -> i64 {
    let mut tb = table().lock().unwrap();
    tb.push(Some(t));
    (tb.len() - 1) as i64
}

fn get_tensor(tb: &[Option<NdTensor>], h: i64, who: &str) -> Result<NdTensor, String> {
    if h <= 0 {
        return Err(format!("{who}: invalid tensor handle"));
    }
    tb.get(h as usize)
        .and_then(|s| s.clone())
        .ok_or_else(|| format!("{who}: invalid or freed tensor handle"))
}

fn parse_shape(v: &Value, who: &str) -> Result<Vec<usize>, String> {
    let Value::List(xs) = v else {
        return Err(format!("{who}: shape must be a list of ints"));
    };
    let mut out = Vec::new();
    for item in xs.borrow().iter() {
        let d = int_of(item);
        if d < 0 {
            return Err(format!("{who}: negative dimension {d}"));
        }
        out.push(d as usize);
    }
    let max = crate::builtins::TENSOR_MAX;
    let numel = out.iter().try_fold(1usize, |p, &d| p.checked_mul(d.min(max + 1)));
    let empty = out.contains(&0);
    if out.iter().any(|&d| d > max) || (!empty && numel.map_or(true, |n| n > max)) {
        return Err(format!("tensor.nd: a tensor has at most {max} elements"));
    }
    Ok(out)
}

fn shape_numel(shape: &[usize]) -> usize {
    if shape.contains(&0) {
        return 0;
    }
    shape.iter().copied().product::<usize>()
}

fn strides_for(shape: &[usize]) -> Vec<usize> {
    let mut st = vec![1usize; shape.len()];
    for i in (0..shape.len().saturating_sub(1)).rev() {
        st[i] = st[i + 1] * shape[i + 1];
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

fn bcast_indices(
    out_shape: &[usize],
    a_shape: &[usize],
    b_shape: &[usize],
) -> Vec<(usize, usize)> {
    let nd = out_shape.len();
    let n = shape_numel(out_shape);
    let mut pa = vec![1usize; nd];
    let mut pb = vec![1usize; nd];
    for k in 0..nd {
        if k + a_shape.len() >= nd {
            pa[k] = a_shape[k + a_shape.len() - nd];
        }
        if k + b_shape.len() >= nd {
            pb[k] = b_shape[k + b_shape.len() - nd];
        }
    }
    let sa = strides_for(&pa);
    let sb = strides_for(&pb);
    let so = strides_for(out_shape);
    let mut pairs = Vec::with_capacity(n);
    for flat in 0..n {
        let mut rem = flat;
        let mut ia = 0usize;
        let mut ib = 0usize;
        for k in 0..nd {
            let coord = rem.checked_div(so[k]).unwrap_or(0);
            rem = rem.checked_rem(so[k]).unwrap_or(0);
            if pa[k] > 1 {
                ia += coord * sa[k];
            }
            if pb[k] > 1 {
                ib += coord * sb[k];
            }
        }
        pairs.push((ia, ib));
    }
    pairs
}

// ============================================================================
// Public constructors & metadata
// ============================================================================

pub(crate) fn nd_zeros(a: &[Value]) -> Result<Value, String> {
    let shape = parse_shape(arg(a, 0)?, "tensor.nd_zeros")?;
    let dtype = DType::parse(&str_arg(a, 1))?;
    let n = shape_numel(&shape);
    let h = alloc_tensor(NdTensor {
        shape,
        dtype,
        data: vec![0.0; n],
        requires_grad: false,
        grad: None,
        op: TapeOp::Leaf,
    });
    Ok(Value::Int(h))
}

pub(crate) fn nd_ones(a: &[Value]) -> Result<Value, String> {
    let shape = parse_shape(arg(a, 0)?, "tensor.nd_ones")?;
    let dtype = DType::parse(&str_arg(a, 1))?;
    let n = shape_numel(&shape);
    let one = dtype.quantize(1.0);
    let h = alloc_tensor(NdTensor {
        shape,
        dtype,
        data: vec![one; n],
        requires_grad: false,
        grad: None,
        op: TapeOp::Leaf,
    });
    Ok(Value::Int(h))
}

pub(crate) fn nd_from_list(a: &[Value]) -> Result<Value, String> {
    let shape = parse_shape(arg(a, 0)?, "tensor.nd_from_list")?;
    let dtype = DType::parse(&str_arg(a, 1))?;
    let Value::List(vs) = arg(a, 2)? else {
        return Err("tensor.nd_from_list: arg 3 must be list of numbers".into());
    };
    let n = shape_numel(&shape);
    let vb = vs.borrow();
    if vb.len() != n {
        return Err(format!(
            "tensor.nd_from_list: expected {n} elements for shape {shape:?}, got {}",
            vb.len()
        ));
    }
    let mut data = Vec::with_capacity(n);
    for v in vb.iter() {
        data.push(dtype.quantize(as_f(v)?));
    }
    let h = alloc_tensor(NdTensor {
        shape,
        dtype,
        data,
        requires_grad: false,
        grad: None,
        op: TapeOp::Leaf,
    });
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
    if t.dtype.is_int() {
        Ok(list_val(t.data.iter().map(|&x| Value::Int(x as i64)).collect()))
    } else {
        Ok(list_val(t.data.iter().map(|&x| Value::Float(x)).collect()))
    }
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
    if shape_numel(&new_shape) != t.data.len() {
        return Err("tensor.nd_reshape: numel mismatch".into());
    }
    let out_h = alloc_tensor(NdTensor {
        shape: new_shape,
        dtype: t.dtype,
        data: t.data,
        requires_grad: t.requires_grad,
        grad: None,
        op: if t.requires_grad { TapeOp::Reshape(h) } else { TapeOp::Leaf },
    });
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
        return Err("tensor.nd_transpose: axes length must equal ndim".into());
    }
    let mut seen = vec![false; nd];
    for &ax in &axes {
        if ax >= nd || seen[ax] {
            return Err("tensor.nd_transpose: invalid axes permutation".into());
        }
        seen[ax] = true;
    }
    let out_shape: Vec<usize> = axes.iter().map(|&ax| t.shape[ax]).collect();
    let in_st = strides_for(&t.shape);
    let out_st = strides_for(&out_shape);
    let n = t.data.len();
    let mut out_data = vec![0.0; n];
    for (flat, slot) in out_data.iter_mut().enumerate() {
        let mut rem = flat;
        let mut in_idx = 0usize;
        for (k, &ax) in axes.iter().enumerate() {
            let coord = rem.checked_div(out_st[k]).unwrap_or(0);
            rem = rem.checked_rem(out_st[k]).unwrap_or(0);
            in_idx += coord * in_st[ax];
        }
        *slot = t.data[in_idx];
    }
    let out_h = alloc_tensor(NdTensor {
        shape: out_shape,
        dtype: t.dtype,
        data: out_data,
        requires_grad: t.requires_grad,
        grad: None,
        op: if t.requires_grad { TapeOp::Transpose(h, axes) } else { TapeOp::Leaf },
    });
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
        return Err("tensor.nd_slice: dim out of range".into());
    }
    let dim = dim_i as usize;
    let dlen = t.shape[dim];
    let s = start_i.max(0).min(dlen as i64) as usize;
    let e = end_i.max(s as i64).min(dlen as i64) as usize;
    let mut out_shape = t.shape.clone();
    out_shape[dim] = e - s;
    let in_st = strides_for(&t.shape);
    let out_st = strides_for(&out_shape);
    let n = shape_numel(&out_shape);
    let mut out_data = vec![0.0; n];
    for (flat, slot) in out_data.iter_mut().enumerate() {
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
        *slot = t.data[in_idx];
    }
    let out_h = alloc_tensor(NdTensor {
        shape: out_shape,
        dtype: t.dtype,
        data: out_data,
        requires_grad: t.requires_grad,
        grad: None,
        op: if t.requires_grad { TapeOp::Slice(h, dim, s) } else { TapeOp::Leaf },
    });
    Ok(Value::Int(out_h))
}

pub(crate) fn nd_cast(a: &[Value]) -> Result<Value, String> {
    let h = int_of(arg(a, 0)?);
    let dtype = DType::parse(&str_arg(a, 1))?;
    let t = {
        let tb = table().lock().unwrap();
        get_tensor(&tb, h, "tensor.nd_cast")?
    };
    let data: Vec<f64> = t.data.iter().map(|&v| dtype.quantize(v)).collect();
    let rg = t.requires_grad && !dtype.is_int();
    let out_h = alloc_tensor(NdTensor {
        shape: t.shape,
        dtype,
        data,
        requires_grad: rg,
        grad: None,
        op: if rg { TapeOp::Cast(h) } else { TapeOp::Leaf },
    });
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
    let pairs = bcast_indices(&out_shape, &ta.shape, &tb_t.shape);
    let mut out_data = Vec::with_capacity(pairs.len());
    for (ia, ib) in pairs {
        let x = ta.data[ia];
        let y = tb_t.data[ib];
        let r = match op_code {
            0 => x + y,
            1 => x - y,
            2 => x * y,
            _ => x / y,
        };
        out_data.push(dtype.quantize(r));
    }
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
        data: out_data,
        requires_grad: rg,
        grad: None,
        op,
    })))
}

pub(crate) fn nd_unary(op_code: u8, h: i64) -> Result<Value, String> {
    let t = {
        let tb = table().lock().unwrap();
        get_tensor(&tb, h, "tensor.nd_unary")?
    };
    let dtype = if t.dtype.is_int() && op_code <= 1 { DType::F64 } else { t.dtype };
    let data: Vec<f64> = match op_code {
        0 => t.data.iter().map(|&x| dtype.quantize(x.exp())).collect(),
        1 => t.data.iter().map(|&x| dtype.quantize(x.ln())).collect(),
        2 => t.data.iter().map(|&x| if x > 0.0 { dtype.quantize(x) } else { 0.0 }).collect(),
        _ => {
            // softmax along last dimension
            let last = *t.shape.last().unwrap_or(&1).max(&1);
            let mut out = vec![0.0; t.data.len()];
            if last > 0 {
                for (row_i, chunk) in t.data.chunks_exact(last).enumerate() {
                    let m = chunk.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                    let exps: Vec<f64> = chunk.iter().map(|&x| (x - m).exp()).collect();
                    let s: f64 = exps.iter().sum();
                    for (j, &e) in exps.iter().enumerate() {
                        out[row_i * last + j] = dtype.quantize(e / s);
                    }
                }
            }
            out
        }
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
        data,
        requires_grad: rg,
        grad: None,
        op,
    })))
}

pub(crate) fn nd_reduce(is_mean: bool, h: i64) -> Result<Value, String> {
    let t = {
        let tb = table().lock().unwrap();
        get_tensor(&tb, h, "tensor.nd_reduce")?
    };
    let s: f64 = t.data.iter().sum();
    let v = if is_mean && !t.data.is_empty() {
        s / (t.data.len() as f64)
    } else {
        s
    };
    let dtype = if t.dtype.is_int() { DType::F64 } else { t.dtype };
    let rg = t.requires_grad;
    Ok(Value::Int(alloc_tensor(NdTensor {
        shape: Vec::new(),
        dtype,
        data: vec![dtype.quantize(v)],
        requires_grad: rg,
        grad: None,
        op: if rg {
            if is_mean { TapeOp::Mean(h) } else { TapeOp::Sum(h) }
        } else {
            TapeOp::Leaf
        },
    })))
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
    let pairs = if batch_shape.is_empty() {
        vec![(0usize, 0usize)]
    } else {
        bcast_indices(&batch_shape, ba_shape, bb_shape)
    };
    let dtype = DType::promote(ta.dtype, tb_t.dtype);
    let mut out_shape = batch_shape;
    out_shape.push(m);
    out_shape.push(n);
    let mut out_data = vec![0.0; pairs.len() * m * n];
    for (bi, (ba, bb)) in pairs.iter().enumerate() {
        let aoff = ba * m * k;
        let boff = bb * k * n;
        let ooff = bi * m * n;
        // i-p-j order: the inner loop walks a row of B and a row of the
        // output contiguously (cache-friendly, vectorizable) instead of a
        // column of B. Each output element still sums its products in
        // ascending p, so results are bit-identical to the i-j-p order.
        for i in 0..m {
            let row = &mut out_data[ooff + i * n..ooff + (i + 1) * n];
            for p in 0..k {
                let a = ta.data[aoff + i * k + p];
                let brow = &tb_t.data[boff + p * n..boff + (p + 1) * n];
                for (o, b) in row.iter_mut().zip(brow) {
                    *o += a * b;
                }
            }
            for o in row.iter_mut() {
                *o = dtype.quantize(*o);
            }
        }
    }
    let rg = ta.requires_grad || tb_t.requires_grad;
    Ok(Value::Int(alloc_tensor(NdTensor {
        shape: out_shape,
        dtype,
        data: out_data,
        requires_grad: rg,
        grad: None,
        op: if rg { TapeOp::Matmul(ah, bh) } else { TapeOp::Leaf },
    })))
}

// ============================================================================
// Reverse-mode autograd
// ============================================================================

pub(crate) fn nd_set_requires_grad(h: i64, flag: bool) -> Result<Value, String> {
    let mut tb = table().lock().unwrap();
    let slot = tb
        .get_mut(h as usize)
        .and_then(|s| s.as_mut())
        .ok_or_else(|| "tensor.nd_set_requires_grad: invalid handle".to_string())?;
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
        .ok_or_else(|| "tensor.nd_zero_grad: invalid handle".to_string())?;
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
    Ok(Value::Int(alloc_tensor(NdTensor {
        shape,
        dtype: gd,
        data: grad_data,
        requires_grad: false,
        grad: None,
        op: TapeOp::Leaf,
    })))
}

fn add_grad(tb: &mut [Option<NdTensor>], h: i64, delta: &[f64]) {
    if let Some(Some(t)) = tb.get_mut(h as usize) {
        if !t.requires_grad {
            return;
        }
        let g = t.grad.get_or_insert_with(|| vec![0.0; t.data.len()]);
        for (dst, &d) in g.iter_mut().zip(delta) {
            *dst += d;
        }
    }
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
    ) {
        if !visited.insert(h) {
            return;
        }
        let Some(Some(t)) = tb.get(h as usize) else { return };
        match &t.op {
            TapeOp::Leaf => {}
            TapeOp::Add(a, b) | TapeOp::Sub(a, b) | TapeOp::Mul(a, b) | TapeOp::Div(a, b) | TapeOp::Matmul(a, b) => {
                dfs(tb, *a, visited, topo);
                dfs(tb, *b, visited, topo);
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
            | TapeOp::Cast(x) => dfs(tb, *x, visited, topo),
        }
        topo.push(h);
    }

    let loss = get_tensor(&tb, loss_h, "tensor.nd_backward")?;
    let loss_len = loss.data.len();
    if let Some(Some(slot)) = tb.get_mut(loss_h as usize) {
        slot.grad = Some(vec![1.0; loss_len]);
    }
    dfs(&tb, loss_h, &mut visited, &mut topo);

    for &node_h in topo.iter().rev() {
        let Some(Some(node)) = tb.get(node_h as usize).cloned() else { continue };
        let Some(dout) = node.grad.clone() else { continue };
        match &node.op {
            TapeOp::Leaf => {}
            TapeOp::Add(ah, bh) | TapeOp::Sub(ah, bh) | TapeOp::Mul(ah, bh) | TapeOp::Div(ah, bh) => {
                let (Some(Some(ta)), Some(Some(tb_t))) = (tb.get(*ah as usize).cloned(), tb.get(*bh as usize).cloned()) else { continue };
                let pairs = bcast_indices(&node.shape, &ta.shape, &tb_t.shape);
                let mut ga = vec![0.0; ta.data.len()];
                let mut gb = vec![0.0; tb_t.data.len()];
                for (i, (ia, ib)) in pairs.into_iter().enumerate() {
                    let dy = dout[i];
                    match node.op {
                        TapeOp::Add(_, _) => { ga[ia] += dy; gb[ib] += dy; }
                        TapeOp::Sub(_, _) => { ga[ia] += dy; gb[ib] -= dy; }
                        TapeOp::Mul(_, _) => { ga[ia] += dy * tb_t.data[ib]; gb[ib] += dy * ta.data[ia]; }
                        _ => {
                            let y = tb_t.data[ib];
                            ga[ia] += dy / y;
                            gb[ib] -= dy * ta.data[ia] / (y * y);
                        }
                    }
                }
                add_grad(&mut tb, *ah, &ga);
                add_grad(&mut tb, *bh, &gb);
            }
            TapeOp::Exp(xh) => {
                let d: Vec<f64> = dout.iter().zip(&node.data).map(|(&dy, &y)| dy * y).collect();
                add_grad(&mut tb, *xh, &d);
            }
            TapeOp::Log(xh) => {
                let Some(Some(tx)) = tb.get(*xh as usize).cloned() else { continue };
                let d: Vec<f64> = dout.iter().zip(&tx.data).map(|(&dy, &x)| dy / x).collect();
                add_grad(&mut tb, *xh, &d);
            }
            TapeOp::Relu(xh) => {
                let Some(Some(tx)) = tb.get(*xh as usize).cloned() else { continue };
                let d: Vec<f64> = dout.iter().zip(&tx.data).map(|(&dy, &x)| if x > 0.0 { dy } else { 0.0 }).collect();
                add_grad(&mut tb, *xh, &d);
            }
            TapeOp::Softmax(xh) => {
                let last = *node.shape.last().unwrap_or(&1).max(&1);
                let mut d = vec![0.0; node.data.len()];
                if last > 0 {
                    for (ri, (yc, dc)) in node.data.chunks_exact(last).zip(dout.chunks_exact(last)).enumerate() {
                        let dot: f64 = yc.iter().zip(dc).map(|(&y, &dy)| y * dy).sum();
                        for j in 0..last {
                            d[ri * last + j] = yc[j] * (dc[j] - dot);
                        }
                    }
                }
                add_grad(&mut tb, *xh, &d);
            }
            TapeOp::Sum(xh) | TapeOp::Mean(xh) => {
                let Some(Some(tx)) = tb.get(*xh as usize).cloned() else { continue };
                let scale = if matches!(node.op, TapeOp::Mean(_)) && !tx.data.is_empty() {
                    dout[0] / (tx.data.len() as f64)
                } else {
                    dout[0]
                };
                add_grad(&mut tb, *xh, &vec![scale; tx.data.len()]);
            }
            TapeOp::Matmul(ah, bh) => {
                let (Some(Some(ta)), Some(Some(tb_t))) = (tb.get(*ah as usize).cloned(), tb.get(*bh as usize).cloned()) else { continue };
                let m = ta.shape[ta.shape.len() - 2];
                let k = ta.shape[ta.shape.len() - 1];
                let n = tb_t.shape[tb_t.shape.len() - 1];
                let ba_shape = &ta.shape[..ta.shape.len() - 2];
                let bb_shape = &tb_t.shape[..tb_t.shape.len() - 2];
                let batch_shape = &node.shape[..node.shape.len() - 2];
                let pairs = if batch_shape.is_empty() {
                    vec![(0usize, 0usize)]
                } else {
                    bcast_indices(batch_shape, ba_shape, bb_shape)
                };
                let mut ga = vec![0.0; ta.data.len()];
                let mut gb = vec![0.0; tb_t.data.len()];
                for (bi, (ba, bb)) in pairs.into_iter().enumerate() {
                    let aoff = ba * m * k;
                    let boff = bb * k * n;
                    let ooff = bi * m * n;
                    for i in 0..m {
                        for p in 0..k {
                            let mut s = 0.0;
                            for j in 0..n {
                                s += dout[ooff + i * n + j] * tb_t.data[boff + p * n + j];
                            }
                            ga[aoff + i * k + p] += s;
                        }
                    }
                    for p in 0..k {
                        for j in 0..n {
                            let mut s = 0.0;
                            for i in 0..m {
                                s += ta.data[aoff + i * k + p] * dout[ooff + i * n + j];
                            }
                            gb[boff + p * n + j] += s;
                        }
                    }
                }
                add_grad(&mut tb, *ah, &ga);
                add_grad(&mut tb, *bh, &gb);
            }
            TapeOp::Reshape(xh) | TapeOp::Cast(xh) => {
                add_grad(&mut tb, *xh, &dout);
            }
            TapeOp::Transpose(xh, axes) => {
                let Some(Some(tx)) = tb.get(*xh as usize).cloned() else { continue };
                let in_st = strides_for(&tx.shape);
                let out_st = strides_for(&node.shape);
                let mut gx = vec![0.0; tx.data.len()];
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
                add_grad(&mut tb, *xh, &gx);
            }
            TapeOp::Slice(xh, dim, start) => {
                let Some(Some(tx)) = tb.get(*xh as usize).cloned() else { continue };
                let in_st = strides_for(&tx.shape);
                let out_st = strides_for(&node.shape);
                let mut gx = vec![0.0; tx.data.len()];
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
                add_grad(&mut tb, *xh, &gx);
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
