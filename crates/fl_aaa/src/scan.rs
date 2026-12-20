//! Skia 非抗锯齿路径扫描（`SkScan::FillPath`）的纯 Rust 逐位移植。
//!
//! `SkScan::AntiFillPath` 在「路径包围盒 ∩ 裁剪」左移 2 位放不进 16 位时改走这里（`lib.rs` 的
//! `anti_fill_path`）。对照源码同 `lib.rs`（Chrome 158 钉的 Skia `3279352f`，
//! `SK_RASTERIZE_EVEN_ROUNDING` 未定义）：
//! - `src/core/SkScan_Path.cpp`：`SkScan::FillPath`（`clip_to_limit`、`conservative_round_to_int`、
//!   `SkScanClipper`、反向填充的上下补齐）、`sk_fill_path`、`walk_edges`、`walk_simple_edges`、
//!   `update_edge`、`InverseBlitter`、`insert_new_edges`、`sort_edges`；
//! - `src/core/SkEdge.cpp` / `SkEdge.h`：`SkEdge::setLine`、`updateLine`、`SkQuadraticEdge`、
//!   `SkCubicEdge` 的定点前向差分；
//! - `src/core/SkEdgeBuilder.cpp`：`SkBasicEdgeBuilder`（`combineVertical`、`addLine` / `addQuad` /
//!   `addCubic`），路径遍历与几何裁剪与解析式建边共用（`lib.rs` 的 `build_poly` / `build`）；
//! - `src/core/SkScanPriv.h`：边链表操作。
//!
//! 此版本的 `SkScan_Path.cpp` 只有 `walk_edges` 与 `walk_simple_edges`（凸路径且非反向时用后者），
//! 不再有旧版的 `walk_convex_edges`。
//!
//! 定点运算一律写成 `wrapping_*`（C++ 里有符号溢出按 x86 补码回绕）；`(int)float` 按 x86
//! `cvttss2si` 的语义（越界与 NaN 得 `0x80000000`）。

use super::blit::{RectClip, Sink};
use super::{
    abs32, build_edges_with, fdot6_div, fdot6_round, fixed_mul, fixed_to_fdot6, left_shift, tqsort,
    EdgeSink, EdgeType, IRect, Pt, RawPath, MAX_COEFF_SHIFT, MAX_S32, MIN_S32, NIL,
};

/// `kEDGE_HEAD_Y` / `kEDGE_TAIL_Y`。
const EDGE_HEAD_Y: i32 = MIN_S32;
const EDGE_TAIL_Y: i32 = MAX_S32;

/// x86 上 `(int)float` 的截断转换（`cvttss2si`）：越界或 NaN 时为 `INT_MIN`。
fn cvtt(x: f32) -> i32 {
    if x.is_nan() || !(-2_147_483_648.0..2_147_483_648.0).contains(&x) {
        i32::MIN
    } else {
        x as i32
    }
}

/// `SkFloatToFDot6`：`(SkFDot6)(x * 64)`。
fn float_to_fdot6(x: f32) -> i32 {
    cvtt(x * 64.)
}

/// `SkFDot6ToFixed`。
fn fdot6_to_fixed(x: i32) -> i32 {
    left_shift(x, 10)
}

/// `SkFDot6ToFixedDiv2`：`SkLeftShift(value, 16 - 6 - 1)`。
fn fdot6_to_fixed_div2(x: i32) -> i32 {
    left_shift(x, 9)
}

/// `SkEdge_Compute_DY(top, y0)`：`SkLeftShift(top, 6) + 32 - y0`。
fn compute_dy(top: i32, y0: i32) -> i32 {
    left_shift(top, 6).wrapping_add(32).wrapping_sub(y0)
}

/// `cheap_distance`（SkEdge.cpp 版本）。
fn cheap_distance(dx: i32, dy: i32) -> i32 {
    let dx = abs32(dx);
    let dy = abs32(dy);
    if dx > dy {
        dx.wrapping_add(dy / 2)
    } else {
        dy.wrapping_add(dx / 2)
    }
}

/// `diff_to_steps(dx, dy, accuracy)`：`(32 - SkCLZ(dist)) >> 1`。
fn diff_to_steps(dx: i32, dy: i32, accuracy: i32) -> i32 {
    let dist = cheap_distance(dx, dy);
    let dist = dist.wrapping_add(1 << (2 + accuracy)) >> (3 + accuracy);
    (32 - (dist as u32).leading_zeros() as i32) >> 1
}

/// `cubic_delta_from_line`：`(a·8 − b·15 + 6·c + d)·19 >> 9` 与对称项的绝对值较大者。
fn cubic_delta_from_line(a: i32, b: i32, c: i32, d: i32) -> i32 {
    let one_third = a
        .wrapping_mul(8)
        .wrapping_sub(b.wrapping_mul(15))
        .wrapping_add(c.wrapping_mul(6))
        .wrapping_add(d)
        .wrapping_mul(19)
        >> 9;
    let two_third = a
        .wrapping_add(b.wrapping_mul(6))
        .wrapping_sub(c.wrapping_mul(15))
        .wrapping_add(d.wrapping_mul(8))
        .wrapping_mul(19)
        >> 9;
    abs32(one_third).max(abs32(two_third))
}

