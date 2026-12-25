
// ───────────────────────── AVX2 + FMA Vectorized SIMD Kernels ──────────────
static int lumen_has_avx2_fma(void) {
    static int cached = -1;
    if (cached < 0) {
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
        cached = (__builtin_cpu_supports("avx2") && __builtin_cpu_supports("fma")) ? 1 : 0;
#else
        cached = 0;
#endif
    }
    return cached;
}

#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
__attribute__((target("avx2,fma")))
static double simd_dot_f32_avx2(const float *a, const float *b, int64_t n) {
    int64_t i = 0;
    __m256 acc0 = _mm256_setzero_ps();
    __m256 acc1 = _mm256_setzero_ps();
    __m256 acc2 = _mm256_setzero_ps();
    __m256 acc3 = _mm256_setzero_ps();
    for (; i + 32 <= n; i += 32) {
        acc0 = _mm256_fmadd_ps(_mm256_loadu_ps(a + i),      _mm256_loadu_ps(b + i),      acc0);
        acc1 = _mm256_fmadd_ps(_mm256_loadu_ps(a + i + 8),  _mm256_loadu_ps(b + i + 8),  acc1);
        acc2 = _mm256_fmadd_ps(_mm256_loadu_ps(a + i + 16), _mm256_loadu_ps(b + i + 16), acc2);
        acc3 = _mm256_fmadd_ps(_mm256_loadu_ps(a + i + 24), _mm256_loadu_ps(b + i + 24), acc3);
    }
    acc0 = _mm256_add_ps(_mm256_add_ps(acc0, acc1), _mm256_add_ps(acc2, acc3));
    for (; i + 8 <= n; i += 8) {
        acc0 = _mm256_fmadd_ps(_mm256_loadu_ps(a + i), _mm256_loadu_ps(b + i), acc0);
    }
    float tmp[8];
    _mm256_storeu_ps(tmp, acc0);
    double sum = (double)tmp[0] + tmp[1] + tmp[2] + tmp[3] + tmp[4] + tmp[5] + tmp[6] + tmp[7];
    for (; i < n; i++) sum += (double)a[i] * (double)b[i];
    return sum;
}

__attribute__((target("avx2,fma")))
static double simd_dot_f64_avx2(const double *a, const double *b, int64_t n) {
    int64_t i = 0;
    __m256d acc0 = _mm256_setzero_pd();
    __m256d acc1 = _mm256_setzero_pd();
    for (; i + 8 <= n; i += 8) {
        acc0 = _mm256_fmadd_pd(_mm256_loadu_pd(a + i),     _mm256_loadu_pd(b + i),     acc0);
        acc1 = _mm256_fmadd_pd(_mm256_loadu_pd(a + i + 4), _mm256_loadu_pd(b + i + 4), acc1);
    }
    acc0 = _mm256_add_pd(acc0, acc1);
    for (; i + 4 <= n; i += 4) {
        acc0 = _mm256_fmadd_pd(_mm256_loadu_pd(a + i), _mm256_loadu_pd(b + i), acc0);
    }
    double tmp[4];
    _mm256_storeu_pd(tmp, acc0);
    double sum = tmp[0] + tmp[1] + tmp[2] + tmp[3];
    for (; i < n; i++) sum += a[i] * b[i];
    return sum;
}

__attribute__((target("avx2,fma")))
static double simd_sum_f32_avx2(const float *a, int64_t n) {
    int64_t i = 0;
    __m256 acc0 = _mm256_setzero_ps();
    __m256 acc1 = _mm256_setzero_ps();
    for (; i + 16 <= n; i += 16) {
        acc0 = _mm256_add_ps(acc0, _mm256_loadu_ps(a + i));
        acc1 = _mm256_add_ps(acc1, _mm256_loadu_ps(a + i + 8));
    }
    acc0 = _mm256_add_ps(acc0, acc1);
    for (; i + 8 <= n; i += 8) acc0 = _mm256_add_ps(acc0, _mm256_loadu_ps(a + i));
    float tmp[8];
    _mm256_storeu_ps(tmp, acc0);
    double sum = (double)tmp[0] + tmp[1] + tmp[2] + tmp[3] + tmp[4] + tmp[5] + tmp[6] + tmp[7];
    for (; i < n; i++) sum += (double)a[i];
    return sum;
}

