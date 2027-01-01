//! Where the parts of variables are in constant buffers and in other memory.
use super::tree::*;

fn whole_vector(offset: u32) -> u32 {
    offset.next_multiple_of(16)
}
/// The size in a constant buffer, without what is left of the last vector. `is_old` means the constants of shaders
/// before model 4, where everything in a structure begins with a vector of its own.
pub fn size(ty: &Type, is_old: bool) -> u32 {
    match ty {
        Type::Num(n) if n.form == Form::Matrix => {
            let (vectors, len) = if n.by_rows { (n.rows, n.columns) } else { (n.columns, n.rows) };
            16 * (vectors - 1) + 4 * len
        }
        Type::Num(n) => 4 * n.count(),
        Type::Array(t, n) => whole_vector(size(t, is_old)) * (n.max(&1) - 1) + size(t, is_old),
        Type::Struct(s) => s.members.iter().fold(0, |end, m| fit(&m.ty, end, is_old) + size(&m.ty, is_old)),
        _ => 0,
    }
}
/// The first place from `offset` on where something can begin. Only small vectors can share one of four numbers.
pub fn fit(ty: &Type, offset: u32, is_old: bool) -> u32 {
    let is_small = !is_old && matches!(ty, Type::Num(n) if n.form != Form::Matrix);
    let size = size(ty, is_old);
    if size == 0 || is_small && offset / 16 == (offset + size - 1) / 16 { offset } else { whole_vector(offset) }
}
/// Adds the place of each number of something that begins at `offset`.
pub fn bytes(ty: &Type, offset: u32, is_old: bool, out: &mut Vec<u32>) {
    match ty {
        Type::Num(n) if n.form == Form::Matrix => {
            let place = |r: u32, c: u32| if n.by_rows { r * 16 + c * 4 } else { c * 16 + r * 4 };
            out.extend((0..n.rows).flat_map(|r| (0..n.columns).map(move |c| (r, c))).map(|(r, c)| offset + place(r, c)));
        }
        Type::Num(n) => out.extend((0..n.count()).map(|i| offset + i * 4)),
        Type::Array(t, n) => (0..*n).for_each(|i| bytes(t, offset + i * whole_vector(size(t, is_old)), is_old, out)),
        Type::Struct(s) => {
            let mut end = 0;
            for m in &s.members {
                let at = fit(&m.ty, end, is_old);
                bytes(&m.ty, offset + at, is_old, out);
                end = at + size(&m.ty, is_old);
            }
        }
        // Textures in structures are not part of buffers.
        Type::Object(_) => out.push(u32::MAX),
        Type::Void | Type::Text => {}
    }
}
/// The same for memory without gaps, as in structured buffers.
pub fn tight(ty: &Type, offset: u32, out: &mut Vec<u32>) {
    match ty {
        Type::Num(n) if n.form == Form::Matrix => {
            let place = |r: u32, c: u32| if n.by_rows { r * n.columns + c } else { c * n.rows + r };
            out.extend((0..n.rows).flat_map(|r| (0..n.columns).map(move |c| (r, c))).map(|(r, c)| offset + place(r, c) * 4));
        }
        Type::Num(n) => out.extend((0..n.count()).map(|i| offset + i * 4)),
        Type::Array(t, n) => (0..*n).for_each(|i| tight(t, offset + i * t.count() as u32 * 4, out)),
        Type::Struct(s) => {
            let mut at = offset;
            for m in &s.members {
                tight(&m.ty, at, out);
                at += m.ty.count() as u32 * 4;
            }
        }
        _ => {}
    }
}
/// The variables of a buffer with their places. Those of shaders before model 4 follow each other here, and `old.rs`
/// gives them their registers.
pub fn places(program: &Program, buffer: &Buffer, is_old: bool) -> Vec<(usize, u32)> {
    let mut end = 0;
    let mut out = Vec::new();
    for v in &buffer.variables {
        let variable = &program.globals[*v].variable;
        let wanted = match variable.register.place {
            _ if is_old => None,
            Some(('c', n)) => Some(n * 16),
            _ => variable.pack_offset,
        };
        let next = fit(&variable.ty, end, is_old);
        let at = wanted.unwrap_or(next);
        out.push((*v, at));
        end = end.max(at + size(&variable.ty, is_old));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn vectors_do_not_cross_registers() {
        let float3 = Type::vector(Base::Float, 3);
        assert_eq!(fit(&float3, 4, false), 4);
        assert_eq!(fit(&float3, 8, false), 16);
        assert_eq!(fit(&float3, 4, true), 16);
        let list = Type::Array(Rc::new(Type::FLOAT), 3);
        assert_eq!((size(&list, false), fit(&list, 4, false)), (36, 16));
        let m = Type::Num(Num { base: Base::Float, form: Form::Matrix, rows: 3, columns: 2, by_rows: false });
        assert_eq!(size(&m, false), 28);
        let mut all = Vec::new();
        bytes(&m, 16, false, &mut all);
        assert_eq!(all, [16, 32, 20, 36, 24, 40]);
    }
}