// ───────────────────────────── SkEdge / SkQuadraticEdge / SkCubicEdge ─────────────────────────────

/// `SkEdge` 及其两个子类的字段合集；`edge_type` 记住初始类型，用来分派 `nextSegment`。
#[derive(Clone, Copy, Debug)]
struct Edge {
    next: usize,
    prev: usize,
    x: i32,
    dxdy: i32,
    first_y: i32,
    last_y: i32,
    edge_type: EdgeType,
    winding: i8,
    segment_count: u8,
    curve_shift: u8,
    // SkQuadraticEdge
    qx: i32,
    qy: i32,
    qdxdt: i32,
    qdydt: i32,
    qd2xdt2: i32,
    qd2ydt2: i32,
    q_last_x: i32,
    q_last_y: i32,
    // SkCubicEdge
    cx: i32,
    cy: i32,
    cdxdt: i32,
    cdydt: i32,
    cd2xdt2: i32,
    cd2ydt2: i32,
    cd3xdt3: i32,
    cd3ydt3: i32,
    c_last_x: i32,
    c_last_y: i32,
    to_fixed_shift: u8,
}

impl Edge {
    fn new() -> Edge {
        Edge {
            next: NIL,
            prev: NIL,
            x: 0,
            dxdy: 0,
            first_y: 0,
            last_y: 0,
            edge_type: EdgeType::Line,
            winding: 1,
            segment_count: 0,
            curve_shift: 0,
            qx: 0,
            qy: 0,
            qdxdt: 0,
            qdydt: 0,
            qd2xdt2: 0,
            qd2ydt2: 0,
            q_last_x: 0,
            q_last_y: 0,
            cx: 0,
            cy: 0,
            cdxdt: 0,
            cdydt: 0,
            cd2xdt2: 0,
            cd2ydt2: 0,
            cd3xdt3: 0,
            cd3ydt3: 0,
            c_last_x: 0,
            c_last_y: 0,
            to_fixed_shift: 0,
        }
    }

    /// `SkEdge::setLine(p0, p1)`（无裁剪版本，`SkBasicEdgeBuilder::addLine` 用它）。
    fn set_line(&mut self, p0: Pt, p1: Pt) -> bool {
        let mut x0 = float_to_fdot6(p0.x);
        let mut y0 = float_to_fdot6(p0.y);
        let mut x1 = float_to_fdot6(p1.x);
        let mut y1 = float_to_fdot6(p1.y);
        let mut winding = 1;
        if y0 > y1 {
            std::mem::swap(&mut x0, &mut x1);
            std::mem::swap(&mut y0, &mut y1);
            winding = -1;
        }
        let top = fdot6_round(y0);
        let bot = fdot6_round(y1);
        // 零高度的线
        if top == bot {
            return false;
        }
        let slope = fdot6_div(x1.wrapping_sub(x0), y1.wrapping_sub(y0));
        let dy = compute_dy(top, y0);
        self.x = fdot6_to_fixed(x0.wrapping_add(fixed_mul(slope, dy)));
        self.dxdy = slope;
        self.first_y = top;
        self.last_y = bot.wrapping_sub(1);
        self.edge_type = EdgeType::Line;
        self.segment_count = 0;
        self.winding = winding;
        self.curve_shift = 0;
        true
    }

    /// `SkEdge::updateLine`：把一小段直线对齐到最近的像素中心。
    fn update_line(&mut self, x_start: i32, y_start: i32, x_end: i32, y_end: i32) -> bool {
        let y0 = fixed_to_fdot6(y_start);
        let y1 = fixed_to_fdot6(y_end);
        let top = fdot6_round(y0);
        let bot = fdot6_round(y1);
        if top == bot {
            return false;
        }
        let x0 = fixed_to_fdot6(x_start);
        let x1 = fixed_to_fdot6(x_end);
        let slope = fdot6_div(x1.wrapping_sub(x0), y1.wrapping_sub(y0));
        let dy = compute_dy(top, y0);
        self.x = fdot6_to_fixed(x0.wrapping_add(fixed_mul(slope, dy)));
        self.dxdy = slope;
        self.first_y = top;
        self.last_y = bot.wrapping_sub(1);
        true
    }

    /// `hasNextSegment`。
    fn has_next_segment(&self) -> bool {
        self.segment_count != 0
    }

    /// 虚函数 `nextSegment` 的分派（直线不会被调用）。
    fn next_segment(&mut self) -> bool {
        match self.edge_type {
            EdgeType::Quad => self.next_quadratic(),
            EdgeType::Cubic => self.next_cubic(),
            EdgeType::Line => false,
        }
    }

