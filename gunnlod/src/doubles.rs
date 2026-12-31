//! Numbers of type `double` for shaders.
//!
//! Metal has none, so they are kept as their bits in a `ulong`, and these functions calculate with whole numbers.
//! They round to the nearest number and keep very small ones, as Direct3D asks for.

/// The functions, for shaders whose code contains `PREFIX`.
pub const DOUBLES: &str = "
constant ulong f64_sign = 0x8000000000000000ul, f64_inf = 0x7ff0000000000000ul, f64_nan = 0x7ff8000000000000ul;
static int f64_zeros(ulong x) { uint2 p = as_type<uint2>(x); return p.y != 0u ? int(clz(p.y)) : 32 + int(clz(p.x)); }
static bool f64_isnan(ulong x) { return (x & ~f64_sign) > f64_inf; }
static bool f64_isinf(ulong x) { return (x & ~f64_sign) == f64_inf; }
static bool f64_isfinite(ulong x) { return (x & f64_inf) != f64_inf; }
static bool f64_isnormal(ulong x) { return f64_isfinite(x) && (x & f64_inf) != 0ul; }
static ulong f64_abs(ulong x) { return x & ~f64_sign; }
static ulong f64_neg(ulong x) { return x ^ f64_sign; }
// Moves to the right and remembers in the lowest bit whether something was lost.
static ulong f64_jam(ulong m, int n) {
    if (n <= 0) return m;
    if (n > 63) return ulong(m != 0ul);
    return (m >> n) | ulong((m << (64 - n)) != 0ul);
}
// The number whose highest bit is bit 62 of m, with the exponent e. Below are 10 bits to round.
static ulong f64_round(ulong sign, int e, ulong m) {
    if (e >= 2047) return sign | f64_inf;
    if (e <= 0) { m = f64_jam(m, 1 - e); e = 1; }
    ulong rest = m & 1023ul;
    m = (m + 512ul) >> 10;
    if (rest == 512ul) m &= ~1ul;
    return sign | ((ulong(e - 1) << 52) + m);
}
// The same for any m below 2 to the power of 63.
static ulong f64_pack(ulong sign, int e, ulong m) {
    if (m == 0ul) return sign;
    int n = f64_zeros(m) - 1;
    return f64_round(sign, e - n, m << n);
}
// The exponent, and the fraction with its highest bit in bit 52. Not for zero.
static int f64_open(ulong x, thread ulong& m) {
    int e = int(x >> 52) & 2047;
    m = x & 0xffffffffffffful;
    if (e != 0) { m |= 1ul << 52; return e; }
    int n = f64_zeros(m) - 11;
    m <<= n;
    return 1 - n;
}
static ulong f64_add(ulong a, ulong b) {
    if (f64_isnan(a) || f64_isnan(b)) return f64_nan;
    if (f64_abs(a) < f64_abs(b)) { ulong t = a; a = b; b = t; }
    ulong sign = a & f64_sign;
    bool differ = ((a ^ b) & f64_sign) != 0ul;
    if (f64_isinf(a)) return differ && f64_isinf(b) ? f64_nan : a;
    if (f64_abs(b) == 0ul) return f64_abs(a) == 0ul ? a & b : a;
    ulong x, y;
    int e = f64_open(a, x), f = f64_open(b, y);
    x <<= 9;
    y = f64_jam(y << 9, e - f);
    ulong m = differ ? x - y : x + y;
    return m == 0ul ? 0ul : f64_pack(sign, e + 1, m);
}
static ulong f64_sub(ulong a, ulong b) { return f64_add(a, f64_isnan(b) ? b : f64_neg(b)); }
// All 128 bits, the low ones first.
static ulong2 f64_wide(ulong a, ulong b) {
    ulong al = a & 0xfffffffful, ah = a >> 32, bl = b & 0xfffffffful, bh = b >> 32;
    ulong low = al * bl, x = ah * bl + (low >> 32), y = al * bh + (x & 0xfffffffful);
    return ulong2((y << 32) | (low & 0xfffffffful), ah * bh + (x >> 32) + (y >> 32));
}
static ulong f64_mul(ulong a, ulong b) {
    ulong sign = (a ^ b) & f64_sign;
    if (f64_isnan(a) || f64_isnan(b)) return f64_nan;
    bool zero = f64_abs(a) == 0ul || f64_abs(b) == 0ul;
    if (f64_isinf(a) || f64_isinf(b)) return zero ? f64_nan : sign | f64_inf;
    if (zero) return sign;
    ulong x, y;
    int e = f64_open(a, x) + f64_open(b, y) - 1022;
    ulong2 p = f64_wide(x << 10, y << 11);
    return f64_pack(sign, e, p.y | ulong(p.x != 0ul));
}
static ulong f64_div(ulong a, ulong b) {
    ulong sign = (a ^ b) & f64_sign;
    if (f64_isnan(a) || f64_isnan(b)) return f64_nan;
    if (f64_isinf(a)) return f64_isinf(b) ? f64_nan : sign | f64_inf;
    if (f64_isinf(b)) return sign;
    if (f64_abs(b) == 0ul) return f64_abs(a) == 0ul ? f64_nan : sign | f64_inf;
    if (f64_abs(a) == 0ul) return sign;
    ulong x, y, q = 0ul;
    int e = f64_open(a, x) - f64_open(b, y) + 1023;
    if (x < y) { x <<= 1; e -= 1; }
    for (int i = 0; i < 56; i++) {
        q <<= 1;
        if (x >= y) { x -= y; q |= 1ul; }
        x <<= 1;
    }
    return f64_round(sign, e, (q << 7) | ulong(x != 0ul));
}
static ulong2 f64_wide_jam(ulong2 m, int n) {
    if (n <= 0) return m;
    if (n > 127) return ulong2(ulong((m.x | m.y) != 0ul), 0ul);
    if (n >= 64) return ulong2(f64_jam(m.y, n - 64) | ulong(m.x != 0ul), 0ul);
    return ulong2(f64_jam(m.x, n) | (m.y << (64 - n)), m.y >> n);
}
// Rounds only once.
static ulong f64_fma(ulong a, ulong b, ulong c) {
    ulong sign = (a ^ b) & f64_sign;
    if (f64_isnan(a) || f64_isnan(b) || f64_isnan(c)) return f64_nan;
    bool zero = f64_abs(a) == 0ul || f64_abs(b) == 0ul;
    if (f64_isinf(a) || f64_isinf(b)) {
        return zero || (f64_isinf(c) && (c & f64_sign) != sign) ? f64_nan : sign | f64_inf;
    }
    if (f64_isinf(c)) return c;
    if (zero) return f64_add(sign, c);
    if (f64_abs(c) == 0ul) return f64_mul(a, b);
    // The highest bit of the fractions is bit 125 of 128, or 126 for the product.
    ulong x, y, z;
    int e = f64_open(a, x) + f64_open(b, y) - 1023, f = f64_open(c, z);
    ulong2 p = f64_wide(x << 10, y << 11), q = ulong2(0ul, z << 9);
    ulong other = c & f64_sign;
    if (e < f || (e == f && (p.y < q.y || (p.y == q.y && p.x < q.x)))) {
        ulong2 m = p; p = q; q = m;
        int g = e; e = f; f = g;
        ulong s = sign; sign = other; other = s;
    }
    q = f64_wide_jam(q, e - f);
    ulong2 m;
    if (sign == other) {
        m.x = p.x + q.x;
        m.y = p.y + q.y + ulong(m.x < p.x);
    } else {
        // With an exponent that is higher by one, a product can still be larger.
        if (p.y < q.y || (p.y == q.y && p.x < q.x)) { ulong2 t = p; p = q; q = t; sign = other; }
        m.x = p.x - q.x;
        m.y = p.y - q.y - ulong(p.x < q.x);
    }
    if ((m.x | m.y) == 0ul) return 0ul;
    e += 1;
    if (m.y == 0ul) { m = ulong2(0ul, m.x >> 1 | (m.x & 1ul)); e -= 63; }
    int n = f64_zeros(m.y) - 1;
    if (n > 0) { m.y = (m.y << n) | (m.x >> (64 - n)); m.x <<= n; }
    if (n < 0) { m.x |= m.y & 1ul; m.y >>= 1; }
    return f64_round(sign, e - n, m.y | ulong(m.x != 0ul));
}

