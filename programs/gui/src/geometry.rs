#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const EMPTY: Self = Self::new(0, 0, 0, 0);

    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self { x, y, width, height }
    }

    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }

    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    pub fn encloses(self, other: Self) -> bool {
        if other.is_empty() {
            return true;
        }
        self.x <= other.x
            && self.y <= other.y
            && self.right() >= other.right()
            && self.bottom() >= other.bottom()
    }

    pub fn intersect(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let width = self.right().min(other.right()).saturating_sub(x);
        let height = self.bottom().min(other.bottom()).saturating_sub(y);
        if width <= 0 || height <= 0 {
            Self::EMPTY
        } else {
            Self::new(x, y, width, height)
        }
    }

    pub fn intersects(self, other: Self) -> bool {
        !self.intersect(other).is_empty()
    }

    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self::new(
            x,
            y,
            self.right().max(other.right()).saturating_sub(x),
            self.bottom().max(other.bottom()).saturating_sub(y),
        )
    }

    pub fn inset(self, amount: i32) -> Self {
        Self::new(
            self.x.saturating_add(amount),
            self.y.saturating_add(amount),
            (self.width.saturating_sub(amount.saturating_mul(2))).max(0),
            (self.height.saturating_sub(amount.saturating_mul(2))).max(0),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rectangles_clip_union_and_inset() {
        let screen = Rect::new(0, 0, 100, 100);
        assert_eq!(Rect::new(-5, 90, 20, 20).intersect(screen), Rect::new(0, 90, 15, 10));
        assert!(!Rect::new(100, 0, 5, 5).intersects(screen));
        assert_eq!(Rect::EMPTY.union(Rect::new(4, 4, 2, 2)), Rect::new(4, 4, 2, 2));
        assert_eq!(Rect::new(0, 0, 2, 2).union(Rect::new(8, 9, 2, 2)), Rect::new(0, 0, 10, 11));
        assert!(screen.encloses(Rect::new(1, 1, 10, 10)));
        assert_eq!(screen.inset(5), Rect::new(5, 5, 90, 90));
        assert!(screen.inset(60).is_empty());
    }
}
