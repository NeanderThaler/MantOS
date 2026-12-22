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
        self.x <= other.x
            && self.y <= other.y
            && self.right() >= other.right()
            && self.bottom() >= other.bottom()
    }

    pub fn intersect(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let width = self.right().min(other.right()) - x;
        let height = self.bottom().min(other.bottom()) - y;
        if width <= 0 || height <= 0 {
            Self::EMPTY
        } else {
            Self::new(x, y, width, height)
        }
    }

    pub fn intersects(self, other: Self) -> bool {
        !self.intersect(other).is_empty()
    }

    /// Returns the smallest rectangle around both; empty ones do not count.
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
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combines_rectangles() {
        let screen = Rect::new(0, 0, 100, 100);
        assert_eq!(Rect::new(-5, 90, 20, 20).intersect(screen), Rect::new(0, 90, 15, 10));
        assert!(!Rect::new(100, 0, 5, 5).intersects(screen));
        assert!(!Rect::new(i32::MAX, 0, 20, 20).intersects(screen));
        assert_eq!(Rect::EMPTY.union(Rect::new(4, 4, 2, 2)), Rect::new(4, 4, 2, 2));
        assert_eq!(
            Rect::new(0, 0, 2, 2).union(Rect::new(8, 9, 2, 2)),
            Rect::new(0, 0, 10, 11)
        );
        assert!(screen.encloses(Rect::new(0, 0, 100, 100)));
        assert!(!screen.encloses(Rect::new(1, 0, 100, 100)));
    }
}