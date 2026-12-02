//! A compute program that asks the card for the console's ray-tracing node
//! test ([`super::shader::OP_BVH64_INTERSECT_RAY`]) over nodes the host puts
//! before it: the host runs it to learn whether its card and its shader
//! compiler have the instruction, before it tells the translator so
//! ([`super::set_host_bvh`]).
//!
//! One raw buffer, the root unordered access view `u0` in
//! [`super::ROOT_CBV_SPACE`]: [`node_probe_node`] at its first byte (a box
//! node of 32-bit floats, one of 16-bit floats at byte 128 and a triangle at
//! byte 192), the card's address of that byte in 256-byte units at
//! [`NODE_PROBE_ADDRESS`] (two dwords), and [`NODE_PROBE_CASES`] tests of four
//! result dwords each from [`NODE_PROBE_RESULT`], which [`node_probe_matches`]
//! checks. The host may write the nodes itself or run [`node_probe_writer`]
//! (then a UAV barrier) before the probe. The first case alone is the probe of
//! before (lucalocastro/VIctory-xmem 2039e43b added the others): a host that
//! reads only it compares it with [`NODE_PROBE_FOUND`].

use super::bitcode::{Attr, Bin, Cast, Term, V};
use super::shader::{OP_BVH64_INTERSECT_RAY, Shader, flags};
use crate::bvh;

/// The card's canonical address of a node: the base in 256-byte units
/// (`base`, two dwords, sign-extended from 48 bits) plus `offset` nodes of
/// 64 bytes, as the instruction's node pointer with `kind` in its low bits.
pub(super) fn card_pointer(s: &mut Shader, c: usize, base: [V; 2], offset: V, kind: V) -> V {
    let i64t = s.m.int(64);
    let [k3, k6, k8, k16, k40] = [3, 6, 8, 16, 40].map(|n| s.m.int_const(i64t, n));
    let lo = s.m.cast(c, Cast::ZExt, base[0], i64t);
    let hi = s.m.cast(c, Cast::ZExt, base[1], i64t);
    let lo = s.m.bin(c, Bin::Shl, lo, k8);
    let hi = s.m.bin(c, Bin::Shl, hi, k40);
    let base48 = s.m.bin(c, Bin::Or, lo, hi);
    let base_shl = s.m.bin(c, Bin::Shl, base48, k16);
    let base_va = s.m.bin(c, Bin::AShr, base_shl, k16);
    let offset = s.m.bin(c, Bin::Shl, offset, k6);
    let node_va = s.m.bin(c, Bin::Add, base_va, offset);
    let node = s.m.bin(c, Bin::LShr, node_va, k3);
    let address_bits = s.m.int_const(i64t, ((1i64 << 42) - 1) << 3);
    let address = s.m.bin(c, Bin::And, node, address_bits);
    let kind = s.m.cast(c, Cast::ZExt, kind, i64t);
    s.m.bin(c, Bin::Or, address, kind)
}

/// The instruction's four result dwords, or the inline test's miss of a
/// triangle (no distance, `t` infinite) where `missing_triangle` holds.
pub(super) fn card_result(s: &mut Shader, c: usize, missing_triangle: V, found: V) -> [V; 4] {
    let zero = s.m.i32(0);
    let miss = [s.m.i32(f32::INFINITY.to_bits()), zero, zero, zero];
    std::array::from_fn(|k| {
        let value = s.m.extract(c, found, k as u32);
        s.m.select(c, missing_triangle, miss[k], value)
    })
}

/// Bytes of the buffer.
pub const NODE_PROBE_BYTES: u32 = 512;
/// See the module.
pub const NODE_PROBE_ADDRESS: u32 = 256;
/// See the module.
pub const NODE_PROBE_RESULT: u32 = 272;
/// See the module.
pub const NODE_PROBE_CASES: usize = 6;

const CHILDREN: [u32; 4] = [0x105, 0x20c, 0x304, 0x400];
/// The centres of the box nodes' four boxes, each one unit to every side.
const CENTRES: [[f32; 3]; 4] = [
    [30.0, 0.0, 0.0],
    [10.0, 0.0, 0.0],
    [10.0, 5.0, 0.0],
    [20.0, 0.0, 0.0],
];
const DIRECTION: [f32; 3] = [1.0, 0.01, -0.005];
const EXTENT: f32 = 1000.0;
const TRIANGLE: [[f32; 3]; 3] = [[10.0, -1.0, -1.0], [10.0, 2.0, -1.0], [10.0, -1.0, 2.0]];