// A whole number with the same order.
static long f64_order(ulong x) { return x & f64_sign ? -long(f64_abs(x)) : long(x); }
static bool f64_eq(ulong a, ulong b) { return !f64_isnan(a) && !f64_isnan(b) && f64_order(a) == f64_order(b); }
static bool f64_lt(ulong a, ulong b) { return !f64_isnan(a) && !f64_isnan(b) && f64_order(a) < f64_order(b); }
static bool f64_le(ulong a, ulong b) { return !f64_isnan(a) && !f64_isnan(b) && f64_order(a) <= f64_order(b); }
static bool f64_unordered(ulong a, ulong b) { return f64_isnan(a) || f64_isnan(b); }
static ulong f64_min(ulong a, ulong b) { return f64_isnan(a) ? b : f64_isnan(b) || f64_order(a) < f64_order(b) ? a : b; }
static ulong f64_max(ulong a, ulong b) { return f64_isnan(a) ? b : f64_isnan(b) || f64_order(a) >= f64_order(b) ? a : b; }
static ulong f64_saturate(ulong x) { return f64_min(f64_max(x, 0ul), 0x3ff0000000000000ul); }

static ulong f64_from_ulong(ulong x) {
    return x >> 63 ? f64_round(0ul, 1086, (x >> 1) | (x & 1ul)) : f64_pack(0ul, 1085, x);
}
static ulong f64_from_long(long x) { return x < 0 ? f64_neg(f64_from_ulong(0ul - ulong(x))) : f64_from_ulong(ulong(x)); }
static ulong f64_from_float(float x) {
    uint bits = as_type<uint>(x);
    ulong sign = ulong(bits >> 31) << 63;
    int e = int(bits >> 23) & 255;
    ulong m = bits & 0x7fffffu;
    if (e == 255) return m != 0ul ? f64_nan : sign | f64_inf;
    if (e == 0) return f64_pack(sign, 1023 - 126 + 39, m);
    return sign | (ulong(e + 896) << 52) | (m << 29);
}
static float f64_to_float(ulong x) {
    uint sign = uint(x >> 32) & 0x80000000u;
    if (f64_isnan(x)) return as_type<float>(0x7fc00000u);
    if (f64_isinf(x)) return as_type<float>(sign | 0x7f800000u);
    if (f64_abs(x) == 0ul) return as_type<float>(sign);
    ulong m;
    int e = f64_open(x, m) - 896;
    if (e >= 255) return as_type<float>(sign | 0x7f800000u);
    // The highest bit is bit 30, and 7 bits are rounded.
    uint n = uint(f64_jam(m, e <= 0 ? 23 - e : 22));
    e = max(e, 1);
    uint rest = n & 127u;
    n = (n + 64u) >> 7;
    if (rest == 64u) n &= ~1u;
    return as_type<float>(sign | ((uint(e - 1) << 23) + n));
}
// Without the fraction, and with the nearest number there is for those that are too large.
static ulong f64_to_ulong(ulong x) {
    int e = (int(x >> 52) & 2047) - 1023;
    if (f64_isnan(x) || x >> 63 || e < 0) return 0ul;
    if (e > 63) return ~0ul;
    ulong m = (x & 0xffffffffffffful) | (1ul << 52);
    return e >= 52 ? m << (e - 52) : m >> (52 - e);
}
static long f64_to_long(ulong x) {
    if (f64_isnan(x)) return 0;
    ulong m = f64_to_ulong(f64_abs(x));
    if (x >> 63) return m >= f64_sign ? long(f64_sign) : -long(m);
    return m >= f64_sign ? 0x7fffffffffffffffl : long(m);
}
static uint f64_to_uint(ulong x) { ulong n = f64_to_ulong(x); return n > 0xfffffffful ? ~0u : uint(n); }
static int f64_to_int(ulong x) {
    long n = f64_to_long(x);
    return n > 2147483647l ? 2147483647 : n < -2147483648l ? int(0x80000000u) : int(n);
}
";
const PREFIX: &str = "f64_";

