//! The functions that HLSL itself has.
use super::code::*;
use super::lower::{Lower, Place, Root, Val};
use super::tree::*;
use super::Result;
use crate::op::*;
use std::f32::consts::{FRAC_PI_2, PI};
use std::rc::Rc;

const NAMES: &str = " abs acos all AllMemoryBarrier AllMemoryBarrierWithGroupSync any asfloat asin asint asuint atan atan2 ceil \
    clamp clip cos cosh countbits cross D3DCOLORtoUBYTE4 ddx ddx_coarse ddx_fine ddy ddy_coarse ddy_fine degrees determinant \
    DeviceMemoryBarrier DeviceMemoryBarrierWithGroupSync distance dot dst exp exp2 f16tof32 f32tof16 faceforward firstbithigh \
    firstbitlow floor fma fmod frac frexp fwidth GetRenderTargetSampleCount GroupMemoryBarrier GroupMemoryBarrierWithGroupSync \
    InterlockedAdd InterlockedAnd InterlockedCompareExchange InterlockedCompareStore InterlockedExchange InterlockedMax \
    InterlockedMin InterlockedOr InterlockedXor isfinite isinf isnan ldexp length lerp lit log log10 log2 mad max min modf mul \
    normalize pow radians rcp reflect refract reversebits round rsqrt saturate sign sin sincos sinh smoothstep sqrt step tan \
    tanh transpose trunc tex1D tex1Dbias tex1Dgrad tex1Dlod tex1Dproj tex2D tex2Dbias tex2Dgrad tex2Dlod tex2Dproj tex3D \
    tex3Dbias tex3Dgrad tex3Dlod tex3Dproj texCUBE texCUBEbias texCUBEgrad texCUBElod texCUBEproj errorf printf abort ";
pub fn is_known(name: &str) -> bool {
    NAMES.contains(&format!(" {name} "))
}

/// How many arguments a function takes.
fn count_of(name: &str) -> std::ops::RangeInclusive<usize> {
    match name {
        _ if name.contains("MemoryBarrier") || name == "GetRenderTargetSampleCount" || name == "abort" => 0..=0,
        _ if name.ends_with("grad") => 4..=4,
        "tex1D" | "tex2D" | "tex3D" | "texCUBE" => 2..=4,
        "InterlockedCompareExchange" => 4..=4,
        "InterlockedCompareStore" | "InterlockedExchange" => 3..=3,
        _ if name.starts_with("Interlocked") => 2..=3,
        "errorf" | "printf" => 1..=64,
        "clamp" | "faceforward" | "fma" | "lerp" | "lit" | "mad" | "refract" | "sincos" | "smoothstep" => 3..=3,
        "atan2" | "cross" | "distance" | "dot" | "dst" | "fmod" | "frexp" | "ldexp" | "max" | "min" | "modf" | "mul" | "pow"
        | "reflect" | "step" => 2..=2,
        _ if name.starts_with("tex") => 2..=2,
        _ => 1..=1,
    }
}

