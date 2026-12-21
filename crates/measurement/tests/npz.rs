//! `.npz` export, read back with a minimal `.npy` parser (numpy's format
//! 1.0: magic, header dict, raw little-endian data).

use avrcal_measurement::export::write_npz;
use avrcal_measurement::manifest::Receiver;
use avrcal_measurement::{Manifest, MeasurementSet, Mic, Response, Scale};
use std::collections::BTreeMap;
use std::io::Read;

struct Npy {
    descr: String,
    shape: Vec<usize>,
    data: Vec<u8>,
}

fn parse(bytes: &[u8]) -> Npy {
    assert_eq!(&bytes[..6], b"\x93NUMPY");
    assert_eq!((bytes[6], bytes[7]), (1, 0));
    let len = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
    assert_eq!((10 + len) % 64, 0, "header padded to 64 bytes");
    let header = std::str::from_utf8(&bytes[10..10 + len]).unwrap();
    assert!(header.ends_with('\n'));
    assert!(header.contains("'fortran_order': False"));
    let field = |k: &str| {
        let i = header.find(k).unwrap() + k.len();
        header[i..].trim_start_matches([':', ' ', '\''])
    };
    let descr = field("'descr'").split('\'').next().unwrap().to_string();
    let shape_s = field("'shape'");
    let shape_s = &shape_s[1..shape_s.find(')').unwrap()];
    let shape = shape_s.split(',').map(str::trim).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap()).collect();
    Npy { descr, shape, data: bytes[10 + len..].to_vec() }
}

fn f32s(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
}

fn u32s(b: &[u8]) -> Vec<u32> {
    b.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
}

fn strings(n: &Npy) -> Vec<String> {
    let width: usize = n.descr.trim_start_matches("<U").parse().unwrap();
    u32s(&n.data)
        .chunks(width)
        .map(|c| c.iter().filter(|&&u| u != 0).map(|&u| char::from_u32(u).unwrap()).collect())
        .collect()
}

fn set() -> MeasurementSet {
    let mic = Mic::Audyssey { correction_applied: false };
    let m = Manifest::new(Receiver { model: Some("AVR".into()), host: None, firmware: None }, mic, 48000, Scale { factor: 1.0, basis: "t".into() });
    let mut s = MeasurementSet::new(m);
    // P0: FL (48 samples), C, SW1; P1: FL, SW1 (C absent).
    for (p, ch, n, refi) in [(0, "FL", 48, 5), (0, "C", 64, 5), (0, "SW1", 64, 5), (1, "FL", 64, 7), (1, "SW1", 64, 7)] {
        let samples = (0..n).map(|k| p as f32 * 1000.0 + ch.len() as f32 * 100.0 + k as f32).collect();
        s.responses.push(Response { position: p, channel: ch.into(), reference_index: refi, samples });
    }
    s
}

fn read_npz(path: &std::path::Path) -> BTreeMap<String, Npy> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    (0..z.len())
        .map(|i| {
            let mut f = z.by_index(i).unwrap();
            let mut b = Vec::new();
            f.read_to_end(&mut b).unwrap();
            (f.name().unwrap().trim_end_matches(".npy").to_string(), parse(&b))
        })
        .collect()
}

#[test]
fn npz_holds_a_position_by_channel_cube_with_its_labels() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("set.npz");
    write_npz(&set(), &path).unwrap();
    let a = read_npz(&path);
    let keys: Vec<&str> = a.keys().map(String::as_str).collect();
    assert_eq!(keys, ["channels", "lengths", "manifest", "measured", "positions", "reference_index", "responses", "sample_rate"]);

    assert_eq!(strings(&a["channels"]), ["FL", "C", "SW1"], "channel i labels responses[:, i]");
    assert_eq!(a["positions"].descr, "<u4");
    assert_eq!(u32s(&a["positions"].data), [0, 1]);

    let r = &a["responses"];
    assert_eq!((r.descr.as_str(), r.shape.clone()), ("<f4", vec![2, 3, 64]));
    let v = f32s(&r.data);
    let at = |p: usize, c: usize, k: usize| v[(p * 3 + c) * 64 + k];
    assert_eq!(at(0, 0, 0), 200.0, "P0 FL starts at its first sample");
    assert_eq!(at(0, 0, 47), 247.0);
    assert!(at(0, 0, 48).is_nan(), "shorter response padded with NaN");
    assert_eq!(at(1, 2, 3), 1303.0, "P1 SW1");
    assert!((0..64).all(|k| at(1, 1, k).is_nan()), "P1 C absent");

    assert_eq!(a["lengths"].shape, [2, 3]);
    assert_eq!(u32s(&a["lengths"].data), [48, 64, 64, 64, 0, 64]);
    assert_eq!((a["measured"].descr.as_str(), a["measured"].data.clone()), ("|b1", vec![1, 1, 1, 1, 0, 1]));
    assert_eq!(a["reference_index"].descr, "<i8");
    assert_eq!(a["reference_index"].data, [5i64.to_le_bytes(), 7i64.to_le_bytes()].concat());
    assert_eq!((a["sample_rate"].shape.len(), u32s(&a["sample_rate"].data)), (0, vec![48000]));
    let manifest = strings(&a["manifest"]).remove(0);
    assert!(manifest.contains("\"sample_rate\": 48000"), "{manifest}");
}

#[test]
fn npz_refuses_an_invalid_set() {
    let mut s = set();
    s.responses[1].samples[0] = f32::NAN;
    let dir = tempfile::tempdir().unwrap();
    assert!(write_npz(&s, &dir.path().join("x.npz")).is_err());
}