    /// `SkQuadraticEdge::setQuadratic`。
    fn set_quadratic(&mut self, pts: &[Pt]) -> bool {
        let mut x0 = float_to_fdot6(pts[0].x);
        let mut y0 = float_to_fdot6(pts[0].y);
        let x1 = float_to_fdot6(pts[1].x);
        let y1 = float_to_fdot6(pts[1].y);
        let mut x2 = float_to_fdot6(pts[2].x);
        let mut y2 = float_to_fdot6(pts[2].y);
        let mut winding = 1;
        if y0 > y2 {
            std::mem::swap(&mut x0, &mut x2);
            std::mem::swap(&mut y0, &mut y2);
            winding = -1;
        }
        let top = fdot6_round(y0);
        let bot = fdot6_round(y2);
        if top == bot {
            return false;
        }
        let delta_x = x1.wrapping_mul(2).wrapping_sub(x0).wrapping_sub(x2) >> 2;
        let delta_y = y1.wrapping_mul(2).wrapping_sub(y0).wrapping_sub(y2) >> 2;
        let mut shift = diff_to_steps(delta_x, delta_y, 0);
        // 至少两段，导数才能按一半存放以防溢出。
        if shift == 0 {
            shift = 1;
        } else if shift > MAX_COEFF_SHIFT {
            shift = MAX_COEFF_SHIFT;
        }
        self.winding = winding;
        self.edge_type = EdgeType::Quad;
        self.segment_count = (1_i32 << shift) as u8;
        self.curve_shift = (shift - 1) as u8;

        let a_half = fdot6_to_fixed_div2(x0.wrapping_sub(x1).wrapping_sub(x1).wrapping_add(x2));
        let b_half = fdot6_to_fixed(x1.wrapping_sub(x0));
        self.qdxdt = b_half.wrapping_add(a_half >> shift);
        self.qd2xdt2 = a_half >> (shift - 1);

        let a_half = fdot6_to_fixed_div2(y0.wrapping_sub(y1).wrapping_sub(y1).wrapping_add(y2));
        let b_half = fdot6_to_fixed(y1.wrapping_sub(y0));
        self.qdydt = b_half.wrapping_add(a_half >> shift);
        self.qd2ydt2 = a_half >> (shift - 1);

        self.qx = fdot6_to_fixed(x0);
        self.qy = fdot6_to_fixed(y0);
        self.q_last_x = fdot6_to_fixed(x2);
        self.q_last_y = fdot6_to_fixed(y2);
        self.next_quadratic()
    }

    /// `SkQuadraticEdge::nextSegment`。
    fn next_quadratic(&mut self) -> bool {
        let mut count = i32::from(self.segment_count);
        let mut oldx = self.qx;
        let mut oldy = self.qy;
        let mut dx = self.qdxdt;
        let mut dy = self.qdydt;
        let shift = i32::from(self.curve_shift);
        let mut newx;
        let mut newy;
        let mut success;
        loop {
            count -= 1;
            if count > 0 {
                newx = oldx.wrapping_add(dx >> shift);
                dx = dx.wrapping_add(self.qd2xdt2);
                newy = oldy.wrapping_add(dy >> shift);
                dy = dy.wrapping_add(self.qd2ydt2);
            } else {
                // 最后一段直接用端点
                newx = self.q_last_x;
                newy = self.q_last_y;
            }
            success = self.update_line(oldx, oldy, newx, newy);
            oldx = newx;
            oldy = newy;
            if count <= 0 || success {
                break;
            }
        }
        self.qx = newx;
        self.qy = newy;
        self.qdxdt = dx;
        self.qdydt = dy;
        self.segment_count = count as u8;
        success
    }