__attribute__((target("avx2,fma")))
static void simd_axpy_f32_avx2(float alpha, const float *x, float *y, int64_t n) {
    int64_t i = 0;
    __m256 va = _mm256_set1_ps(alpha);
    for (; i + 16 <= n; i += 16) {
        __m256 y0 = _mm256_fmadd_ps(va, _mm256_loadu_ps(x + i),     _mm256_loadu_ps(y + i));
        __m256 y1 = _mm256_fmadd_ps(va, _mm256_loadu_ps(x + i + 8), _mm256_loadu_ps(y + i + 8));
        _mm256_storeu_ps(y + i,     y0);
        _mm256_storeu_ps(y + i + 8, y1);
    }
    for (; i + 8 <= n; i += 8) {
        _mm256_storeu_ps(y + i, _mm256_fmadd_ps(va, _mm256_loadu_ps(x + i), _mm256_loadu_ps(y + i)));
    }
    for (; i < n; i++) y[i] += alpha * x[i];
}

__attribute__((target("avx2,fma")))
static void simd_add_f32_avx2(const float *a, const float *b, float *out, int64_t n) {
    int64_t i = 0;
    for (; i + 8 <= n; i += 8) {
        _mm256_storeu_ps(out + i, _mm256_add_ps(_mm256_loadu_ps(a + i), _mm256_loadu_ps(b + i)));
    }
    for (; i < n; i++) out[i] = a[i] + b[i];
}

__attribute__((target("avx2,fma")))
static void simd_mul_f32_avx2(const float *a, const float *b, float *out, int64_t n) {
    int64_t i = 0;
    for (; i + 8 <= n; i += 8) {
        _mm256_storeu_ps(out + i, _mm256_mul_ps(_mm256_loadu_ps(a + i), _mm256_loadu_ps(b + i)));
    }
    for (; i < n; i++) out[i] = a[i] * b[i];
}

__attribute__((target("avx2,fma")))
static void simd_relu_f32_avx2(const float *x, float *out, int64_t n) {
    int64_t i = 0;
    __m256 z = _mm256_setzero_ps();
    for (; i + 8 <= n; i += 8) {
        _mm256_storeu_ps(out + i, _mm256_max_ps(z, _mm256_loadu_ps(x + i)));
    }
    for (; i < n; i++) out[i] = x[i] > 0.0f ? x[i] : 0.0f;
}

typedef struct {
    int64_t m, n, k;
    const float *a;
    const float *b;
    float *c;
} LumenGemmCtx;

