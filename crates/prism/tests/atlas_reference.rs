//! Bit-for-bit comparison of `prism::atlas` with the original C++ implementation.
//!
//! `data/atlas_reference.txt` was produced by a driver linked against the C++ engine
//! (`AtlasBuilder::build(nullptr)`): for each case it lists the accepted image count, the layout
//! hash, every page's size and `Image::hash` (so edge extrusion is covered pixel for pixel) and
//! every region in `names()` order. The images are synthetic and deterministic (PCG32 sizes, a
//! 32-bit integer mix for pixels), regenerated here from the `case` line of each block.
//!
//! On top of the differential check, every layout is validated against first principles: regions
//! inside their pages, padded rectangles disjoint, every pixel (including the extruded border)
//! equal to the nearest source pixel, and the layout independent of insertion order.
use std::fmt::Write as _;

use prism::atlas::{Atlas, AtlasBuilder, AtlasOptions};
use prism::image::Image;
use prism::types::Rng;

const REFERENCE: &str = include_str!("data/atlas_reference.txt");

/// Name alphabet (UTF-8 multi-byte characters included, so name ordering is a byte ordering).
const ALPHABET: [&str; 14] = ["a", "b", "c", "X", "Y", "Z", "0", "1", "9", "_", "-", "é", "ß", "字"];

struct Spec {
    name: String,
    seed: u64,
    n: i32,
    w: (i32, i32),
    h: (i32, i32),
    max_size: i32,
    pad: i32,
    pow2: bool,
    rand_names: bool,
    shuffle: bool,
}

fn range(v: &str) -> (i32, i32) {
    let (a, b) = v.split_once('-').expect("lo-hi");
    (a.parse().expect("lo"), b.parse().expect("hi"))
}

fn parse_spec(line: &str) -> Spec {
    let mut it = line.split_whitespace();
    assert_eq!(it.next(), Some("case"), "{line}");
    let name = it.next().expect("case name").to_owned();
    let mut spec = Spec {
        name,
        seed: 0,
        n: 0,
        w: (0, 0),
        h: (0, 0),
        max_size: 0,
        pad: 0,
        pow2: false,
        rand_names: false,
        shuffle: false,
    };
    for kv in it {
        let (k, v) = kv.split_once('=').expect("key=value");
        match k {
            "seed" => spec.seed = v.parse().expect("seed"),
            "n" => spec.n = v.parse().expect("n"),
            "w" => spec.w = range(v),
            "h" => spec.h = range(v),
            "max" => spec.max_size = v.parse().expect("max"),
            "pad" => spec.pad = v.parse().expect("pad"),
            "pow2" => spec.pow2 = v == "1",
            "names" => spec.rand_names = v == "rand",
            "shuffle" => spec.shuffle = v == "1",
            _ => panic!("unknown key {k} in {line}"),
        }
    }
    spec
}

/// Pixels derived from position and seed only; the alpha channel varies too.
fn content(w: i32, h: i32, seed: u32) -> Image {
    let mut im = Image::new(w, h, 0);
    for y in 0..h {
        for x in 0..w {
            let mut v = seed.wrapping_mul(2_654_435_761).wrapping_add(((x * 31 + y * 17) as u32).wrapping_mul(40503));
            v ^= v >> 13;
            v = v.wrapping_mul(0x85eb_ca6b);
            v ^= v >> 16;
            im.set_pixel(x, y, v);
        }
    }
    im
}

fn hex(s: &str) -> String {
    s.bytes().fold(String::new(), |mut out, b| {
        write!(out, "{b:02x}").unwrap();
        out
    })
}

fn options(s: &Spec) -> AtlasOptions {
    AtlasOptions { max_size: s.max_size, padding: s.pad, power_of_two: s.pow2 }
}

/// The case's images in generation order (the order the C++ driver draws them from the generator).
fn generate(s: &Spec) -> Vec<(String, Image)> {
    let mut rng = Rng::new(s.seed);
    (0..s.n)
        .map(|i| {
            let w = rng.range_int(s.w.0, s.w.1);
            let h = rng.range_int(s.h.0, s.h.1);
            let name = if s.rand_names {
                let len = rng.range_int(1, 6);
                (0..len).map(|_| ALPHABET[rng.range_int(0, ALPHABET.len() as i32 - 1) as usize]).collect()
            } else {
                format!("img{i}")
            };
            (name, content(w, h, i as u32))
        })
        .collect()
}

fn insertion_order(s: &Spec) -> Vec<usize> {
    let mut order: Vec<usize> = (0..s.n as usize).collect();
    let mut sh = Rng::new(s.seed ^ 0x5555);
    for i in (1..s.n as usize).rev() {
        let j = sh.range_int(0, i as i32) as usize;
        order.swap(i, j);
    }
    order
}

struct Outcome {
    atlas: Atlas,
    accepted: Vec<(String, Image)>,
    shuffled_layout: u64,
    transcript: Vec<String>,
}