    /// `SkCubicEdge::setCubic`。
    fn set_cubic(&mut self, pts: &[Pt]) -> bool {
        let mut x0 = float_to_fdot6(pts[0].x);
        let mut y0 = float_to_fdot6(pts[0].y);
        let mut x1 = float_to_fdot6(pts[1].x);
        let mut y1 = float_to_fdot6(pts[1].y);
        let mut x2 = float_to_fdot6(pts[2].x);
        let mut y2 = float_to_fdot6(pts[2].y);
        let mut x3 = float_to_fdot6(pts[3].x);
        let mut y3 = float_to_fdot6(pts[3].y);
        let mut winding = 1;
        if y0 > y3 {
            std::mem::swap(&mut x0, &mut x3);
            std::mem::swap(&mut x1, &mut x2);
            std::mem::swap(&mut y0, &mut y3);
            std::mem::swap(&mut y1, &mut y2);
            winding = -1;
        }
        let top = fdot6_round(y0);
        let bot = fdot6_round(y3);
        if top == bot {
            return false;
        }
        let dx = cubic_delta_from_line(x0, x1, x2, x3);
        let dy = cubic_delta_from_line(y0, y1, y2, y3);
        // 按观察值加 1
        let mut step = diff_to_steps(dx, dy, 2) + 1;
        if step > MAX_COEFF_SHIFT {
            step = MAX_COEFF_SHIFT;
        }
        let mut up = 6;
        let mut to_fixed_shift = step + up - 10;
        if to_fixed_shift < 0 {
            to_fixed_shift = 0;
            up = 10 - step;
        }
        self.winding = winding;
        self.edge_type = EdgeType::Cubic;
        self.segment_count = left_shift(1, step) as u8;
        self.curve_shift = step as u8;
        self.to_fixed_shift = to_fixed_shift as u8;

        // A = −p0 + 3p1 − 3p2 + p3，B = 3p0 − 6p1 + 3p2，C = −3p0 + 3p1（先按 up 放大）。
        let coeffs = |p0: i32, p1: i32, p2: i32, p3: i32| -> (i32, i32, i32) {
            let a = left_shift(
                p3.wrapping_add(p1.wrapping_sub(p2).wrapping_mul(3))
                    .wrapping_sub(p0),
                up,
            );
            let b = left_shift(
                p0.wrapping_sub(p1.wrapping_mul(2))
                    .wrapping_add(p2)
                    .wrapping_mul(3),
                up,
            );
            let c = left_shift(p1.wrapping_sub(p0).wrapping_mul(3), up);
            (a, b, c)
        };
        let (a, b, c) = coeffs(x0, x1, x2, x3);
        self.cdxdt = (a >> (2 * step)).wrapping_add(b >> step).wrapping_add(c);
        self.cd2xdt2 = (a.wrapping_mul(3) >> (step - 1)).wrapping_add(b.wrapping_mul(2));
        self.cd3xdt3 = a.wrapping_mul(3) >> (step - 1);
        let (a, b, c) = coeffs(y0, y1, y2, y3);
        self.cdydt = (a >> (2 * step)).wrapping_add(b >> step).wrapping_add(c);
        self.cd2ydt2 = (a.wrapping_mul(3) >> (step - 1)).wrapping_add(b.wrapping_mul(2));
        self.cd3ydt3 = a.wrapping_mul(3) >> (step - 1);

        self.cx = fdot6_to_fixed(x0);
        self.cy = fdot6_to_fixed(y0);
        self.c_last_x = fdot6_to_fixed(x3);
        self.c_last_y = fdot6_to_fixed(y3);
        self.next_cubic()
    }

    /// `SkCubicEdge::nextSegment`。
    fn next_cubic(&mut self) -> bool {
        let mut count = i32::from(self.segment_count);
        let mut oldx = self.cx;
        let mut oldy = self.cy;
        let step = i32::from(self.curve_shift);
        let to_fixed = i32::from(self.to_fixed_shift);
        let mut newx;
        let mut newy;
        let mut success;
        loop {
            count -= 1;
            if count > 0 {
                newx = oldx.wrapping_add(self.cdxdt >> to_fixed);
                self.cdxdt = self.cdxdt.wrapping_add(self.cd2xdt2 >> step);
                self.cd2xdt2 = self.cd2xdt2.wrapping_add(self.cd3xdt3);
                newy = oldy.wrapping_add(self.cdydt >> to_fixed);
                self.cdydt = self.cdydt.wrapping_add(self.cd2ydt2 >> step);
                self.cd2ydt2 = self.cd2ydt2.wrapping_add(self.cd3ydt3);
            } else {
                newx = self.c_last_x;
                newy = self.c_last_y;
            }
            // 定点误差可能让 y 回退，这里钉住。
            if newy < oldy {
                newy = oldy;
            }
            success = self.update_line(oldx, oldy, newx, newy);
            oldx = newx;
            oldy = newy;
            if count <= 0 || success {
                break;
            }
        }
        self.cx = newx;
        self.cy = newy;
        self.segment_count = count as u8;
        success
    }
}

// ───────────────────────────── SkBasicEdgeBuilder ─────────────────────────────

/// `SkBasicEdgeBuilder`：`edges` 为分配池，`list` 为 `fList`（指向池的下标）。
struct BasicBuilder {
    edges: Vec<Edge>,
    list: Vec<usize>,
    can_cull_to_the_right: bool,
}

#[derive(PartialEq)]
enum Combine {
    No,
    Partial,
    Total,
}

impl BasicBuilder {
    /// `SkBasicEdgeBuilder::combineVertical`。
    fn combine_vertical(&mut self, edge: &Edge, last_i: usize) -> Combine {
        let cull = self.can_cull_to_the_right;
        let last = &mut self.edges[last_i];
        // 只把原本就是直线的边当作竖直边（crbug.com/1154864）。
        if last.edge_type != EdgeType::Line || last.dxdy != 0 || edge.x != last.x {
            return Combine::No;
        }
        if edge.winding == last.winding {
            if edge.last_y.wrapping_add(1) == last.first_y {
                last.first_y = edge.first_y;
                return Combine::Partial;
            }
            if edge.first_y == last.last_y.wrapping_add(1) {
                last.last_y = edge.last_y;
                return Combine::Partial;
            }
            return Combine::No;
        }
        // SK_LEGACY_ALPHA_RUNS 未定义
        if !cull {
            return Combine::No;
        }
        if edge.first_y == last.first_y {
            if edge.last_y == last.last_y {
                return Combine::Total;
            }
            if edge.last_y < last.last_y {
                last.first_y = edge.last_y.wrapping_add(1);
                return Combine::Partial;
            }
            last.first_y = last.last_y.wrapping_add(1);
            last.last_y = edge.last_y;
            last.winding = edge.winding;
            return Combine::Partial;
        }
        if edge.last_y == last.last_y {
            if edge.first_y > last.first_y {
                last.last_y = edge.first_y.wrapping_sub(1);
                return Combine::Partial;
            }
            last.last_y = last.first_y.wrapping_sub(1);
            last.first_y = edge.first_y;
            last.winding = edge.winding;
            return Combine::Partial;
        }
        Combine::No
    }