__attribute__((target("avx2,fma")))
static void simd_gemm_rows_avx2(int64_t r0, int64_t r1, void *ctx_p) {
    LumenGemmCtx *g = (LumenGemmCtx *)ctx_p;
    int64_t N = g->n, K = g->k;
    const float *A = g->a;
    const float *B = g->b;
    float *C = g->c;
    const int64_t KC = 256;

    for (int64_t kb = 0; kb < K; kb += KC) {
        int64_t k_end = kb + KC < K ? kb + KC : K;
        int64_t i = r0;
        for (; i + 4 <= r1; i += 4) {
            const float *a0 = A + i * K;
            const float *a1 = A + (i + 1) * K;
            const float *a2 = A + (i + 2) * K;
            const float *a3 = A + (i + 3) * K;
            float *c0 = C + i * N;
            float *c1 = C + (i + 1) * N;
            float *c2 = C + (i + 2) * N;
            float *c3 = C + (i + 3) * N;
            int64_t j = 0;
            for (; j + 16 <= N; j += 16) {
                __m256 r00 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c0 + j);
                __m256 r01 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c0 + j + 8);
                __m256 r10 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c1 + j);
                __m256 r11 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c1 + j + 8);
                __m256 r20 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c2 + j);
                __m256 r21 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c2 + j + 8);
                __m256 r30 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c3 + j);
                __m256 r31 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c3 + j + 8);
                for (int64_t p = kb; p < k_end; p++) {
                    const float *bp = B + p * N + j;
                    __m256 b0 = _mm256_loadu_ps(bp);
                    __m256 b1 = _mm256_loadu_ps(bp + 8);
                    __m256 va0 = _mm256_set1_ps(a0[p]);
                    __m256 va1 = _mm256_set1_ps(a1[p]);
                    __m256 va2 = _mm256_set1_ps(a2[p]);
                    __m256 va3 = _mm256_set1_ps(a3[p]);
                    r00 = _mm256_fmadd_ps(va0, b0, r00);
                    r01 = _mm256_fmadd_ps(va0, b1, r01);
                    r10 = _mm256_fmadd_ps(va1, b0, r10);
                    r11 = _mm256_fmadd_ps(va1, b1, r11);
                    r20 = _mm256_fmadd_ps(va2, b0, r20);
                    r21 = _mm256_fmadd_ps(va2, b1, r21);
                    r30 = _mm256_fmadd_ps(va3, b0, r30);
                    r31 = _mm256_fmadd_ps(va3, b1, r31);
                }
                _mm256_storeu_ps(c0 + j, r00);
                _mm256_storeu_ps(c0 + j + 8, r01);
                _mm256_storeu_ps(c1 + j, r10);
                _mm256_storeu_ps(c1 + j + 8, r11);
                _mm256_storeu_ps(c2 + j, r20);
                _mm256_storeu_ps(c2 + j + 8, r21);
                _mm256_storeu_ps(c3 + j, r30);
                _mm256_storeu_ps(c3 + j + 8, r31);
            }
            for (; j + 8 <= N; j += 8) {
                __m256 r00 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c0 + j);
                __m256 r10 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c1 + j);
                __m256 r20 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c2 + j);
                __m256 r30 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(c3 + j);
                for (int64_t p = kb; p < k_end; p++) {
                    __m256 b0 = _mm256_loadu_ps(B + p * N + j);
                    r00 = _mm256_fmadd_ps(_mm256_set1_ps(a0[p]), b0, r00);
                    r10 = _mm256_fmadd_ps(_mm256_set1_ps(a1[p]), b0, r10);
                    r20 = _mm256_fmadd_ps(_mm256_set1_ps(a2[p]), b0, r20);
                    r30 = _mm256_fmadd_ps(_mm256_set1_ps(a3[p]), b0, r30);
                }
                _mm256_storeu_ps(c0 + j, r00);
                _mm256_storeu_ps(c1 + j, r10);
                _mm256_storeu_ps(c2 + j, r20);
                _mm256_storeu_ps(c3 + j, r30);
            }
            for (; j < N; j++) {
                float s0 = kb == 0 ? 0.0f : c0[j];
                float s1 = kb == 0 ? 0.0f : c1[j];
                float s2 = kb == 0 ? 0.0f : c2[j];
                float s3 = kb == 0 ? 0.0f : c3[j];
                for (int64_t p = kb; p < k_end; p++) {
                    float bv = B[p * N + j];
                    s0 += a0[p] * bv;
                    s1 += a1[p] * bv;
                    s2 += a2[p] * bv;
                    s3 += a3[p] * bv;
                }
                c0[j] = s0; c1[j] = s1; c2[j] = s2; c3[j] = s3;
            }
        }
        for (; i < r1; i++) {
            const float *ai = A + i * K;
            float *ci = C + i * N;
            int64_t j = 0;
            for (; j + 8 <= N; j += 8) {
                __m256 r0 = kb == 0 ? _mm256_setzero_ps() : _mm256_loadu_ps(ci + j);
                for (int64_t p = kb; p < k_end; p++) {
                    r0 = _mm256_fmadd_ps(_mm256_set1_ps(ai[p]), _mm256_loadu_ps(B + p * N + j), r0);
                }
                _mm256_storeu_ps(ci + j, r0);
            }
            for (; j < N; j++) {
                float s = kb == 0 ? 0.0f : ci[j];
                for (int64_t p = kb; p < k_end; p++) s += ai[p] * B[p * N + j];
                ci[j] = s;
            }
        }
    }
}
#elif defined(__aarch64__) || defined(_M_ARM64)
static double simd_dot_f32_neon(const float *a, const float *b, int64_t n) {
    float32x4_t acc = vdupq_n_f32(0.0f);
    int64_t i = 0;
    for (; i + 4 <= n; i += 4) {
        acc = vfmaq_f32(acc, vld1q_f32(a + i), vld1q_f32(b + i));
    }
    double sum = (double)vaddvq_f32(acc);
    for (; i < n; i++) sum += (double)a[i] * (double)b[i];
    return sum;
}
static double simd_dot_f64_neon(const double *a, const double *b, int64_t n) {
    float64x2_t acc = vdupq_n_f64(0.0);
    int64_t i = 0;
    for (; i + 2 <= n; i += 2) {
        acc = vfmaq_f64(acc, vld1q_f64(a + i), vld1q_f64(b + i));
    }
    double sum = vaddvq_f64(acc);
    for (; i < n; i++) sum += a[i] * b[i];
    return sum;
}
static double simd_sum_f32_neon(const float *a, int64_t n) {
    float32x4_t acc = vdupq_n_f32(0.0f);
    int64_t i = 0;
    for (; i + 4 <= n; i += 4) {
        acc = vaddq_f32(acc, vld1q_f32(a + i));
    }
    double sum = (double)vaddvq_f32(acc);
    for (; i < n; i++) sum += (double)a[i];
    return sum;
}
static void simd_axpy_f32_neon(float alpha, const float *x, float *y, int64_t n) {
    float32x4_t va = vdupq_n_f32(alpha);
    int64_t i = 0;
    for (; i + 4 <= n; i += 4) {
        vst1q_f32(y + i, vfmaq_f32(vld1q_f32(y + i), va, vld1q_f32(x + i)));
    }
    for (; i < n; i++) y[i] += alpha * x[i];
}
static void simd_add_f32_neon(const float *a, const float *b, float *o, int64_t n) {
    int64_t i = 0;
    for (; i + 4 <= n; i += 4) {
        vst1q_f32(o + i, vaddq_f32(vld1q_f32(a + i), vld1q_f32(b + i)));
    }
    for (; i < n; i++) o[i] = a[i] + b[i];
}
static void simd_mul_f32_neon(const float *a, const float *b, float *o, int64_t n) {
    int64_t i = 0;
    for (; i + 4 <= n; i += 4) {
        vst1q_f32(o + i, vmulq_f32(vld1q_f32(a + i), vld1q_f32(b + i)));
    }
    for (; i < n; i++) o[i] = a[i] * b[i];
}
#endif