fn run(s: &Spec) -> Outcome {
    let items = generate(s);
    let mut b = AtlasBuilder::new(options(s));
    let accepted: Vec<(String, Image)> = items.iter().filter(|(n, im)| b.add(n, im)).cloned().collect();
    assert_eq!(b.count(), accepted.len());
    let atlas = b.build(None);

    let mut shuffled = AtlasBuilder::new(options(s));
    for i in insertion_order(s) {
        shuffled.add(&items[i].0, &items[i].1);
    }
    let shuffled_layout = shuffled.build(None).layout_hash();

    let mut t = vec![format!("accepted {}", accepted.len())];
    t.push(format!(
        "pages {} regions {} layout {:016x}",
        atlas.page_count(),
        atlas.region_count(),
        atlas.layout_hash()
    ));
    for p in 0..atlas.page_count() {
        let pg = atlas.page_image(p);
        t.push(format!("page {p} {}x{} hash {:016x} tex {}", pg.width, pg.height, pg.hash(), atlas.page_texture(p)));
    }
    t.push(if s.shuffle {
        format!("shuffled_layout {shuffled_layout:016x}")
    } else {
        "shuffled_layout none".to_owned()
    });
    for n in atlas.names() {
        let r = atlas.find(&n).expect("listed name resolves");
        t.push(format!("r {} {} {} {} {} {}", hex(&n), r.page, r.src.x, r.src.y, r.src.w, r.src.h));
    }
    Outcome { atlas, accepted, shuffled_layout, transcript: t }
}

/// The reference file split into `(case line, expected lines)`.
fn reference_blocks() -> Vec<(&'static str, Vec<&'static str>)> {
    let mut blocks: Vec<(&str, Vec<&str>)> = Vec::new();
    for line in REFERENCE.lines() {
        if line.starts_with("case ") {
            blocks.push((line, Vec::new()));
        } else {
            blocks.last_mut().expect("the file starts with a case line").1.push(line);
        }
    }
    blocks
}

#[test]
fn matches_the_cpp_engine_layout_and_pixels() {
    let blocks = reference_blocks();
    assert_eq!(blocks.len(), 16, "reference cases");
    for (header, expected) in &blocks {
        let spec = parse_spec(header);
        let got = run(&spec);
        for (i, (g, e)) in got.transcript.iter().zip(expected).enumerate() {
            assert_eq!(g, e, "case {} line {}", spec.name, i + 1);
        }
        assert_eq!(got.transcript.len(), expected.len(), "case {}: number of lines", spec.name);
    }
}

#[test]
fn layout_does_not_depend_on_insertion_order() {
    for (header, _) in reference_blocks() {
        let spec = parse_spec(header);
        if !spec.shuffle {
            continue; // duplicate names: which copy is accepted depends on the order, by design
        }
        let got = run(&spec);
        assert_eq!(got.atlas.layout_hash(), got.shuffled_layout, "case {}", spec.name);
    }
}

fn rects_apart(a: [i32; 4], b: [i32; 4]) -> bool {
    a[0] + a[2] <= b[0] || b[0] + b[2] <= a[0] || a[1] + a[3] <= b[1] || b[1] + b[3] <= a[1]
}

#[test]
fn every_layout_satisfies_the_packing_invariants() {
    for (header, _) in reference_blocks() {
        let spec = parse_spec(header);
        let Outcome { atlas, accepted, .. } = run(&spec);
        let pad = spec.pad.clamp(0, 8);
        let max = spec.max_size.clamp(16, 16384);
        assert_eq!(atlas.region_count(), accepted.len(), "case {}", spec.name);

        let mut padded: Vec<Vec<[i32; 4]>> = vec![Vec::new(); atlas.page_count()];
        for (name, img) in &accepted {
            let r = atlas.find(name).unwrap_or_else(|| panic!("case {}: {name:?} missing", spec.name));
            let page = atlas.page_image(r.page);
            assert!(page.width <= max && page.height <= max, "case {}: page larger than max_size", spec.name);
            assert_eq!((r.src.w, r.src.h), (img.width, img.height), "case {} {name:?}", spec.name);
            assert!(
                r.src.x >= pad
                    && r.src.y >= pad
                    && r.src.x + r.src.w + pad <= page.width
                    && r.src.y + r.src.h + pad <= page.height,
                "case {} {name:?}: padded region leaves its page",
                spec.name
            );
            // every padded pixel is the nearest source pixel (the image itself in the middle, the extruded edge outside)
            for y in -pad..img.height + pad {
                for x in -pad..img.width + pad {
                    let want = img.get_pixel(x.clamp(0, img.width - 1), y.clamp(0, img.height - 1));
                    assert_eq!(
                        page.get_pixel(r.src.x + x, r.src.y + y),
                        want,
                        "case {} {name:?} at ({x},{y})",
                        spec.name
                    );
                }
            }
            padded[r.page].push([r.src.x - pad, r.src.y - pad, r.src.w + 2 * pad, r.src.h + 2 * pad]);
        }
        for (p, rects) in padded.iter().enumerate() {
            for (i, a) in rects.iter().enumerate() {
                for b in &rects[i + 1..] {
                    assert!(rects_apart(*a, *b), "case {} page {p}: {a:?} overlaps {b:?}", spec.name);
                }
            }
        }
        if spec.pow2 {
            for p in 0..atlas.page_count() {
                let pg = atlas.page_image(p);
                assert_eq!(pg.width, pg.height, "case {}: power-of-two pages are square", spec.name);
                assert!(
                    pg.width as u32 == max as u32 || pg.width.count_ones() == 1,
                    "case {} page {p}: {}",
                    spec.name,
                    pg.width
                );
            }
        }
    }
}