/// What the instruction returns for the probe's ray over either box node:
/// the boxes it enters nearest first, then the one it passes.
pub const NODE_PROBE_FOUND: [u32; 4] = [CHILDREN[1], CHILDREN[3], CHILDREN[0], bvh::NONE];

/// The probe's nodes (256 bytes): a box node of 32-bit floats at byte 0,
/// the same boxes in 16-bit floats at byte 128 and a triangle at byte 192.
pub fn node_probe_node() -> [u32; 64] {
    let mut words = [0u32; 64];
    words[..4].copy_from_slice(&CHILDREN);
    for (n, centre) in CENTRES.iter().enumerate() {
        for a in 0..3 {
            words[4 + 6 * n + a] = (centre[a] - 1.0).to_bits();
            words[7 + 6 * n + a] = (centre[a] + 1.0).to_bits();
        }
    }
    words[32..36].copy_from_slice(&CHILDREN);
    // The same bounds as halves: each dword a low and a high one.
    let half_bounds: [[u32; 6]; 4] = [
        [0x4f40, 0xbc00, 0xbc00, 0x4fc0, 0x3c00, 0x3c00],
        [0x4880, 0xbc00, 0xbc00, 0x4980, 0x3c00, 0x3c00],
        [0x4880, 0x4400, 0xbc00, 0x4980, 0x4600, 0x3c00],
        [0x4cc0, 0xbc00, 0xbc00, 0x4d40, 0x3c00, 0x3c00],
    ];
    for (dst, bounds) in words[36..48].chunks_exact_mut(3).zip(half_bounds) {
        for (pair, word) in bounds.chunks_exact(2).zip(dst) {
            *word = pair[0] | pair[1] << 16;
        }
    }
    for (word, value) in words[48..].iter_mut().zip(TRIANGLE.into_iter().flatten()) {
        *word = value.to_bits();
    }
    words[63] = 4; // barycentric I of vertex 0 and J of vertex 1
    words
}

/// A compute program that writes [`node_probe_node`] at the buffer's first
/// byte through the UAV, for a host that has the card make the nodes.
pub fn node_probe_writer() -> Vec<u8> {
    let mut s = Shader::new(false);
    s.threads = Some([1, 1, 1]);
    let b = s.entry;
    let buffer = s.root_uav_handle(0);
    let undef = s.m.undef(s.t.i32);
    let (align, mask) = (s.m.i32(4), s.m.i8(15));
    for (n, words) in node_probe_node().chunks_exact(4).enumerate() {
        let mut args = vec![buffer, s.m.i32(n as u32 * 16), undef];
        args.extend(words.iter().map(|&word| s.m.i32(word)));
        args.extend([mask, align]);
        let void = s.t.void;
        s.op(b, "rawBufferStore.i32", Attr::NoUnwind, void, 140, &args);
    }
    s.m.terminate(b, Term::Ret);
    s.finish()
}