static void simd_gemm_rows_scalar(int64_t r0, int64_t r1, void *ctx_p) {
    typedef struct { int64_t m, n, k; const float *a; const float *b; float *c; } G;
    G *g = (G *)ctx_p;
    for (int64_t i = r0; i < r1; i++) {
        for (int64_t j = 0; j < g->n; j++) {
            float s = 0.0f;
            for (int64_t p = 0; p < g->k; p++) s += g->a[i * g->k + p] * g->b[p * g->n + j];
            g->c[i * g->n + j] = s;
        }
    }
}

double lumen_raw_simd_dot_f32(void *ap, void *bp, int64_t n) {
    if (!ap || !bp || n <= 0) return 0.0;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) return simd_dot_f32_avx2((const float *)ap, (const float *)bp, n);
#elif defined(__aarch64__) || defined(_M_ARM64)
    return simd_dot_f32_neon((const float *)ap, (const float *)bp, n);
#endif
    const float *a = (const float *)ap, *b = (const float *)bp;
    double s = 0.0;
    for (int64_t i = 0; i < n; i++) s += (double)a[i] * (double)b[i];
    return s;
}

double lumen_raw_simd_dot_f64(void *ap, void *bp, int64_t n) {
    if (!ap || !bp || n <= 0) return 0.0;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) return simd_dot_f64_avx2((const double *)ap, (const double *)bp, n);
#elif defined(__aarch64__) || defined(_M_ARM64)
    return simd_dot_f64_neon((const double *)ap, (const double *)bp, n);
#endif
    const double *a = (const double *)ap, *b = (const double *)bp;
    double s = 0.0;
    for (int64_t i = 0; i < n; i++) s += a[i] * b[i];
    return s;
}