    fn push(&mut self, e: Edge) {
        self.edges.push(e);
        self.list.push(self.edges.len() - 1);
    }
}

impl EdgeSink for BasicBuilder {
    fn can_cull_to_the_right(&self) -> bool {
        self.can_cull_to_the_right
    }

    /// `SkBasicEdgeBuilder::addLine`。
    fn add_line(&mut self, p0: Pt, p1: Pt) {
        let mut edge = Edge::new();
        if edge.set_line(p0, p1) {
            let vertical = edge.dxdy == 0 && edge.edge_type == EdgeType::Line;
            let combine = match self.list.last().copied() {
                Some(last) if vertical => self.combine_vertical(&edge, last),
                _ => Combine::No,
            };
            match combine {
                Combine::Total => {
                    self.list.pop();
                }
                Combine::Partial => {}
                Combine::No => self.push(edge),
            }
        }
    }

    fn add_quad(&mut self, pts: &[Pt]) {
        let mut edge = Edge::new();
        if edge.set_quadratic(pts) {
            self.push(edge);
        }
    }

    fn add_cubic(&mut self, pts: &[Pt]) {
        let mut edge = Edge::new();
        if edge.set_cubic(pts) {
            self.push(edge);
        }
    }

    fn clear(&mut self) {
        self.edges.clear();
        self.list.clear();
    }
}

// ───────────────────────────── 边链表（SkScanPriv.h） ─────────────────────────────

fn remove_edge(e: &mut [Edge], i: usize) {
    let (p, n) = (e[i].prev, e[i].next);
    e[p].next = n;
    e[n].prev = p;
}

fn insert_edge_after(e: &mut [Edge], i: usize, after: usize) {
    e[i].prev = after;
    e[i].next = e[after].next;
    let n = e[after].next;
    e[n].prev = i;
    e[after].next = i;
}

fn backward_insert_edge_based_on_x(e: &mut [Edge], i: usize) {
    let x = e[i].x;
    let mut prev = e[i].prev;
    while e[prev].prev != NIL && e[prev].x > x {
        prev = e[prev].prev;
    }
    if e[prev].next != i {
        remove_edge(e, i);
        insert_edge_after(e, i, prev);
    }
}

fn backward_insert_start(e: &[Edge], mut prev: usize, x: i32) -> usize {
    while e[prev].prev != NIL && e[prev].x > x {
        prev = e[prev].prev;
    }
    prev
}

/// `insert_new_edges`：把从 `curr_y` 起始的新边按 x 插入活动链表。
fn insert_new_edges(e: &mut [Edge], mut new_edge: usize, curr_y: i32) {
    if e[new_edge].first_y != curr_y {
        return;
    }
    let prev = e[new_edge].prev;
    if e[prev].x <= e[new_edge].x {
        return;
    }
    let mut start = backward_insert_start(e, prev, e[new_edge].x);
    loop {
        let next = e[new_edge].next;
        let mut already = false;
        loop {
            if e[start].next == new_edge {
                already = true;
                break;
            }
            let after = e[start].next;
            if e[after].x >= e[new_edge].x {
                break;
            }
            start = after;
        }
        if !already {
            remove_edge(e, new_edge);
            insert_edge_after(e, new_edge, start);
        }
        start = new_edge;
        new_edge = next;
        if e[new_edge].first_y != curr_y {
            break;
        }
    }
}

// ───────────────────────────── 扫描输出（含 InverseBlitter） ─────────────────────────────

/// `walk_edges` 的输出端：直接 blitter，或包一层 `InverseBlitter`（反向填充，
/// `PrePostInverseBlitterProc` 在每条扫描线前后被调用）。
enum Out<'a, 'b> {
    Direct(&'a mut (dyn Sink + 'b)),
    Inverse {
        inner: &'a mut (dyn Sink + 'b),
        first_x: i32,
        last_x: i32,
        prev_x: i32,
    },
}

impl Out<'_, '_> {
    fn blit_h(&mut self, x: i32, y: i32, width: i32) {
        match self {
            Out::Direct(s) => s.blit_h(x, y, width),
            Out::Inverse { inner, prev_x, .. } => {
                // InverseBlitter::blitH
                let inv_width = x.wrapping_sub(*prev_x);
                if inv_width > 0 {
                    inner.blit_h(*prev_x, y, inv_width);
                }
                *prev_x = x.wrapping_add(width);
            }
        }
    }

    fn has_proc(&self) -> bool {
        matches!(self, Out::Inverse { .. })
    }

