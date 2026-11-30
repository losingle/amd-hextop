//! Strict D6-symmetric axial hexagonal coordinate math, closed concentric ring
//! spiral generation, and screen/world projections for the 3-layer hybrid honeycomb.
//!
//! Every visual layer (Inner Core, UMC Bus Ring, Outer VRAM Shell) is guaranteed to
//! be invariant under all 12 symmetries of the dihedral group D6:
//! - horizontal reflection `(x, y) -> (-x, y)`
//! - vertical reflection `(x, y) -> (x, -y)`
//! - 60-degree axial rotation `(q, r) -> (-r, q + r)`

/// Axial hexagonal coordinates `(q, r)` in pointy-top orientation.
///
/// Cube coordinate `s = -q - r`, so hex distance from origin is
/// `max(|q|, |r|, |q + r|)`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct HexCoord {
    pub q: i32,
    pub r: i32,
}

impl HexCoord {
    #[inline]
    pub const fn new(q: i32, r: i32) -> Self {
        Self { q, r }
    }

    /// Concentric ring index: `max(|q|, |r|, |q + r|)`.
    #[inline]
    pub fn ring(self) -> u32 {
        let s = -(self.q + self.r);
        self.q.abs().max(self.r.abs()).max(s.abs()) as u32
    }

    /// 60-degree clockwise axial rotation around `(0, 0)`.
    #[cfg(test)]
    #[inline]
    pub const fn rotate_60_cw(self) -> Self {
        Self::new(-self.r, self.q + self.r)
    }

    /// Compact terminal grid projection (`2 cols x 1 row` cell spacing;
    /// odd rows are offset horizontally by `+1 col` for tight interlocking).
    ///
    /// Notice: `col = q + r.div_euclid(2)` and `x = 2 * col + r.rem_euclid(2)`
    /// simplifies identically to `x = 2 * q + r`.
    #[inline]
    pub const fn compact_pos(self) -> (i32, i32) {
        (2 * self.q + self.r, self.r)
    }

    /// Continuous pointy-top hex center in y-up world coordinates (for Braille Canvas).
    #[inline]
    pub fn to_world_pointy(self, hex_size: f64) -> (f64, f64) {
        let sqrt3 = 3.0_f64.sqrt();
        let x = hex_size * sqrt3 * (self.q as f64 + (self.r as f64) * 0.5);
        let y = -hex_size * 1.5 * (self.r as f64);
        (x, y)
    }

    /// Euclidean radial distance from `(0, 0)` in pointy-top unit space.
    #[inline]
    pub fn radial_distance(self) -> f64 {
        let (x, y) = self.to_world_pointy(1.0);
        (x * x + y * y).sqrt() / 3.0_f64.sqrt()
    }
}

/// The 6 clockwise axial step directions starting from top-left `(0, -k)`.
const CLOCKWISE_DIRS: [(i32, i32); 6] = [(1, 0), (0, 1), (-1, 1), (-1, 0), (0, -1), (1, -1)];

/// Generate all hexagonal coordinates on a single concentric `ring` in
/// deterministic clockwise order starting at **12 o'clock** (top-center).
///
/// Ring 0 yields 1 cell `[(0, 0)]`; ring `k >= 1` yields `6 * k` cells.
pub fn ring_coords(ring: u32) -> Vec<HexCoord> {
    if ring == 0 {
        return vec![HexCoord::new(0, 0)];
    }

    let k = ring as i32;
    let mut coords = Vec::with_capacity((6 * ring) as usize);
    let mut q = 0;
    let mut r = -k;

    for &(dq, dr) in &CLOCKWISE_DIRS {
        for _ in 0..k {
            coords.push(HexCoord::new(q, r));
            q += dq;
            r += dr;
        }
    }

    // Rotate starting point from 11 o'clock `(0, -k)` to 12 o'clock top-center
    // so clockwise VRAM arcs sweep symmetrically from the vertical axis.
    let shift = (ring as usize) / 2;
    coords.rotate_left(shift);
    coords
}