double lumen_raw_simd_sum_f32(void *ap, int64_t n) {
    if (!ap || n <= 0) return 0.0;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) return simd_sum_f32_avx2((const float *)ap, n);
#elif defined(__aarch64__) || defined(_M_ARM64)
    return simd_sum_f32_neon((const float *)ap, n);
#endif
    const float *a = (const float *)ap;
    double s = 0.0;
    for (int64_t i = 0; i < n; i++) s += (double)a[i];
    return s;
}

void lumen_raw_simd_axpy_f32(double alpha, void *xp, void *yp, int64_t n) {
    if (!xp || !yp || n <= 0) return;
    float fa = (float)alpha;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) { simd_axpy_f32_avx2(fa, (const float *)xp, (float *)yp, n); return; }
#elif defined(__aarch64__) || defined(_M_ARM64)
    simd_axpy_f32_neon(fa, (const float *)xp, (float *)yp, n); return;
#endif
    const float *x = (const float *)xp;
    float *y = (float *)yp;
    for (int64_t i = 0; i < n; i++) y[i] += fa * x[i];
}

void lumen_raw_simd_add_f32(void *ap, void *bp, void *op, int64_t n) {
    if (!ap || !bp || !op || n <= 0) return;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) { simd_add_f32_avx2((const float *)ap, (const float *)bp, (float *)op, n); return; }
#elif defined(__aarch64__) || defined(_M_ARM64)
    simd_add_f32_neon((const float *)ap, (const float *)bp, (float *)op, n); return;
#endif
    const float *a = (const float *)ap, *b = (const float *)bp;
    float *o = (float *)op;
    for (int64_t i = 0; i < n; i++) o[i] = a[i] + b[i];
}

void lumen_raw_simd_mul_f32(void *ap, void *bp, void *op, int64_t n) {
    if (!ap || !bp || !op || n <= 0) return;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) { simd_mul_f32_avx2((const float *)ap, (const float *)bp, (float *)op, n); return; }
#elif defined(__aarch64__) || defined(_M_ARM64)
    simd_mul_f32_neon((const float *)ap, (const float *)bp, (float *)op, n); return;
#endif
    const float *a = (const float *)ap, *b = (const float *)bp;
    float *o = (float *)op;
    for (int64_t i = 0; i < n; i++) o[i] = a[i] * b[i];
}

void lumen_raw_simd_relu_f32(void *xp, void *op, int64_t n) {
    if (!xp || !op || n <= 0) return;
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    if (lumen_has_avx2_fma()) { simd_relu_f32_avx2((const float *)xp, (float *)op, n); return; }
#endif
    const float *x = (const float *)xp;
    float *o = (float *)op;
    for (int64_t i = 0; i < n; i++) o[i] = x[i] > 0.0f ? x[i] : 0.0f;
}

void lumen_raw_simd_gemm_f32(int64_t m, int64_t n, int64_t k, void *ap, void *bp, void *cp) {
    if (m <= 0 || n <= 0 || k <= 0 || !ap || !bp || !cp) return;
    struct { int64_t m, n, k; const float *a; const float *b; float *c; } ctx = {
        m, n, k, (const float *)ap, (const float *)bp, (float *)cp
    };
#if (defined(__GNUC__) || defined(__clang__)) && (defined(__x86_64__) || defined(_M_X64))
    void *fn = lumen_has_avx2_fma() ? (void *)simd_gemm_rows_avx2 : (void *)simd_gemm_rows_scalar;
#else
    void *fn = (void *)simd_gemm_rows_scalar;
#endif
    if ((uint64_t)m * (uint64_t)n * (uint64_t)k >= 32768ull) {
        lumen_raw_parallel_for(0, m, fn, &ctx);
    } else {
        ((void (*)(int64_t, int64_t, void *))fn)(0, m, &ctx);
    }
}

/* The pointer of a `simd.*` call. It is null only when there is nothing to do. */
static void *rt_simd_ptr(LumenVal v, int64_t count, const char *who) {
    uintptr_t a = lumen_mem_addr(v, who);
    if (!a && count > 0) rt_handle_die(who, "null pointer dereference");
    return (void *)a;
}