    /// `InverseBlitter::prepost`。
    fn prepost(&mut self, y: i32, is_start: bool) {
        if let Out::Inverse {
            inner,
            first_x,
            last_x,
            prev_x,
        } = self
        {
            if is_start {
                *prev_x = *first_x;
            } else {
                let inv_width = last_x.wrapping_sub(*prev_x);
                if inv_width > 0 {
                    inner.blit_h(*prev_x, y, inv_width);
                }
            }
        }
    }
}

// ───────────────────────────── 扫描（walk_edges / walk_simple_edges） ─────────────────────────────

/// `walk_edges`：非零 / 奇偶环绕的通用扫描。
fn walk_edges(
    e: &mut [Edge],
    head: usize,
    even_odd: bool,
    out: &mut Out,
    start_y: i32,
    stop_y: i32,
    right_clip: i32,
) {
    let mut curr_y = start_y;
    let winding_mask: i32 = if even_odd { 1 } else { -1 };
    loop {
        let mut w: i32 = 0;
        let mut left: i32 = 0;
        let mut curr_e = e[head].next;
        let mut prev_x = e[head].x;
        if out.has_proc() {
            out.prepost(curr_y, true);
        }
        while e[curr_e].first_y <= curr_y {
            let x = super::fixed_round_to_int(e[curr_e].x);
            if (w & winding_mask) == 0 {
                // 区间开始
                left = x;
            }
            w = w.wrapping_add(i32::from(e[curr_e].winding));
            if (w & winding_mask) == 0 {
                // 区间结束
                let width = x.wrapping_sub(left);
                if width > 0 {
                    out.blit_h(left, curr_y, width);
                }
            }
            let next = e[curr_e].next;
            let new_x;
            let mut advance = true;
            if e[curr_e].last_y == curr_y {
                // 这条边在本行结束
                if e[curr_e].has_next_segment() && e[curr_e].next_segment() {
                    new_x = e[curr_e].x;
                } else {
                    remove_edge(e, curr_e);
                    advance = false;
                    new_x = 0;
                }
            } else {
                new_x = e[curr_e].x.wrapping_add(e[curr_e].dxdy);
                e[curr_e].x = new_x;
            }
            if advance {
                // NEXT_X：x 变小时向前冒泡，保持按 x 有序。
                if new_x < prev_x {
                    backward_insert_edge_based_on_x(e, curr_e);
                } else {
                    prev_x = new_x;
                }
            }
            curr_e = next;
        }
        if (w & winding_mask) != 0 {
            // 右边被裁掉了
            let width = right_clip.wrapping_sub(left);
            if width > 0 {
                out.blit_h(left, curr_y, width);
            }
        }
        if out.has_proc() {
            out.prepost(curr_y, false);
        }
        curr_y = curr_y.wrapping_add(1);
        if curr_y >= stop_y {
            break;
        }
        insert_new_edges(e, curr_e, curr_y);
    }
}

/// `update_edge`：返回 true 表示这条边还没走完。
fn update_edge(edge: &mut Edge, last_y: i32) -> bool {
    if last_y != edge.last_y {
        return true;
    }
    if !edge.has_next_segment() {
        return false;
    }
    edge.next_segment()
}

/// `walk_simple_edges`：要求 y 方向只变化一次（比凸更宽松），始终是一左一右两条边。
/// `ASSERT_RETURN` 在发布构建里仍然返回。
fn walk_simple_edges(e: &mut [Edge], head: usize, sink: &mut dyn Sink, start_y: i32, stop_y: i32) {
    let mut left_e = e[head].next;
    let mut rite_e = e[left_e].next;
    let mut curr_e = e[rite_e].next;
    // 曲线切分可能让起始边对不齐，取较大者。
    let mut local_top = e[left_e].first_y.max(e[rite_e].first_y);
    if local_top < start_y {
        return;
    }
    while local_top < stop_y {
        let mut local_bot = e[left_e].last_y.min(e[rite_e].last_y);
        local_bot = local_bot.min(stop_y.wrapping_sub(1));
        if local_top > local_bot {
            return;
        }
        let mut left = e[left_e].x;
        let d_left = e[left_e].dxdy;
        let mut rite = e[rite_e].x;
        let d_rite = e[rite_e].dxdy;
        let mut count = local_bot.wrapping_sub(local_top);
        if count < 0 {
            return;
        }
        if d_left == 0 && d_rite == 0 {
            let mut l = super::fixed_round_to_int(left);
            let mut r = super::fixed_round_to_int(rite);
            if l > r {
                std::mem::swap(&mut l, &mut r);
            }
            if l < r {
                count = count.wrapping_add(1);
                sink.blit_rect(l, local_top, r.wrapping_sub(l), count);
            }
            local_top = local_bot.wrapping_add(1);
        } else {
            loop {
                let mut l = super::fixed_round_to_int(left);
                let mut r = super::fixed_round_to_int(rite);
                if l > r {
                    std::mem::swap(&mut l, &mut r);
                }
                if l < r {
                    sink.blit_h(l, local_top, r.wrapping_sub(l));
                }
                // Sk32_can_overflow_add
                left = left.wrapping_add(d_left);
                rite = rite.wrapping_add(d_rite);
                local_top = local_top.wrapping_add(1);
                count -= 1;
                if count < 0 {
                    break;
                }
            }
        }
        e[left_e].x = left;
        e[rite_e].x = rite;
        if !update_edge(&mut e[left_e], local_bot) {
            if e[curr_e].first_y >= stop_y {
                return;
            }
            left_e = curr_e;
            curr_e = e[curr_e].next;
            if e[left_e].first_y != local_top {
                return;
            }
        }
        if !update_edge(&mut e[rite_e], local_bot) {
            if e[curr_e].first_y >= stop_y {
                return;
            }
            rite_e = curr_e;
            curr_e = e[curr_e].next;
            if e[rite_e].first_y != local_top {
                return;
            }
        }
    }
}