/// Generate all coordinates from ring `0` through `max_ring` inclusive in
/// deterministic clockwise spiral order.
pub fn generate_spiral(max_ring: u32) -> Vec<HexCoord> {
    let total = total_cells_through_ring(max_ring) as usize;
    let mut out = Vec::with_capacity(total);
    for ring in 0..=max_ring {
        out.extend(ring_coords(ring));
    }
    out
}

/// Total number of hex cells in rings `0..=ring`: `1 + 3 * r * (r + 1)`.
#[inline]
pub const fn total_cells_through_ring(ring: u32) -> u32 {
    1 + 3 * ring * (ring + 1)
}

/// Choose the closed regular hexagonal core radius `R_cu` whose centered
/// hexagonal cell count `1 + 3 * r * (r + 1)` best represents `cu_count`
/// without ever leaving asymmetric orphan dots in an outer ring.
///
/// Examples:
/// - `2 CUs` (Radeon 610M) -> `R_cu = 1` (7-cell closed crystal)
/// - `64 CUs` (Radeon AI PRO R9700) -> `R_cu = 4` (61-cell closed crystal)
/// - `96 CUs` (RX 7900 XTX) -> `R_cu = 5` (91-cell closed crystal)
pub fn nearest_closed_core_ring(cu_count: u32) -> u32 {
    if cu_count <= 1 {
        return 0;
    }
    let mut best_r = 1_u32;
    let mut best_diff = total_cells_through_ring(1).abs_diff(cu_count);

    for r in 2..=12 {
        let cells = total_cells_through_ring(r);
        let diff = cells.abs_diff(cu_count);
        if diff < best_diff {
            best_r = r;
            best_diff = diff;
        } else {
            break;
        }
    }

    best_r
}

/// Choose the inclusive outer ring `vram_end_ring >= vram_start_ring` whose
/// complete closed shell cell count is closest to `target_vram_cells`.
/// Guarantees the outer silhouette is always a closed D6-symmetric hexagon.
pub fn snap_closed_vram_end_ring(vram_start_ring: u32, target_vram_cells: usize) -> (u32, usize) {
    let target = target_vram_cells.max(1);
    let mut ring = vram_start_ring;
    let mut total = (6 * ring) as usize;
    let mut best_ring = ring;
    let mut best_total = total;
    let mut best_diff = total.abs_diff(target);

    while total < target && ring < 40 {
        ring += 1;
        total += (6 * ring) as usize;
        let diff = total.abs_diff(target);
        if diff <= best_diff {
            best_ring = ring;
            best_total = total;
            best_diff = diff;
        }
    }

    (best_ring, best_total)
}

/// Precomputed geometry metadata for a single honeycomb cell.
#[derive(Copy, Clone, Debug)]
pub struct HexCell {
    pub coord: HexCoord,
    pub radial_dist: f64,
    pub world_x: f64,
    pub world_y: f64,
}

impl HexCell {
    fn from_coord(coord: HexCoord) -> Self {
        let (world_x, world_y) = coord.to_world_pointy(1.0);
        Self {
            coord,
            radial_dist: coord.radial_distance(),
            world_x,
            world_y,
        }
    }

    #[inline]
    pub const fn compact_pos(&self) -> (i32, i32) {
        self.coord.compact_pos()
    }
}

/// Complete D6-symmetric 3-layer concentric honeycomb topology with clean
/// 1-ring dark breathing moats isolating the floating UMC memory bus:
///
/// 1. **Inner Core** (`ring 0..=r_cu`): Closed regular hexagonal CU reactor.
/// 2. **Inner Moat** (`ring == r_cu + 1`): Clean dark separation channel.
/// 3. **UMC Bus Ring** (`ring == r_cu + 2`): Floating 1-cell luminous memory bus.
/// 4. **Outer Moat** (`ring == r_cu + 3`): Clean dark separation channel.
/// 5. **Outer Shell** (`ring vram_start_ring..=vram_end_ring`): Closed regular
///    hexagonal VRAM capacity crystal filled clockwise from 12 o'clock.
#[derive(Clone, Debug)]
pub struct HoneycombLayout {
    pub cu_count: u32,
    pub target_vram_cells: usize,
    pub vram_cell_count: usize,
    pub r_cu: u32,
    pub bus_ring: u32,
    pub vram_start_ring: u32,
    pub vram_end_ring: u32,
    pub cu_cells: Vec<HexCell>,
    pub bus_cells: Vec<HexCell>,
    pub vram_cells: Vec<HexCell>,
    pub world_half_extent_x: f64,
    pub world_half_extent_y: f64,
}