LumenVal lumen_simd_dot_f32(LumenVal av, LumenVal bv, LumenVal nv) {
    return lumen_from_double(lumen_raw_simd_dot_f32(
        rt_simd_ptr(av, lumen_to_int(nv), "simd.dot_f32"),
        rt_simd_ptr(bv, lumen_to_int(nv), "simd.dot_f32"),
        lumen_require_int(nv, "simd.dot_f32: n must be an int")));
}
LumenVal lumen_simd_dot_f64(LumenVal av, LumenVal bv, LumenVal nv) {
    return lumen_from_double(lumen_raw_simd_dot_f64(
        rt_simd_ptr(av, lumen_to_int(nv), "simd.dot_f64"),
        rt_simd_ptr(bv, lumen_to_int(nv), "simd.dot_f64"),
        lumen_require_int(nv, "simd.dot_f64: n must be an int")));
}
LumenVal lumen_simd_sum_f32(LumenVal av, LumenVal nv) {
    return lumen_from_double(lumen_raw_simd_sum_f32(
        rt_simd_ptr(av, lumen_to_int(nv), "simd.sum_f32"),
        lumen_require_int(nv, "simd.sum_f32: n must be an int")));
}
LumenVal lumen_simd_axpy_f32(LumenVal av, LumenVal xv, LumenVal yv, LumenVal nv) {
    lumen_raw_simd_axpy_f32(
        lumen_export_f64(av),
        rt_simd_ptr(xv, lumen_to_int(nv), "simd.axpy_f32"),
        rt_simd_ptr(yv, lumen_to_int(nv), "simd.axpy_f32"),
        lumen_require_int(nv, "simd.axpy_f32: n must be an int"));
    return lumen_nil();
}
LumenVal lumen_simd_add_f32(LumenVal av, LumenVal bv, LumenVal ov, LumenVal nv) {
    lumen_raw_simd_add_f32(
        rt_simd_ptr(av, lumen_to_int(nv), "simd.add_f32"),
        rt_simd_ptr(bv, lumen_to_int(nv), "simd.add_f32"),
        rt_simd_ptr(ov, lumen_to_int(nv), "simd.add_f32"),
        lumen_require_int(nv, "simd.add_f32: n must be an int"));
    return lumen_nil();
}
LumenVal lumen_simd_mul_f32(LumenVal av, LumenVal bv, LumenVal ov, LumenVal nv) {
    lumen_raw_simd_mul_f32(
        rt_simd_ptr(av, lumen_to_int(nv), "simd.mul_f32"),
        rt_simd_ptr(bv, lumen_to_int(nv), "simd.mul_f32"),
        rt_simd_ptr(ov, lumen_to_int(nv), "simd.mul_f32"),
        lumen_require_int(nv, "simd.mul_f32: n must be an int"));
    return lumen_nil();
}
LumenVal lumen_simd_relu_f32(LumenVal xv, LumenVal ov, LumenVal nv) {
    lumen_raw_simd_relu_f32(
        rt_simd_ptr(xv, lumen_to_int(nv), "simd.relu_f32"),
        rt_simd_ptr(ov, lumen_to_int(nv), "simd.relu_f32"),
        lumen_require_int(nv, "simd.relu_f32: n must be an int"));
    return lumen_nil();
}
LumenVal lumen_simd_gemm_f32(LumenVal mv, LumenVal nv, LumenVal kv, LumenVal av, LumenVal bv, LumenVal cv) {
    lumen_raw_simd_gemm_f32(
        lumen_require_int(mv, "simd.gemm_f32: m"),
        lumen_require_int(nv, "simd.gemm_f32: n"),
        lumen_require_int(kv, "simd.gemm_f32: k"),
        rt_simd_ptr(av, (lumen_to_int(mv) > 0 ? lumen_to_int(nv) : 0), "simd.gemm_f32"),
        rt_simd_ptr(bv, (lumen_to_int(mv) > 0 ? lumen_to_int(nv) : 0), "simd.gemm_f32"),
        rt_simd_ptr(cv, (lumen_to_int(mv) > 0 ? lumen_to_int(nv) : 0), "simd.gemm_f32"));
    return lumen_nil();
}