// ───────────────────────────── sk_fill_path / SkScan::FillPath ─────────────────────────────

/// `sk_fill_path`。
fn sk_fill_path(
    raw: &RawPath,
    clip_rect: IRect,
    sink: &mut dyn Sink,
    start_y: i32,
    stop_y: i32,
    contained: bool,
) {
    let mut builder = BasicBuilder {
        edges: Vec::new(),
        list: Vec::new(),
        can_cull_to_the_right: !raw.convex,
    };
    build_edges_with(
        &mut builder,
        raw,
        if contained { None } else { Some(&clip_rect) },
    );
    let mut edges = builder.edges;
    let mut list = builder.list;
    let count = list.len();
    let inverse = raw.fill.inverse;
    if count == 0 {
        if inverse {
            // 调用方已画了 start_y 之上与 stop_y 之下，这里只补中间。
            let mut rect = clip_rect;
            if rect.t < start_y {
                rect.t = start_y;
            }
            if rect.b > stop_y {
                rect.b = stop_y;
            }
            if !rect.is_empty() {
                sink.blit_rect(rect.l, rect.t, rect.width(), rect.height());
            }
        }
        return;
    }
    {
        // sort_edges：SkTQSort(compare_edges)，先比 fFirstY 再比 fX。
        let e = &edges;
        let lt = |a: usize, b: usize| -> bool {
            let (a, b) = (&e[a], &e[b]);
            if a.first_y != b.first_y {
                return a.first_y < b.first_y;
            }
            a.x < b.x
        };
        tqsort(&mut list, &lt);
    }
    for i in 1..count {
        let (p, n) = (list[i - 1], list[i]);
        edges[p].next = n;
        edges[n].prev = p;
    }
    let first = list[0];
    let last = list[count - 1];
    let mut head = Edge::new();
    head.prev = NIL;
    head.next = first;
    head.first_y = EDGE_HEAD_Y;
    head.x = MIN_S32;
    let mut tail = Edge::new();
    tail.prev = last;
    tail.next = NIL;
    tail.first_y = EDGE_TAIL_Y;
    // C++ 里尾哨兵的 fX 未初始化，扫描时不会读到。
    tail.x = MAX_S32;
    edges.push(head);
    let head_i = edges.len() - 1;
    edges.push(tail);
    let tail_i = edges.len() - 1;
    edges[first].prev = head_i;
    edges[last].next = tail_i;

    let mut start_y = start_y;
    let mut stop_y = stop_y;
    if !contained && start_y < clip_rect.t {
        start_y = clip_rect.t;
    }
    if !contained && stop_y > clip_rect.b {
        stop_y = clip_rect.b;
    }

    if inverse {
        let mut out = Out::Inverse {
            inner: sink,
            first_x: clip_rect.l,
            last_x: clip_rect.r,
            prev_x: 0,
        };
        walk_edges(
            &mut edges,
            head_i,
            raw.fill.even_odd,
            &mut out,
            start_y,
            stop_y,
            clip_rect.r,
        );
    } else if raw.convex && count >= 2 {
        // 凸路径的扫描不处理缺失的右边，所以至少要两条边。
        walk_simple_edges(&mut edges, head_i, sink, start_y, stop_y);
    } else {
        let mut out = Out::Direct(sink);
        walk_edges(
            &mut edges,
            head_i,
            raw.fill.even_odd,
            &mut out,
            start_y,
            stop_y,
            clip_rect.r,
        );
    }
}

/// `kConservativeRoundBias = 0.5 + 1.5 / SK_FDot6One`（double）。
const CONSERVATIVE_ROUND_BIAS: f64 = 0.5 + 1.5 / 64.;

/// `sk_double_saturate2int`：NaN 得 `SK_MaxS32`。
fn double_saturate2int(x: f64) -> i32 {
    if x.is_nan() {
        return MAX_S32;
    }
    let x = if x < f64::from(MAX_S32) {
        x
    } else {
        f64::from(MAX_S32)
    };
    let x = if x > f64::from(MIN_S32) {
        x
    } else {
        f64::from(MIN_S32)
    };
    x as i32
}

/// `conservative_round_to_int`：左上 `ceil(x − bias)`，右下 `floor(x + bias)`。
fn conservative_round_to_int(src: [f32; 4]) -> IRect {
    let down = |x: f32| double_saturate2int((f64::from(x) - CONSERVATIVE_ROUND_BIAS).ceil());
    let up = |x: f32| double_saturate2int((f64::from(x) + CONSERVATIVE_ROUND_BIAS).floor());
    IRect {
        l: down(src[0]),
        t: down(src[1]),
        r: up(src[2]),
        b: up(src[3]),
    }
}