impl HoneycombLayout {
    /// Build a strictly D6-symmetric 3-layer concentric honeycomb for a GPU
    /// with `cu_count` physical CUs and `target_vram_cells` approximate VRAM slices.
    pub fn build(cu_count: u32, target_vram_cells: usize) -> Self {
        let r_cu = nearest_closed_core_ring(cu_count);
        let bus_ring = r_cu + 2; // 1-ring dark breathing moat at r_cu + 1
        let vram_start_ring = r_cu + 4; // 1-ring dark breathing moat at r_cu + 3
        let (vram_end_ring, vram_cell_count) =
            snap_closed_vram_end_ring(vram_start_ring, target_vram_cells);

        // 1. Inner Core: complete closed regular hexagon across rings 0..=r_cu.
        let cu_cells: Vec<HexCell> = generate_spiral(r_cu)
            .into_iter()
            .map(HexCell::from_coord)
            .collect();

        // 2. Middle Floating Isolation Ring: full 6*bus_ring UMC moat.
        let bus_cells: Vec<HexCell> = ring_coords(bus_ring)
            .into_iter()
            .map(HexCell::from_coord)
            .collect();

        // 3. Outer Shell: complete closed rings vram_start_ring..=vram_end_ring.
        let mut vram_cells = Vec::with_capacity(vram_cell_count);
        for ring in vram_start_ring..=vram_end_ring {
            for coord in ring_coords(ring) {
                vram_cells.push(HexCell::from_coord(coord));
            }
        }

        // Compute world bounding box across all active layers (for Braille canvas).
        let mut max_wx = 1.0_f64;
        let mut max_wy = 1.0_f64;

        for cell in cu_cells
            .iter()
            .chain(bus_cells.iter())
            .chain(vram_cells.iter())
        {
            max_wx = max_wx.max(cell.world_x.abs() + 1.15);
            max_wy = max_wy.max(cell.world_y.abs() + 1.25);
        }

        Self {
            cu_count,
            target_vram_cells,
            vram_cell_count: vram_cells.len(),
            r_cu,
            bus_ring,
            vram_start_ring,
            vram_end_ring,
            cu_cells,
            bus_cells,
            vram_cells,
            world_half_extent_x: max_wx,
            world_half_extent_y: max_wy,
        }
    }
}