/// The probe, a DXIL container: the 32-bit box node by the address relative
/// to the descriptor (the probe of before), then the 16-bit box node, the
/// triangle hit and passed by, a missing triangle (the inline test's miss)
/// and a missing box node (no children) by full card addresses, as the
/// translated node test makes them.
pub fn node_probe() -> Vec<u8> {
    let mut s = Shader::new(false);
    s.threads = Some([1, 1, 1]);
    let b = s.entry;
    let buffer = s.root_uav_handle(0);
    let (i32t, res, found) = (s.t.i32, s.t.res_ret, s.t.cbuf_ret);
    let (undef, align) = (s.m.undef(i32t), s.m.i32(4));
    let (at, two) = (s.m.i32(NODE_PROBE_ADDRESS), s.m.i8(3));
    let address = s.op(
        b,
        "rawBufferLoad.f32",
        Attr::ReadOnly,
        res,
        139,
        &[buffer, at, undef, two, align],
    );
    let address: [_; 2] = std::array::from_fn(|k| {
        let f = s.m.extract(b, address, k as u32);
        s.m.cast(b, Cast::Bitcast, f, i32t)
    });
    let sort = s.m.i32(bvh::BOX_SORT);
    let word1 = s.m.bin(b, Bin::Or, address[1], sort);
    let extent = s.m.f32(EXTENT.to_bits());
    let control =
        s.m.i32(bvh::DESCRIPTOR_TYPE << 28 | bvh::RETURN_BARYCENTRICS);
    // The last node the descriptor spans: the triangle's.
    let last = s.m.i32(3);
    let high_zero = s.m.i32(0);
    let all_nodes = s.m.i32(u32::MAX);
    let full =
        s.m.i32(bvh::SIZE_HIGH | bvh::DESCRIPTOR_TYPE << 28 | bvh::RETURN_BARYCENTRICS);
    let i64t = s.m.int(64);
    let k32 = s.m.int_const(i64t, 32);
    s.flags |= flags::INT64;
    let inverse = DIRECTION.map(|d| 1.0 / d);
    // (Node pointer: 64-byte node and kind; ray origin; a missing triangle.)
    let tests = [
        (5, [0.0; 3], false),         // byte 0, box32
        (2 * 8 + 4, [0.0; 3], false), // byte 128, box16
        (3 * 8, [0.0; 3], false),     // byte 192, triangle
        (3 * 8, [0.0, 8.0, 0.0], false),
        (7, [0.0; 3], true),  // missing triangle: the inline test's miss
        (7, [0.0; 3], false), // missing box: no children
    ];
    for (case, (pointer, origin, missing_triangle)) in tests.into_iter().enumerate() {
        let mut args = if case == 0 {
            vec![
                address[0],
                word1,
                last,
                control,
                s.m.i32(pointer),
                high_zero,
                extent,
            ]
        } else {
            let pointer = if case >= 4 {
                s.m.int_const(i64t, -1)
            } else {
                let offset = s.m.int_const(i64t, i64::from(pointer >> 3));
                let kind = s.m.i32(pointer & 7);
                card_pointer(&mut s, b, address, offset, kind)
            };
            let low = s.m.cast(b, Cast::Trunc, pointer, i32t);
            let high = s.m.bin(b, Bin::LShr, pointer, k32);
            let high = s.m.cast(b, Cast::Trunc, high, i32t);
            vec![high_zero, sort, all_nodes, full, low, high, extent]
        };
        for f in origin.iter().chain(&DIRECTION).chain(&inverse) {
            args.push(s.m.f32(f.to_bits()));
        }
        let result = s.op(
            b,
            "bvh64IntersectRay",
            Attr::ReadOnly,
            found,
            OP_BVH64_INTERSECT_RAY,
            &args,
        );
        let mut store = vec![buffer, s.m.i32(NODE_PROBE_RESULT + 16 * case as u32), undef];
        // The module's own true and false (all ones), not a second `i1 1`.
        let missing = s.m.bool(missing_triangle);
        store.extend(card_result(&mut s, b, missing, result));
        store.extend([s.m.i8(15), align]);
        let void = s.t.void;
        s.op(b, "rawBufferStore.i32", Attr::NoUnwind, void, 140, &store);
    }
    s.m.terminate(b, Term::Ret);
    s.finish()
}

/// Whether the probe's results are the console's: both box nodes give
/// [`NODE_PROBE_FOUND`], the triangle is hit at 10 and passed by, the
/// missing triangle misses and the missing box node has no children.
pub fn node_probe_matches(results: &[[u32; 4]; NODE_PROBE_CASES]) -> bool {
    let [hit_num, hit_den, ..] = results[2].map(f32::from_bits);
    let [miss_num, miss_den, ..] = results[3].map(f32::from_bits);
    results[0] == NODE_PROBE_FOUND
        && results[1] == NODE_PROBE_FOUND
        && ((hit_num / hit_den) - 10.0).abs() < 0.001
        && (miss_num / miss_den) == f32::INFINITY
        && results[4] == [f32::INFINITY.to_bits(), 0, 0, 0]
        && results[5] == [bvh::NONE; 4]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_probe_nodes_match_the_software_reference() {
        let words = node_probe_node();
        let ray = bvh::Ray::new([0.0; 3], DIRECTION, EXTENT);
        let mixed = |at, kind, ray: &bvh::Ray| {
            let mut node = [0; 28];
            let size = if kind == 5 { 28 } else { 16 };
            node[..size].copy_from_slice(&words[at..at + size]);
            bvh::intersect(&node, kind, ray, true)
        };
        let miss = bvh::Ray::new([0.0, 8.0, 0.0], DIRECTION, EXTENT);
        assert!(node_probe_matches(&[
            mixed(0, 5, &ray),
            mixed(32, 4, &ray),
            mixed(48, 0, &ray),
            mixed(48, 0, &miss),
            [f32::INFINITY.to_bits(), 0, 0, 0],
            [bvh::NONE; 4],
        ]));
    }

    /// The nodes and the results stay clear of the address, and all fit.
    #[test]
    fn the_probe_buffer_layout_holds_together() {
        assert!(node_probe_node().len() as u32 * 4 <= NODE_PROBE_ADDRESS);
        assert!(NODE_PROBE_ADDRESS + 8 <= NODE_PROBE_RESULT);
        assert!(NODE_PROBE_RESULT + 16 * NODE_PROBE_CASES as u32 <= NODE_PROBE_BYTES);
    }
}
