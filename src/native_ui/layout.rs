//! 自動レイアウト（設計書 3.2）。座標はすべて論理座標（DIP・96 DPI 基準）で、DPI 変換はここに集める。

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    /// 内側に余白を取る
    pub fn pad(self, px: f32, py: f32) -> Self {
        Rect { x: self.x + px, y: self.y + py, w: (self.w - px * 2.0).max(0.0), h: (self.h - py * 2.0).max(0.0) }
    }

    /// 上から h を切り出し、自分は残り（gap 分も詰める）
    pub fn split_top(&mut self, h: f32, gap: f32) -> Self {
        let h = h.min(self.h).max(0.0);
        let r = Rect { x: self.x, y: self.y, w: self.w, h };
        let used = (h + gap).min(self.h);
        self.y += used;
        self.h -= used;
        r
    }

    pub fn split_bottom(&mut self, h: f32, gap: f32) -> Self {
        let h = h.min(self.h).max(0.0);
        let r = Rect { x: self.x, y: self.bottom() - h, w: self.w, h };
        self.h = (self.h - h - gap).max(0.0);
        r
    }

    #[cfg(test)]
    pub fn split_right(&mut self, w: f32, gap: f32) -> Self {
        let w = w.min(self.w).max(0.0);
        let r = Rect { x: self.right() - w, y: self.y, w, h: self.h };
        self.w = (self.w - w - gap).max(0.0);
        r
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    pub fn intersect(self, o: Rect) -> Rect {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = self.right().min(o.right());
        let y1 = self.bottom().min(o.bottom());
        Rect { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) }
    }

    pub fn center_in(self, w: f32, h: f32) -> Rect {
        Rect { x: self.x + (self.w - w) / 2.0, y: self.y + (self.h - h) / 2.0, w, h }
    }
}

/// 縦に積む（カーソルが下へ進む）
#[cfg(test)]
pub struct VStack {
    pub cursor: Rect,
    pub gap: f32,
}

#[cfg(test)]
impl VStack {
    pub fn new(area: Rect, gap: f32) -> Self {
        VStack { cursor: area, gap }
    }

    pub fn next(&mut self, h: f32) -> Rect {
        let r = Rect { x: self.cursor.x, y: self.cursor.y, w: self.cursor.w, h };
        self.cursor.y += h + self.gap;
        self.cursor.h -= h + self.gap;
        r
    }
}

/// 横に並べ、幅が足りなければ次の行へ折り返す
pub struct HStack {
    pub area: Rect,
    pub x: f32,
    pub y: f32,
    pub row_h: f32,
    pub gap: f32,
}

impl HStack {
    pub fn new(area: Rect, row_h: f32, gap: f32) -> Self {
        HStack { area, x: area.x, y: area.y, row_h, gap }
    }

    pub fn next(&mut self, w: f32) -> Rect {
        let w = w.min(self.area.w);
        if self.x > self.area.x && self.x + w > self.area.right() + 0.5 {
            self.x = self.area.x;
            self.y += self.row_h + self.gap;
        }
        let r = Rect { x: self.x, y: self.y, w, h: self.row_h };
        self.x += w + self.gap;
        r
    }

    /// これまでに使った高さ（行の数ぶん）
    pub fn height(&self) -> f32 {
        self.y + self.row_h - self.area.y
    }
}

/// 同じ大きさのセルを並べる
pub struct Grid {
    pub origin_x: f32,
    pub origin_y: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    pub cols: usize,
    pub gap: f32,
}

impl Grid {
    /// 幅 w に最小セル幅 min_w で入るだけの列数を決め、余りをセルに配る
    pub fn fit(area: Rect, min_w: f32, cell_h: f32, gap: f32) -> Self {
        let cols = (((area.w + gap) / (min_w + gap)).floor() as usize).max(1);
        let cell_w = (area.w - gap * (cols as f32 - 1.0)) / cols as f32;
        Grid { origin_x: area.x, origin_y: area.y, cell_w, cell_h, cols, gap }
    }

    pub fn cell(&self, i: usize) -> Rect {
        let c = i % self.cols;
        let r = i / self.cols;
        Rect {
            x: self.origin_x + c as f32 * (self.cell_w + self.gap),
            y: self.origin_y + r as f32 * (self.cell_h + self.gap),
            w: self.cell_w,
            h: self.cell_h,
        }
    }

    pub fn height(&self, n: usize) -> f32 {
        if n == 0 {
            0.0
        } else {
            let rows = n.div_ceil(self.cols);
            rows as f32 * self.cell_h + (rows as f32 - 1.0) * self.gap
        }
    }
}

/// 物理 px ⇔ DIP（96 DPI 基準）
#[cfg(test)]
pub fn to_dip(px: f32, scale: f32) -> f32 {
    px / scale.max(0.5)
}

#[cfg(test)]
pub fn to_px(dip: f32, scale: f32) -> i32 {
    (dip * scale.max(0.5)).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_consume_space() {
        let mut r = Rect::new(0.0, 0.0, 100.0, 50.0);
        let top = r.split_top(10.0, 2.0);
        assert_eq!(top, Rect::new(0.0, 0.0, 100.0, 10.0));
        assert_eq!(r, Rect::new(0.0, 12.0, 100.0, 38.0));
        let right = r.split_right(30.0, 4.0);
        assert_eq!(right, Rect::new(70.0, 12.0, 30.0, 38.0));
        assert_eq!(r.w, 66.0);
        let bot = r.split_bottom(8.0, 0.0);
        assert_eq!(bot.y, 42.0);
        assert!(r.contains(1.0, 13.0));
        assert!(!r.contains(1.0, 45.0));
        assert_eq!(Rect::new(0.0, 0.0, 10.0, 10.0).pad(2.0, 3.0), Rect::new(2.0, 3.0, 6.0, 4.0));
    }

    #[test]
    fn hstack_wraps_and_vstack_advances() {
        let mut h = HStack::new(Rect::new(0.0, 0.0, 100.0, 0.0), 20.0, 5.0);
        let a = h.next(60.0);
        let b = h.next(60.0);
        assert_eq!((a.x, a.y), (0.0, 0.0));
        assert_eq!((b.x, b.y), (0.0, 25.0), "入らなければ折り返す");
        assert_eq!(h.height(), 45.0);
        let mut v = VStack::new(Rect::new(0.0, 10.0, 100.0, 100.0), 4.0);
        assert_eq!(v.next(20.0).y, 10.0);
        assert_eq!(v.next(20.0).y, 34.0);
    }

    #[test]
    fn grid_fits_columns() {
        let g = Grid::fit(Rect::new(0.0, 0.0, 1000.0, 0.0), 300.0, 100.0, 10.0);
        assert_eq!(g.cols, 3);
        assert!((g.cell_w - 326.666).abs() < 0.01);
        assert_eq!(g.cell(4).y, 110.0);
        assert_eq!(g.height(4), 210.0);
        assert_eq!(Grid::fit(Rect::new(0.0, 0.0, 50.0, 0.0), 300.0, 10.0, 10.0).cols, 1);
    }

    #[test]
    fn dpi_roundtrip() {
        assert_eq!(to_px(100.0, 1.5), 150);
        assert_eq!(to_dip(150.0, 1.5), 100.0);
        assert_eq!(to_px(to_dip(301.0, 1.25), 1.25), 301);
    }
}