/// Compute the 6 vertices of a pointy-top hexagon centered at `(cx, cy)` with radius `radius`.
pub fn pointy_hex_vertices(cx: f64, cy: f64, radius: f64) -> [(f64, f64); 6] {
    let mut verts = [(0.0, 0.0); 6];
    for (i, vert) in verts.iter_mut().enumerate() {
        let angle_rad = (60.0 * (i as f64) - 30.0).to_radians();
        *vert = (cx + radius * angle_rad.cos(), cy + radius * angle_rad.sin());
    }
    verts
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn assert_d6_symmetric(cells: &[HexCell], label: &str) {
        let axial_set: HashSet<HexCoord> = cells.iter().map(|c| c.coord).collect();
        let compact_set: HashSet<(i32, i32)> = cells.iter().map(HexCell::compact_pos).collect();

        assert_eq!(
            axial_set.len(),
            cells.len(),
            "{label} must have zero duplicate axial coords"
        );

        for cell in cells {
            // 1. 60-degree rotational invariance (implies full C6 symmetry)
            let rot = cell.coord.rotate_60_cw();
            assert!(
                axial_set.contains(&rot),
                "{label} violates 60° rotational symmetry at {:?} (missing {:?})",
                cell.coord,
                rot
            );

            // 2. Left-right mirror invariance in compact terminal coordinates
            let (x, y) = cell.compact_pos();
            assert!(
                compact_set.contains(&(-x, y)),
                "{label} violates left-right mirror symmetry at ({x}, {y})"
            );

            // 3. Top-bottom mirror invariance in compact terminal coordinates
            assert!(
                compact_set.contains(&(x, -y)),
                "{label} violates top-bottom mirror symmetry at ({x}, {y})"
            );
        }
    }

    #[test]
    fn spiral_has_zero_duplicates_and_exact_ring_counts() {
        let max_ring = 10;
        let spiral = generate_spiral(max_ring);
        let expected_total = total_cells_through_ring(max_ring) as usize;
        assert_eq!(spiral.len(), expected_total);

        let unique: HashSet<HexCoord> = spiral.iter().copied().collect();
        assert_eq!(
            unique.len(),
            spiral.len(),
            "spiral must have zero duplicate coords"
        );

        // Verify exact ring counts: 1, 6, 12, 18, 24, ...
        for r in 0..=max_ring {
            let ring = ring_coords(r);
            let expected = if r == 0 { 1 } else { (6 * r) as usize };
            assert_eq!(ring.len(), expected, "ring {r} count mismatch");
            let ring_unique: HashSet<HexCoord> = ring.iter().copied().collect();
            assert_eq!(ring_unique.len(), expected);
            for coord in ring {
                assert_eq!(coord.ring(), r, "coord {coord:?} should lie on ring {r}");
            }
        }
    }

    #[test]
    fn honeycomb_layout_is_strictly_d6_symmetric_with_clean_dual_moats() {
        for &cu_count in &[1, 2, 16, 36, 61, 64, 80, 96, 120] {
            for &target_vram in &[16, 128, 256, 512] {
                let layout = HoneycombLayout::build(cu_count, target_vram);

                // Verify closed concentric ring counts and dual 1-ring breathing moats.
                assert_eq!(
                    layout.cu_cells.len(),
                    total_cells_through_ring(layout.r_cu) as usize
                );
                assert_eq!(layout.bus_ring, layout.r_cu + 2);
                assert_eq!(layout.bus_cells.len(), (6 * layout.bus_ring) as usize);
                assert_eq!(layout.vram_start_ring, layout.r_cu + 4);
                assert!(layout.vram_end_ring >= layout.vram_start_ring);
                assert_eq!(layout.vram_cells.len(), layout.vram_cell_count);

                // Every layer individually satisfies full D6 symmetry (mirror + 60° rotation).
                assert_d6_symmetric(&layout.cu_cells, "cu_cells");
                assert_d6_symmetric(&layout.bus_cells, "bus_cells");
                assert_d6_symmetric(&layout.vram_cells, "vram_cells");

                // All 3 layers are strictly disjoint with empty moat rings between them.
                let mut seen = HashSet::new();
                for cell in &layout.cu_cells {
                    assert!(cell.coord.ring() <= layout.r_cu);
                    assert!(seen.insert(cell.coord));
                }
                for cell in &layout.bus_cells {
                    assert_eq!(cell.coord.ring(), layout.bus_ring);
                    assert!(seen.insert(cell.coord));
                }
                for cell in &layout.vram_cells {
                    assert!(cell.coord.ring() >= layout.vram_start_ring);
                    assert!(cell.coord.ring() <= layout.vram_end_ring);
                    assert!(seen.insert(cell.coord));
                }
            }
        }
    }

    #[test]
    fn compact_projection_interlocks_odd_rows() {
        assert_eq!(HexCoord::new(0, 0).compact_pos(), (0, 0));
        assert_eq!(HexCoord::new(1, 0).compact_pos(), (2, 0));
        assert_eq!(HexCoord::new(-1, 0).compact_pos(), (-2, 0));
        assert_eq!(HexCoord::new(0, 1).compact_pos(), (1, 1));
        assert_eq!(HexCoord::new(-1, 1).compact_pos(), (-1, 1));
        assert_eq!(HexCoord::new(0, -1).compact_pos(), (-1, -1));
        assert_eq!(HexCoord::new(1, -1).compact_pos(), (1, -1));
    }
}