/// `SkIRect::contains(const SkIRect&)`：两者都非空且包含。
fn irect_contains(outer: &IRect, inner: &IRect) -> bool {
    !inner.is_empty()
        && !outer.is_empty()
        && outer.l <= inner.l
        && outer.t <= inner.t
        && outer.r >= inner.r
        && outer.b >= inner.b
}

/// `SkRect::contains(const SkRect&)`：两者都非空且包含。
fn rect_contains(outer: [f32; 4], inner: [f32; 4]) -> bool {
    let empty = |r: [f32; 4]| !(r[0] < r[2] && r[1] < r[3]);
    !empty(inner)
        && !empty(outer)
        && outer[0] <= inner[0]
        && outer[1] <= inner[1]
        && outer[2] >= inner[2]
        && outer[3] >= inner[3]
}

/// `SkScan::FillPath(raw, origClip, blitter)`，裁剪区域为矩形。不抗锯齿：每个像素只看中心
/// 是否落在路径内。
pub(super) fn fill_path(raw: &RawPath, orig_clip: IRect, sink: &mut dyn Sink) {
    if orig_clip.is_empty() {
        return;
    }
    // clip_to_limit：边是 16.16 定点，裁剪的宽高必须放得进 SkFixed（skbug.com/40039252）。
    // 超出 ±LIMIT 时按局部瓦片平移后逐块扫描，避免长页面/大偏移下非 AA 裁剪与填充被静默抹除。
    const LIMIT: i32 = 32767 >> 1;
    let limit_r = IRect {
        l: -LIMIT,
        t: -LIMIT,
        r: LIMIT,
        b: LIMIT,
    };
    if !irect_contains(&limit_r, &orig_clip) {
        const TILE: i32 = 16000;
        let mut ty0 = orig_clip.t;
        while ty0 < orig_clip.b {
            let ty1 = ty0.saturating_add(TILE).min(orig_clip.b);
            let mut tx0 = orig_clip.l;
            while tx0 < orig_clip.r {
                let tx1 = tx0.saturating_add(TILE).min(orig_clip.r);
                let shifted = raw.translated(-(tx0 as f32), -(ty0 as f32));
                let local_clip = IRect {
                    l: 0,
                    t: 0,
                    r: tx1 - tx0,
                    b: ty1 - ty0,
                };
                let mut shift_sink = super::ShiftSink {
                    inner: sink,
                    dx: tx0,
                    dy: ty0,
                };
                fill_path(&shifted, local_clip, &mut shift_sink);
                tx0 = tx1;
            }
            ty0 = ty1;
        }
        return;
    }
    let clip = orig_clip;

    // SkRectPriv::MakeLargeS32：±2^29。
    const LARGE: f32 = (1_i32 << 29) as f32;
    let large = [-LARGE, -LARGE, LARGE, LARGE];
    let mut bounds = raw.bounds;
    let mut ir_pre_clipped = false;
    if !rect_contains(large, bounds) {
        // SkRect::intersect
        let l = bounds[0].max(large[0]);
        let t = bounds[1].max(large[1]);
        let r = bounds[2].min(large[2]);
        let b = bounds[3].min(large[3]);
        bounds = if l < r && t < b {
            [l, t, r, b]
        } else {
            [0.; 4]
        };
        ir_pre_clipped = true;
    }

    let ir = conservative_round_to_int(bounds);
    let inverse = raw.fill.inverse;
    if ir.is_empty() {
        if inverse {
            // blitRegion(矩形) → blitRect
            sink.blit_rect(clip.l, clip.t, clip.width(), clip.height());
        }
        return;
    }

    // SkScanClipper(blitter, clip, ir, skipRejectTest = inverse, irPreClipped)
    if !inverse && clip.intersect(&ir).is_none() {
        return;
    }
    let mut contained = false;
    let wrap = if !ir_pre_clipped && irect_contains(&clip, &ir) {
        contained = true;
        false
    } else {
        // 只有横向被裁时才需要包一层矩形裁剪。
        ir_pre_clipped || clip.l > ir.l || clip.r < ir.r
    };
    let mut rect_clip;
    let s: &mut dyn Sink = if wrap {
        rect_clip = RectClip { inner: sink, clip };
        &mut rect_clip
    } else {
        sink
    };
    if inverse {
        // sk_blit_above
        let above = IRect {
            l: clip.l,
            t: clip.t,
            r: clip.r,
            b: ir.t,
        };
        if !above.is_empty() {
            s.blit_rect(above.l, above.t, above.width(), above.height());
        }
    }
    sk_fill_path(raw, clip, s, ir.t, ir.b, contained);
    if inverse {
        // sk_blit_below
        let below = IRect {
            l: clip.l,
            t: ir.b,
            r: clip.r,
            b: clip.b,
        };
        if !below.is_empty() {
            s.blit_rect(below.l, below.t, below.width(), below.height());
        }
    }
}