/// What a shader with this code needs in front of it.
pub fn needed(code: &str) -> &'static str {
    if code.contains(PREFIX) { DOUBLES } else { "" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::compute_pipeline;
    use crate::metal::{self, Id, Obj, Size};

    /// Numbers of all sizes, and many that are close to each other or special.
    fn numbers(count: usize) -> Vec<[u64; 3]> {
        const SPECIAL: [f64; 14] = [
            0.0, -0.0, 1.0, -1.0, 0.5, 3.0, f64::MAX, f64::MIN_POSITIVE, 5e-324, 1e-310, f64::INFINITY, f64::NEG_INFINITY,
            f64::NAN, 4294967295.5,
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        (0..count).map(|i| {
            let mut one = || {
                let n = next();
                match n % 8 {
                    0 => SPECIAL[(n >> 8) as usize % SPECIAL.len()].to_bits(),
                    1 => next(),
                    2 => ((n >> 8) as i32 as f64 / 16.0).to_bits(),
                    // Few bits in the fraction, so that halves have to be rounded.
                    3 => (next() & 0x8000_0000_0000_0000) | (1023 + n % 4) << 52 | (next() & 0xf) << 48 | next() & 3,
                    4 => (next() & 0x800f_ffff_ffff_ffff) | (n >> 8) % 60 << 52,
                    5 => (next() & 0x800f_ffff_ffff_ffff) | (860 + (n >> 8) % 60) << 52,
                    _ => (next() & 0x800f_ffff_ffff_ffff) | (990 + (n >> 8) % 70) << 52,
                }
            };
            let (a, b, mut c) = (one(), one(), one());
            if i % 4 == 0 {
                // Almost the opposite of the product.
                c = (-(f64::from_bits(a) * f64::from_bits(b))).to_bits() ^ (i as u64 >> 2 & 3);
            }
            [a, b, c]
        }).collect()
    }
    #[test]
    fn same_as_the_processor() {
        const COUNT: usize = 200_000;
        const RESULTS: usize = 17;
        let source = format!("#include <metal_stdlib>\nusing namespace metal;\n{DOUBLES}
kernel void test(const device ulong* in [[buffer(0)]], device ulong* out [[buffer(1)]], uint i [[thread_position_in_grid]]) {{
    ulong a = in[i * 3], b = in[i * 3 + 1], c = in[i * 3 + 2];
    out += i * {RESULTS};
    out[0] = f64_add(a, b); out[1] = f64_sub(a, b); out[2] = f64_mul(a, b); out[3] = f64_div(a, b); out[4] = f64_fma(a, b, c);
    out[5] = ulong(f64_eq(a, b)) | ulong(f64_lt(a, b)) << 1 | ulong(f64_le(a, b)) << 2 | ulong(f64_unordered(a, b)) << 3;
    out[6] = f64_min(a, b); out[7] = f64_max(a, b); out[8] = f64_from_ulong(a); out[9] = f64_from_long(long(a));
    out[10] = as_type<uint>(f64_to_float(a)); out[11] = f64_from_float(as_type<float>(uint(a)));
    out[12] = f64_to_ulong(a); out[13] = ulong(f64_to_long(a)); out[14] = f64_to_uint(a); out[15] = uint(f64_to_int(a));
    out[16] = f64_saturate(a);
}}");
        let shader = compute_pipeline(&source, "test").expect("Metal does not accept the functions");
        let device = metal::device().unwrap();
        let input = numbers(COUNT);
        let buffer = |len: usize| Obj::owned(msg!(device, "newBufferWithLength:options:", len => usize, 0 => usize; Id)).unwrap();
        let (from, to) = (buffer(COUNT * 24), buffer(COUNT * RESULTS * 8));
        let contents = |b: &Obj| msg!(b.0, "contents"; *mut u64);
        unsafe { std::ptr::copy_nonoverlapping(input.as_ptr() as *const u64, contents(&from), COUNT * 3) };
        let queue = Obj::owned(msg!(device, "newCommandQueue"; Id)).unwrap();
        let commands = msg!(queue.0, "commandBuffer"; Id);
        let e = msg!(commands, "computeCommandEncoder"; Id);
        msg!(e, "setComputePipelineState:", shader.0 => Id; ());
        msg!(e, "setBuffer:offset:atIndex:", from.0 => Id, 0 => usize, 0 => usize; ());
        msg!(e, "setBuffer:offset:atIndex:", to.0 => Id, 0 => usize, 1 => usize; ());
        msg!(e, "dispatchThreads:threadsPerThreadgroup:", Size { width: COUNT, height: 1, depth: 1 } => Size,
            Size { width: 32, height: 1, depth: 1 } => Size; ());
        msg!(e, "endEncoding"; ());
        msg!(commands, "commit"; ());
        msg!(commands, "waitUntilCompleted"; ());

        let results = unsafe { std::slice::from_raw_parts(contents(&to), COUNT * RESULTS) };
        for (all, got) in input.iter().zip(results.chunks(RESULTS)) {
            let [a, b, c] = all.map(f64::from_bits);
            let small = f32::from_bits(all[0] as u32);
            let bits = |x: f64| if x.is_nan() { f64::NAN.to_bits() } else { x.to_bits() };
            let compared = u64::from(a == b) | u64::from(a < b) << 1 | u64::from(a <= b) << 2 | u64::from(a.is_nan() || b.is_nan()) << 3;
            let single = if a.is_nan() { 0x7fc0_0000 } else { (a as f32).to_bits() };
            let expected = [
                bits(a + b), bits(a - b), bits(a * b), bits(a / b), bits(a.mul_add(b, c)), compared, bits(a.min(b)), bits(a.max(b)),
                bits(all[0] as f64), bits(all[0] as i64 as f64), single.into(), bits(small.into()), a as u64, a as i64 as u64,
                u64::from(a as u32), u64::from(a as i32 as u32), bits(a.max(0.0).min(1.0)),
            ];
            for (n, (got, expected)) in got.iter().zip(expected).enumerate() {
                let (x, y) = (f64::from_bits(*got), f64::from_bits(expected));
                // Which zero or which kind of no number it is does not matter there.
                let is_same = (matches!(n, 6 | 7 | 16) && x == y) || (n < 10 && x.is_nan() && y.is_nan());
                assert!(*got == expected || is_same, "result {n} of {a:e} {b:e} {c:e}: {got:#x} instead of {expected:#x}");
            }
        }
    }
}