impl Lower<'_> {
    pub fn intrinsic(&mut self, e: &Expr, name: &Rc<str>, arguments: &[Expr]) -> Result<Val> {
        if !is_known(name) {
            return self.fail(format!("undeclared identifier '{name}'"));
        }
        if !count_of(name).contains(&arguments.len()) {
            return self.fail(format!("'{name}': no matching {} parameter intrinsic function", arguments.len()));
        }
        // These write some of their arguments.
        match &**name {
            "sincos" | "modf" | "frexp" => return self.several_results(e, name, arguments),
            _ if name.starts_with("Interlocked") => {
                let p = self.place_of(&arguments[0])?;
                return self.atomic(&p, &name[11..], &arguments[1..]);
            }
            "errorf" | "printf" | "abort" => {
                crate::once(format!("a shader uses {name}, which does nothing"));
                return Ok(Val::new(Type::Void, Vec::new()));
            }
            _ => {}
        }
        let mut all = Vec::new();
        for a in arguments {
            all.push(self.expr(a)?);
        }
        self.spot = e.spot;
        if let Some(rest) = name.strip_prefix("tex") {
            return self.old_sample(rest, all);
        }
        match all.len() {
            0 => self.without_arguments(name),
            1 => {
                let a = all.pop().unwrap();
                let Some(n) = a.ty.num() else { return self.fail(format!("'{name}' needs a number")) };
                self.of_one(name, a, n)
            }
            _ => self.of_several(name, all),
        }
    }
    fn without_arguments(&mut self, name: &str) -> Result<Val> {
        if name == "GetRenderTargetSampleCount" {
            let (v, i) = self.code.push_many(SAMPLE_INFO, 1, vec![Arg::Rasterizer]);
            i.flags = 1 << 11;
            return Ok(Val::of(Base::Uint, v));
        }
        const THREADS: u32 = 1 << 11;
        const SHARED: u32 = 1 << 12;
        const EVERYWHERE: u32 = 1 << 14;
        let (kind, threads) = match name.strip_suffix("WithGroupSync") {
            Some(kind) => (kind, THREADS),
            None => (name, 0),
        };
        let flags = match kind {
            "GroupMemoryBarrier" => SHARED,
            "DeviceMemoryBarrier" => EVERYWHERE,
            _ => SHARED | EVERYWHERE,
        };
        self.code.push(SYNC, Vec::new(), Vec::new()).flags = flags | threads;
        Ok(Val::new(Type::Void, Vec::new()))
    }

    // --- Helpers ---

    fn floats(&mut self, v: Val) -> Val {
        self.with_base(v, Base::Float)
    }
    fn exact(&mut self, a: &[V], f: impl Fn(f32) -> f32) -> Option<Vec<V>> {
        a.iter().map(|v| v.bits().map(|b| float(f(f32::from_bits(b))))).collect()
    }
    /// A polynomial with the highest factor first.
    fn polynomial(&mut self, x: &[V], factors: &[f32]) -> Vec<V> {
        let mut sum = vec![float(factors[0]); x.len()];
        for f in &factors[1..] {
            sum = self.op3(MAD, &sum, x, &[float(*f)]);
        }
        sum
    }
    fn arc_cosine(&mut self, x: &[V]) -> Vec<V> {
        let size = self.absolute(x);
        let p = self.polynomial(&size, &[-0.018_729_3, 0.074_261, -0.212_114_4, 1.570_728_8]);
        let rest = self.minus(&[float(1.0)], &size);
        let root = self.op1(SQRT, &rest);
        let positive = self.op2(MUL, &p, &root);
        let other = self.minus(&[float(PI)], &positive);
        let is_negative = self.op2(LT, x, &[ZERO]);
        self.op3(MOVC, &is_negative, &other, &positive)
    }
    /// The arc tangent of a number that is not larger than 1.
    fn arc_tangent(&mut self, t: &[V]) -> Vec<V> {
        let square = self.op2(MUL, t, t);
        let p = self.polynomial(&square, &[-0.013_480_47, 0.057_477_314, -0.121_239_07, 0.195_635_93, -0.332_994_6, 0.999_995_6]);
        self.op2(MUL, &p, t)
    }
    fn exponent(&mut self, x: &[V]) -> Vec<V> {
        let scaled = self.op2(MUL, x, &[float(std::f32::consts::LOG2_E)]);
        self.op1(EXP, &scaled)
    }
    fn length(&mut self, v: &[V]) -> V {
        let square = self.code.dot(v, v);
        self.code.one(SQRT, &[square.into()])
    }
    pub fn derivative(&mut self, op: u32, a: &[V]) -> Vec<V> {
        self.op1(op, a)
    }

    // --- One argument ---

    fn of_one(&mut self, name: &str, a: Val, n: Num) -> Result<Val> {
        let is_whole = n.base != Base::Float;
        let needs_whole = matches!(name, "countbits" | "reversebits" | "firstbithigh" | "firstbitlow" | "f16tof32" | "asfloat");
        if self.is_old() && (needs_whole || matches!(name, "asint" | "asuint" | "f32tof16" | "isinf" | "isfinite")) {
            return self.fail(format!("'{name}' needs shader model 4 or higher"));
        }
        let ty = |base| Type::Num(n.with(base));
        // Those that do not need floats
        match name {
            "abs" if is_whole && !self.is_old() => {
                let a = if n.base == Base::Bool { self.with_base(a, Base::Int) } else { a };
                if n.base == Base::Uint {
                    return Ok(a);
                }
                let other = self.op1(INEG, &a.v);
                return Ok(Val::new(a.ty, self.op2(IMAX, &a.v, &other)));
            }
            "abs" => {
                let v = self.absolute(&a.v);
                return Ok(Val::new(a.ty, v));
            }
            "asfloat" => return Ok(Val::new(ty(Base::Float), a.v)),
            "asint" | "asuint" => return Ok(Val::new(ty(if name == "asint" { Base::Int } else { Base::Uint }), a.v)),
            "any" | "all" => {
                let b = self.with_base(a, Base::Bool);
                let mut sum = b.v[0];
                for v in &b.v[1..] {
                    sum = if name == "any" { self.either(sum, *v) } else { self.both(sum, *v) };
                }
                return Ok(Val::of(Base::Bool, vec![sum]));
            }
            "countbits" | "reversebits" => {
                let a = self.with_base(a, Base::Uint);
                return Ok(Val::new(a.ty, self.op1(if name == "countbits" { COUNTBITS } else { BFREV }, &a.v)));
            }
            "firstbitlow" => return Ok(Val::new(ty(Base::Uint), self.op1(FIRSTBIT_LO, &a.v))),
            "firstbithigh" => {
                // The instruction counts from the other end.
                let place = self.op1(if n.base == Base::Int { FIRSTBIT_SHI } else { FIRSTBIT_HI }, &a.v);
                let other = self.all(place.len(), |l, i| l.code.one(IADD, &[V::Bits(31).into(), minus(place[i])]));
                let has_none = self.op2(IEQ, &place, &[V::Bits(u32::MAX)]);
                return Ok(Val::new(ty(Base::Uint), self.op3(MOVC, &has_none, &place, &other)));
            }
            "f16tof32" => return Ok(Val::new(ty(Base::Float), self.op1(F16TOF32, &a.v))),
            "transpose" => {
                let v = (0..n.columns).flat_map(|c| (0..n.rows).map(move |r| (r * n.columns + c) as usize)).map(|i| a.v[i]).collect();
                let turned = Num { rows: n.columns, columns: n.rows, form: Form::Matrix, ..n };
                return Ok(Val::new(Type::Num(turned), v));
            }
            "sign" => {
                let (less, zero) = if n.base == Base::Float || self.is_old() { (LT, ZERO) } else { (ILT, ZERO) };
                let over = self.op2(less, &[zero], &a.v);
                let under = self.op2(less, &a.v, &[zero]);
                let over = self.all(over.len(), |l, i| l.convert(over[i], Base::Bool, Base::Int));
                let under = self.all(under.len(), |l, i| l.convert(under[i], Base::Bool, Base::Int));
                let ty = ty(Base::Int);
                return self.binary("-", Val::new(ty.clone(), over), Val::new(ty, under));
            }
            _ => {}
        }
        let a = self.floats(a);
        let x = &a.v;
        let v = match name {
            "floor" => self.op1(ROUND_NI, x),
            "ceil" => self.op1(ROUND_PI, x),
            "round" => self.op1(ROUND_NE, x),
            "trunc" => self.op1(ROUND_Z, x),
            "frac" => self.op1(FRC, x),
            "sqrt" => self.op1(SQRT, x),
            "rsqrt" => self.op1(RSQ, x),
            "rcp" => self.op2(DIV, &[float(1.0)], x),
            "exp2" => self.op1(EXP, x),
            "log2" => self.op1(LOG, x),
            "exp" => match self.exact(x, f32::exp) {
                Some(v) => v,
                None => self.exponent(x),
            },
            "log" | "log10" => {
                let y = self.op1(LOG, x);
                self.op2(MUL, &y, &[float(if name == "log" { std::f32::consts::LN_2 } else { std::f32::consts::LOG10_2 })])
            }
            "degrees" => self.op2(MUL, x, &[float(180.0 / PI)]),
            "radians" => self.op2(MUL, x, &[float(PI / 180.0)]),
            "saturate" => self.all(x.len(), |l, i| l.code.saturate(x[i])),
            "sin" => x.iter().map(|v| self.code.circle(*v)[0]).collect(),
            "cos" => x.iter().map(|v| self.code.circle(*v)[1]).collect(),
            "tan" => x.iter().map(|v| {
                let [s, c] = self.code.circle(*v);
                self.code.one(DIV, &[s.into(), c.into()])
            }).collect(),
            "sinh" | "cosh" | "tanh" => {
                let up = self.exponent(x);
                let minus = self.negated(x);
                let down = self.exponent(&minus);
                let (sum, difference) = (self.op2(ADD, &up, &down), self.minus(&up, &down));
                match name {
                    "sinh" => self.op2(MUL, &difference, &[float(0.5)]),
                    "cosh" => self.op2(MUL, &sum, &[float(0.5)]),
                    _ => self.op2(DIV, &difference, &sum),
                }
            }
            "acos" => match self.exact(x, f32::acos) {
                Some(v) => v,
                None => self.arc_cosine(x),
            },
            "asin" => match self.exact(x, f32::asin) {
                Some(v) => v,
                None => {
                    let v = self.arc_cosine(x);
                    self.minus(&[float(FRAC_PI_2)], &v)
                }
            },
            "atan" => match self.exact(x, f32::atan) {
                Some(v) => v,
                None => {
                    let size = self.absolute(x);
                    let is_large = self.op2(LT, &[float(1.0)], &size);
                    let turned = self.op2(DIV, &[float(1.0)], &size);
                    let t = self.op3(MOVC, &is_large, &turned, &size);
                    let small = self.arc_tangent(&t);
                    let large = self.minus(&[float(FRAC_PI_2)], &small);
                    let v = self.op3(MOVC, &is_large, &large, &small);
                    let other = self.negated(&v);
                    let is_negative = self.op2(LT, x, &[ZERO]);
                    self.op3(MOVC, &is_negative, &other, &v)
                }
            },
            "ddx" | "ddx_coarse" | "ddx_fine" | "ddy" | "ddy_coarse" | "ddy_fine" => {
                let is_new = self.target.major >= 5;
                let op = match (name, is_new) {
                    ("ddx" | "ddx_coarse", true) => DERIV_X_COARSE,
                    ("ddx_fine", true) => DERIV_X_FINE,
                    ("ddy" | "ddy_coarse", true) => DERIV_Y_COARSE,
                    ("ddy_fine", true) => DERIV_Y_FINE,
                    (n, _) => if n.starts_with("ddx") { DERIV_X } else { DERIV_Y },
                };
                self.derivative(op, x)
            }
            "fwidth" => {
                let ops = if self.target.major >= 5 { [DERIV_X_COARSE, DERIV_Y_COARSE] } else { [DERIV_X, DERIV_Y] };
                let [dx, dy] = ops.map(|op| {
                    let d = self.op1(op, x);
                    self.absolute(&d)
                });
                self.op2(ADD, &dx, &dy)
            }
            "clip" => {
                let is_under = self.op2(LT, x, &[ZERO]);
                let any = is_under[1..].iter().fold(is_under[0], |sum, v| self.either(sum, *v));
                self.discard(any);
                return Ok(Val::new(Type::Void, Vec::new()));
            }
            "length" => return Ok(Val::of(Base::Float, vec![self.length(x)])),
            "normalize" => {
                let square = self.code.dot(x, x);
                let factor = self.code.one(RSQ, &[square.into()]);
                self.op2(MUL, x, &[factor])
            }
            "determinant" => return self.determinant(x, n),
            "isnan" => return Ok(Val::new(ty(Base::Bool), self.op2(NE, x, x))),
            "isinf" | "isfinite" => {
                const INFINITE: V = V::Bits(0x7f80_0000);
                let bits = self.op2(AND, x, &[V::Bits(if name == "isinf" { 0x7fff_ffff } else { 0x7f80_0000 })]);
                let v = self.op2(if name == "isinf" { IEQ } else { INE }, &bits, &[INFINITE]);
                return Ok(Val::new(ty(Base::Bool), v));
            }
            "f32tof16" => return Ok(Val::new(ty(Base::Uint), self.op1(F32TOF16, x))),
            "D3DCOLORtoUBYTE4" => {
                let a = self.cast(a, &Type::vector(Base::Float, 4))?;
                let turned = [a.v[2], a.v[1], a.v[0], a.v[3]];
                let large = self.op2(MUL, &turned, &[float(255.001_95)]);
                let v = self.all(4, |l, i| l.convert(large[i], Base::Float, Base::Int));
                return Ok(Val::of(Base::Int, v));
            }
            _ => return self.fail(format!("'{name}' is not supported by this compiler")),
        };
        Ok(Val::new(a.ty.clone(), v))
    }
    fn determinant(&mut self, m: &[V], n: Num) -> Result<Val> {
        let size = n.rows as usize;
        if n.rows != n.columns {
            return self.fail("'determinant' needs a square matrix");
        }
        fn inner(l: &mut Lower, m: &[V], size: usize) -> V {
            if size == 1 {
                return m[0];
            }
            let mut sum = ZERO;
            for c in 0..size {
                let rest: Vec<V> = (size..size * size).filter(|i| i % size != c).map(|i| m[i]).collect();
                let part = inner(l, &rest, size - 1);
                let factor = if c % 2 == 0 { Src::from(m[c]) } else { minus(m[c]) };
                sum = l.code.one(MAD, &[factor, part.into(), sum.into()]);
            }
            sum
        }
        let v = inner(self, m, size);
        Ok(Val::of(Base::Float, vec![v]))
    }

    // --- Several arguments ---

    fn of_several(&mut self, name: &str, mut all: Vec<Val>) -> Result<Val> {
        if name == "mul" {
            let b = all.pop().unwrap();
            return self.multiply(all.pop().unwrap(), b);
        }
        if all.iter().any(|v| v.ty.num().is_none()) {
            return self.fail(format!("'{name}' needs numbers"));
        }
        if name == "dot" && all.iter().any(|v| v.v.len() > 4) {
            return self.fail("'dot' needs vectors");
        }
        if matches!(name, "min" | "max" | "clamp" | "mad" | "fma" | "dot") {
            return self.of_any_base(name, all);
        }
        // `refract` and `lit` have single numbers among their arguments.
        if name == "refract" {
            let factor = all.pop().unwrap();
            let factor = self.cast(factor, &Type::FLOAT)?.v[0];
            let b = all.pop().unwrap();
            let (n, i, normal) = self.both_floats(all.pop().unwrap(), b)?;
            // 1 - eta * eta * (1 - dot(n, i) * dot(n, i)), and nothing if that is below 0
            let d = self.code.dot(&normal, &i);
            let rest = self.code.one(MAD, &[minus(d), d.into(), float(1.0).into()]);
            let square = self.code.one(MUL, &[factor.into(), factor.into()]);
            let k = self.code.one(MAD, &[minus(square), rest.into(), float(1.0).into()]);
            let root = self.code.one(SQRT, &[k.into()]);
            let along = self.code.one(MAD, &[factor.into(), d.into(), root.into()]);
            let scaled = self.op2(MUL, &i, &[factor]);
            let along = self.code.negated(along);
            let v = self.op3(MAD, &normal, &[along], &scaled);
            let is_none = self.code.one(LT, &[k.into(), ZERO.into()]);
            return Ok(Val::new(Type::Num(n), self.op3(MOVC, &[is_none], &[ZERO], &v)));
        }
        let mut n = all[0].ty.num().unwrap();
        for v in &all[1..] {
            n = self.common(n, v.ty.num().unwrap())?;
        }
        let ty = Type::Num(n.with(Base::Float));
        let mut parts = Vec::new();
        for v in all {
            parts.push(self.cast(v, &ty)?.v);
        }
        let (a, b) = (&parts[0], &parts[1]);
        let one = float(1.0);
        let v = match name {
            "pow" => self.power(a, b),
            "fmod" => return self.binary("%", Val::new(ty.clone(), a.clone()), Val::new(ty, b.clone())),
            "step" => {
                let yes = self.op2(GE, b, a);
                self.all(yes.len(), |l, i| l.convert(yes[i], Base::Bool, Base::Float))
            }
            "ldexp" => {
                let factor = self.op1(EXP, b);
                self.op2(MUL, a, &factor)
            }
            "lerp" => {
                let difference = self.minus(b, a);
                self.op3(MAD, &parts[2], &difference, a)
            }
            "smoothstep" => {
                let (x, range) = (self.minus(&parts[2], a), self.minus(b, a));
                let t = self.op2(DIV, &x, &range);
                let t = self.all(t.len(), |l, i| l.code.saturate(t[i]));
                let factor = self.op3(MAD, &t, &[float(-2.0)], &[float(3.0)]);
                let square = self.op2(MUL, &t, &t);
                self.op2(MUL, &square, &factor)
            }
            "atan2" => {
                if let (Some(y), Some(x)) = (self.exact(a, |v| v), self.exact(b, |v| v)) {
                    let of = |v: V| f32::from_bits(v.bits().unwrap());
                    return Ok(Val::new(ty, y.iter().zip(&x).map(|(y, x)| float(of(*y).atan2(of(*x)))).collect()));
                }
                let (y, x) = (self.absolute(a), self.absolute(b));
                let (least, most) = (self.op2(MIN, &y, &x), self.op2(MAX, &y, &x));
                let t = self.op2(DIV, &least, &most);
                let t = self.arc_tangent(&t);
                let other = self.minus(&[float(FRAC_PI_2)], &t);
                let is_steep = self.op2(LT, &x, &y);
                let t = self.op3(MOVC, &is_steep, &other, &t);
                let other = self.minus(&[float(PI)], &t);
                let is_left = self.op2(LT, b, &[ZERO]);
                let t = self.op3(MOVC, &is_left, &other, &t);
                let other = self.negated(&t);
                let is_down = self.op2(LT, a, &[ZERO]);
                self.op3(MOVC, &is_down, &other, &t)
            }
            "distance" => {
                let d = self.minus(a, b);
                return Ok(Val::of(Base::Float, vec![self.length(&d)]));
            }
            "reflect" => {
                let d = self.code.dot(a, b);
                let twice = self.code.one(MUL, &[d.into(), float(-2.0).into()]);
                self.op3(MAD, b, &[twice], a)
            }
            "faceforward" => {
                let d = self.code.dot(b, &parts[2]);
                let is_away = self.code.one(LT, &[d.into(), ZERO.into()]);
                let other = self.negated(a);
                self.op3(MOVC, &[is_away], a, &other)
            }
            "cross" if a.len() == 3 => {
                let turned = |v: &[V], i: usize| [v[i % 3], v[(i + 1) % 3], v[(i + 2) % 3]];
                let second = self.op2(MUL, &turned(a, 2), &turned(b, 1));
                let second = self.negated(&second);
                self.op3(MAD, &turned(a, 1), &turned(b, 2), &second)
            }
            "dst" if a.len() == 4 => vec![one, self.code.one(MUL, &[a[1].into(), b[1].into()]), a[2], b[3]],
            "lit" => {
                // The light from the normal, and the shine only where there is light.
                let (light, half, power) = (a[0], b[0], parts[2][0]);
                let has_light = self.code.one(LT, &[ZERO.into(), light.into()]);
                let diffuse = self.code.one(MAX, &[light.into(), ZERO.into()]);
                let base = self.code.one(MAX, &[half.into(), ZERO.into()]);
                let shine = self.power(&[base], &[power])[0];
                let shine = self.code.one(MOVC, &[has_light.into(), shine.into(), ZERO.into()]);
                return Ok(Val::of(Base::Float, vec![one, diffuse, shine, one]));
            }
            _ => return self.fail(format!("'{name}': wrong arguments")),
        };
        Ok(Val::new(ty, v))
    }
    fn both_floats(&mut self, a: Val, b: Val) -> Result<(Num, Vec<V>, Vec<V>)> {
        let (a, b) = (self.floats(a), self.floats(b));
        self.same(a, b)
    }
    fn power(&mut self, a: &[V], b: &[V]) -> Vec<V> {
        const MOST: f32 = 8.0;
        let whole = b[0].bits().map(f32::from_bits).filter(|f| f.fract() == 0.0 && *f > 0.0 && *f <= MOST && b.iter().all(|v| *v == b[0]));
        if let Some(n) = whole {
            // By squares, which also works for numbers below 0
            let (mut n, mut square, mut result) = (n as u32, a.to_vec(), vec![float(1.0); a.len()]);
            while n > 0 {
                if n & 1 != 0 {
                    result = self.op2(MUL, &result, &square);
                }
                n /= 2;
                if n > 0 {
                    square = self.op2(MUL, &square, &square);
                }
            }
            return result;
        }
        let log = self.op1(LOG, a);
        let scaled = self.op2(MUL, &log, b);
        self.op1(EXP, &scaled)
    }
    fn of_any_base(&mut self, name: &str, all: Vec<Val>) -> Result<Val> {
        let mut n = all[0].ty.num().unwrap();
        for v in &all[1..] {
            n = self.common(n, v.ty.num().unwrap())?;
        }
        if n.base == Base::Bool {
            n.base = Base::Int;
        }
        let ty = Type::Num(n);
        let mut parts = Vec::new();
        for v in all {
            parts.push(self.cast(v, &ty)?.v);
        }
        let (a, b) = (&parts[0], &parts[1]);
        let is_float = n.base == Base::Float || self.is_old();
        let (min, max) = match n.base {
            _ if is_float => (MIN, MAX),
            Base::Int => (IMIN, IMAX),
            _ => (UMIN, UMAX),
        };
        let v = match name {
            "min" => self.op2(min, a, b),
            "max" => self.op2(max, a, b),
            "clamp" => {
                let low = self.op2(max, a, b);
                self.op2(min, &low, &parts[2])
            }
            "dot" if is_float => return Ok(Val::of(n.base, vec![self.code.dot(a, b)])),
            "dot" => {
                let products = self.op2(IMUL, a, b);
                let sum = products[1..].iter().fold(products[0], |sum, p| self.code.one(IADD, &[sum.into(), (*p).into()]));
                return Ok(Val::of(n.base, vec![sum]));
            }
            _ if is_float => self.op3(MAD, a, b, &parts[2]),
            _ => {
                let product = self.op2(IMUL, a, b);
                self.op2(IADD, &product, &parts[2])
            }
        };
        Ok(Val::new(ty, v))
    }
    /// Rows times columns. A vector on the left is a row, and one on the right a column.
    fn multiply(&mut self, a: Val, b: Val) -> Result<Val> {
        let (Some(x), Some(y)) = (a.ty.num(), b.ty.num()) else { return self.fail("'mul' needs numbers") };
        if x.count() == 1 || y.count() == 1 {
            return self.binary("*", a, b);
        }
        let (is_row, is_column) = (x.form != Form::Matrix, y.form != Form::Matrix);
        let base = x.base.max(y.base).max(Base::Int);
        let (a, b) = (self.with_base(a, base), self.with_base(b, base));
        if is_row && is_column {
            return self.of_any_base("dot", vec![a, b]);
        }
        let (rows, middle_a) = (x.rows, x.columns);
        let (middle_b, columns) = if is_column { (y.columns, 1) } else { (y.rows, y.columns) };
        let middle = middle_a.min(middle_b) as usize;
        let left = |r: usize, i: usize| a.v[r * x.columns as usize + i];
        let right = |i: usize, c: usize| if is_column { b.v[i] } else { b.v[i * y.columns as usize + c] };
        let (rows, columns) = (rows as usize, columns as usize);
        let is_float = base == Base::Float || self.is_old();
        // If each column of the right side, or each row of the left one, is in one register, there is an instruction for
        // the whole sum. This is also what the original does, and depths have to be the same.
        let together = |v: &[V]| {
            let first = buffer_of(v[0]);
            first.is_some() && v.iter().all(|v| buffer_of(*v) == first)
        };
        let has_dots = (0..columns).all(|c| together(&(0..middle).map(|i| right(i, c)).collect::<Vec<_>>()))
            || (0..rows).all(|r| together(&(0..middle).map(|i| left(r, i)).collect::<Vec<_>>()));
        let mut out = Vec::with_capacity(rows * columns);
        if is_float && has_dots {
            for r in 0..rows {
                for c in 0..columns {
                    let (p, q): (Vec<V>, Vec<V>) = (0..middle).map(|i| (left(r, i), right(i, c))).unzip();
                    out.push(self.code.dot(&p, &q));
                }
            }
        } else {
            let count = rows * columns;
            // A vector on the right goes through the rows, so that the steps belong to columns of the matrix.
            let mut sum: Vec<V> = Vec::new();
            for i in 0..middle {
                let (p, q): (Vec<V>, Vec<V>) = (0..count).map(|n| (left(n / columns, i), right(i, n % columns))).unzip();
                sum = match (i, is_float) {
                    (0, true) => self.op2(MUL, &p, &q),
                    (0, false) => self.op2(IMUL, &p, &q),
                    (_, true) => self.op3(MAD, &p, &q, &sum),
                    _ => {
                        let part = self.op2(IMUL, &p, &q);
                        self.op2(IADD, &part, &sum)
                    }
                };
            }
            out = sum;
        }
        let ty = match (is_row, is_column) {
            (true, _) => Num::vector(base, columns as u32),
            (_, true) => Num::vector(base, rows as u32),
            _ => Num { base, form: Form::Matrix, rows: rows as u32, columns: columns as u32, by_rows: x.by_rows },
        };
        Ok(Val::new(Type::Num(ty), out))
    }

    // --- Results in arguments ---

    fn give(&mut self, to: &Expr, v: Val) -> Result<()> {
        let p = self.place_of(to)?;
        let v = self.cast(v, &p.ty)?;
        self.store(&p, &v.v)
    }
    fn several_results(&mut self, e: &Expr, name: &str, arguments: &[Expr]) -> Result<Val> {
        let a = self.expr(&arguments[0])?;
        self.spot = e.spot;
        if a.ty.num().is_none() {
            return self.fail(format!("'{name}' needs a number"));
        }
        let a = self.floats(a);
        let of = |v| Val::new(a.ty.clone(), v);
        match name {
            "sincos" => {
                let (sines, cosines) = a.v.iter().map(|v| {
                    let [s, c] = self.code.circle(*v);
                    (s, c)
                }).unzip();
                self.give(&arguments[1], of(sines))?;
                self.give(&arguments[2], of(cosines))?;
                Ok(Val::new(Type::Void, Vec::new()))
            }
            "modf" => {
                let whole = self.op1(ROUND_Z, &a.v);
                let rest = self.minus(&a.v, &whole);
                self.give(&arguments[1], of(whole))?;
                Ok(of(rest))
            }
            _ if self.is_old() => self.fail("'frexp' needs shader model 4 or higher"),
            _ => {
                // The exponent comes from the bits, and the rest gets that of a number from 0.5 to 1. The original
                // drops the sign.
                let is_something = self.op2(NE, &a.v, &[ZERO]);
                let shifted = self.op2(USHR, &a.v, &[V::Bits(23)]);
                let exponent = self.op2(AND, &shifted, &[V::Bits(0xff)]);
                let exponent = self.op2(IADD, &exponent, &[V::Bits(-126i32 as u32)]);
                let exponent = self.op2(AND, &exponent, &is_something);
                let n = a.ty.num().unwrap();
                let exponent = self.with_base(Val::new(Type::Num(n.with(Base::Int)), exponent), Base::Float);
                self.give(&arguments[1], exponent)?;
                let kept = self.op2(AND, &a.v, &[V::Bits(0x007f_ffff)]);
                let rest = self.op2(OR, &kept, &[V::Bits(0x3f00_0000)]);
                Ok(of(self.op2(AND, &rest, &is_something)))
            }
        }
    }

    // --- Atomic operations ---

    /// `what` is the name behind `Interlocked`.
    pub fn atomic(&mut self, p: &Place, what: &str, arguments: &[Expr]) -> Result<Val> {
        let Some(n) = p.ty.num().filter(|n| n.count() == 1 && n.base != Base::Float && !self.is_old()) else {
            return self.fail(format!("'Interlocked{what}' needs a whole number in memory that can be written"));
        };
        let (to, address) = match &p.root {
            Root::Element(r, index) => {
                let offset = self.distance_of(p);
                (Arg::Resource(*r), vec![*index, offset])
            }
            Root::Shared(s) => {
                let offset = self.distance_of(p);
                (Arg::Shared(*s), vec![offset])
            }
            Root::Texel(r, at, _) => (Arg::Resource(*r), at.clone()),
            _ => return self.fail(format!("'Interlocked{what}' needs memory that can be written")),
        };
        self.atomic_at(to, address, n.base, what, arguments)
    }
    pub fn atomic_at(&mut self, to: Arg, address: Vec<V>, base: Base, what: &str, arguments: &[Expr]) -> Result<Val> {
        let is_signed = base == Base::Int;
        // The number without a result. The other forms follow in the same order.
        let (op, with_result) = match what {
            "And" => (169, 181),
            "Or" => (170, 182),
            "Xor" => (171, 183),
            "CompareStore" => (172, 172),
            "Add" => (173, 180),
            "Max" if is_signed => (174, 186),
            "Min" if is_signed => (175, 187),
            "Max" => (176, 188),
            "Min" => (177, 189),
            "Exchange" => (184, 184),
            "CompareExchange" => (185, 185),
            _ => return self.fail(format!("invalid method 'Interlocked{what}'")),
        };
        let values = if what.starts_with("Compare") { 2 } else { 1 };
        let mut args = vec![to, Arg::Vector(address.iter().map(|v| (*v).into()).collect())];
        for a in &arguments[..values.min(arguments.len())] {
            let v = self.expr(a)?;
            let v = self.cast(v, &Type::Num(Num::scalar(base)))?;
            args.push(Arg::One(v.v[0].into()));
        }
        if let Some(result) = arguments.get(values) {
            let (old, _) = self.code.push_many(with_result, 1, args);
            self.give(result, Val::of(base, old))?;
        } else {
            self.code.push(op, Vec::new(), args);
        }
        Ok(Val::new(Type::Void, Vec::new()))
    }
}
fn buffer_of(v: V) -> Option<(u16, u16)> {
    match v {
        V::Buffer(a, b, _) => Some((a, b)),
        _ => None,
    }
}
