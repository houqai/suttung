//! Rectangles, and areas made of rectangles.

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}
narrow::same!(Rect);
impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect { left, top, right, bottom }
    }
    pub fn width(self) -> i32 {
        self.right.wrapping_sub(self.left)
    }
    pub fn height(self) -> i32 {
        self.bottom.wrapping_sub(self.top)
    }
    pub fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
    pub fn offset(self, x: i32, y: i32) -> Rect {
        Rect::new(
            self.left.saturating_add(x), self.top.saturating_add(y),
            self.right.saturating_add(x), self.bottom.saturating_add(y),
        )
    }
    pub fn intersect(self, other: Rect) -> Rect {
        let r = Rect::new(
            self.left.max(other.left), self.top.max(other.top),
            self.right.min(other.right), self.bottom.min(other.bottom),
        );
        if r.is_empty() { Rect::default() } else { r }
    }
    /// The smallest rectangle around both. Empty ones do not count.
    pub fn union(self, other: Rect) -> Rect {
        match (self.is_empty(), other.is_empty()) {
            (true, true) => Rect::default(),
            (true, _) => other,
            (_, true) => self,
            _ => Rect::new(
                self.left.min(other.left), self.top.min(other.top),
                self.right.max(other.right), self.bottom.max(other.bottom),
            ),
        }
    }
    /// The same area with the edges in the right order.
    pub fn normalized(self) -> Rect {
        Rect::new(
            self.left.min(self.right), self.top.min(self.bottom),
            self.left.max(self.right), self.top.max(self.bottom),
        )
    }
}

/// An area made of rectangles that do not overlap.
#[derive(Clone, Default, Debug)]
pub struct Region(Vec<Rect>);

impl From<Rect> for Region {
    fn from(r: Rect) -> Region {
        Region(if r.is_empty() { Vec::new() } else { vec![r] })
    }
}
impl Region {
    pub fn rects(&self) -> &[Rect] {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn bounds(&self) -> Rect {
        self.0.iter().fold(Rect::default(), |all, r| all.union(*r))
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.0.iter().any(|r| r.contains(x, y))
    }
    pub fn offset(&self, x: i32, y: i32) -> Region {
        Region(self.0.iter().map(|r| r.offset(x, y)).collect())
    }
    pub fn subtract_rect(&mut self, cut: Rect) {
        let mut left = Vec::with_capacity(self.0.len() + 3);
        for r in &self.0 {
            let c = r.intersect(cut);
            if c.is_empty() {
                left.push(*r);
                continue;
            }
            let around = [
                Rect::new(r.left, r.top, r.right, c.top),
                Rect::new(r.left, c.top, c.left, c.bottom),
                Rect::new(c.right, c.top, r.right, c.bottom),
                Rect::new(r.left, c.bottom, r.right, r.bottom),
            ];
            left.extend(around.into_iter().filter(|r| !r.is_empty()));
        }
        self.0 = left;
    }
    pub fn subtract(&mut self, other: &Region) {
        other.0.iter().for_each(|r| self.subtract_rect(*r));
    }
    pub fn add_rect(&mut self, r: Rect) {
        if !r.is_empty() {
            self.subtract_rect(r);
            self.0.push(r);
        }
    }
    pub fn add(&mut self, other: &Region) {
        other.0.iter().for_each(|r| self.add_rect(*r));
    }
    pub fn intersect_rect(&self, with: Rect) -> Region {
        Region(self.0.iter().map(|r| r.intersect(with)).filter(|r| !r.is_empty()).collect())
    }
    pub fn intersect(&self, other: &Region) -> Region {
        Region(other.0.iter().flat_map(|r| self.intersect_rect(*r).0).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas() {
        let area = |r: &Region| r.rects().iter().map(|r| r.width() * r.height()).sum::<i32>();
        let mut r = Region::from(Rect::new(0, 0, 10, 10));
        r.subtract_rect(Rect::new(3, 3, 5, 5));
        assert_eq!((area(&r), r.contains(4, 4), r.contains(5, 5)), (96, false, true));
        r.add_rect(Rect::new(4, 4, 12, 12));
        assert_eq!(area(&r), 100 - 3 + 28);
        assert_eq!(r.bounds(), Rect::new(0, 0, 12, 12));
        assert_eq!(area(&r.intersect_rect(Rect::new(2, 2, 6, 6))), 16 - 3);
        r.subtract_rect(Rect::new(-1, -1, 20, 20));
        assert!(r.is_empty());
    }
}
