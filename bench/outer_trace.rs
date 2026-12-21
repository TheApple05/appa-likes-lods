//! Cast native camera rays against full Java chunk occupancy. No LOD input.
//! All output distances are horizontal blocks. A missing chunk ends a ray,
//! and leaves, fluid and uncertain shapes are flagged separately.
use std::{
    collections::HashMap,
    env, fs,
    io::{self, BufReader, BufWriter, Read, Write},
};

fn pull<const N: usize>(src: &mut impl Read) -> [u8; N] {
    let mut a = [0; N];
    src.read_exact(&mut a).unwrap();
    a
}
struct Volume {
    cells: HashMap<(i32, i32), Vec<u8>>,
}
impl Volume {
    fn load(file: &str) -> Self {
        let mut r = BufReader::new(fs::File::open(file).unwrap());
        assert_eq!(&pull::<4>(&mut r), b"HVR1");
        let mut cells = HashMap::new();
        loop {
            let mut hdr = [0; 12];
            if r.read(&mut hdr[..1]).unwrap() == 0 {
                break;
            }
            r.read_exact(&mut hdr[1..]).unwrap();
            let [x, z, n] = std::array::from_fn(|i| {
                i32::from_le_bytes(hdr[i * 4..i * 4 + 4].try_into().unwrap())
            });
            assert!((1..=256 * 384).contains(&n));
            let mut col = Vec::with_capacity(384 * 256);
            for _ in 0..n {
                let w = u32::from_le_bytes(pull(&mut r));
                let len = (w & 0xffffff) as usize;
                let kind = (w >> 24) as u8;
                assert!(len > col.len() && len <= 384 * 256 && kind <= 15);
                col.resize(len, kind);
            }
            assert_eq!(col.len(), 384 * 256);
            assert!(cells.insert((x, z), col).is_none());
        }
        assert!(!cells.is_empty());
        Self { cells }
    }
    fn cast(&self, eye: [f64; 3], d: [f64; 3], limit: f64) -> [f32; 4] {
        let mut a = 0.0;
        if eye[1] >= 320. {
            if d[1] >= 0. {
                return [0., 0., 0., 0.];
            }
            a = (319.999999 - eye[1]) / d[1];
        }
        let mut p: [i32; 3] = std::array::from_fn(|i| (eye[i] + d[i] * a).floor() as i32);
        let step = d.map(|v| if v < 0. { -1 } else { 1 });
        let delta = d.map(|v| 1. / v.abs());
        let mut side: [f64; 3] = std::array::from_fn(|i| {
            if d[i] == 0. {
                return f64::INFINITY;
            }
            let bound = p[i] + i32::from(d[i] > 0.);
            (f64::from(bound) - eye[i]) / d[i]
        });
        let mut current = (i32::MIN, i32::MIN);
        let mut chunk: &[u8] = &[];
        let mut first = 0.;
        while a < limit && (-64..320).contains(&p[1]) {
            let k = (p[0] >> 4, p[2] >> 4);
            if k != current {
                let Some(c) = self.cells.get(&k) else {
                    return [0., 0., first, -(a as f32)];
                };
                current = k;
                chunk = c;
            }
            let off = (((p[2] & 15) * 16 + (p[0] & 15)) * 384 + 64 + p[1]) as usize;
            let kind = chunk[off];
            let axis = if side[0] < side[1] {
                if side[0] < side[2] { 0 } else { 2 }
            } else if side[1] < side[2] {
                1
            } else {
                2
            };
            let b = side[axis];
            if kind != 0 && b > a + 1e-9 {
                if kind == 5 {
                    if first == 0. {
                        first = a as f32;
                    }
                } else {
                    let h = match kind {
                        3 | 4 if p[1] == 319 || chunk[off + 1] != kind => 8. / 9.,
                        8..=15 => f64::from(kind - 7) / 8.,
                        _ => 1.,
                    };
                    let top = f64::from(p[1]) + h;
                    let mut t = a;
                    if eye[1] + a * d[1] > top {
                        t = if d[1] < 0. { (top - eye[1]) / d[1] } else { b };
                    }
                    if t < b - 1e-9 && t < limit {
                        return [t as f32, kind as f32, first, (eye[1] + d[1] * t) as f32];
                    }
                }
            }
            p[axis] += step[axis];
            a = b;
            side[axis] += delta[axis];
        }
        [0., 0., first, 0.]
    }
}
fn main() {
    let volume = Volume::load(&env::args().nth(1).unwrap());
    let mut src = BufReader::new(io::stdin().lock());
    let mut out = BufWriter::new(io::stdout().lock());
    let poses = u32::from_le_bytes(pull(&mut src));
    assert!(poses > 0 && poses < 1024);
    for _ in 0..poses {
        let eye = [0.; 3].map(|_| f64::from_le_bytes(pull(&mut src)));
        let limit = f64::from_le_bytes(pull(&mut src));
        let n = u32::from_le_bytes(pull(&mut src));
        assert!((0.0..=5000.).contains(&limit) && n <= 1440 * 2560);
        for _ in 0..n {
            let ray = [0.; 3].map(|_| f64::from_le_bytes(pull(&mut src)));
            assert!(ray.into_iter().all(f64::is_finite));
            let r = ray[0].hypot(ray[2]);
            assert!(r > 1e-12);
            for f in volume.cast(eye, ray.map(|v| v / r), limit) {
                out.write_all(&f.to_le_bytes()).unwrap()
            }
        }
        out.flush().unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sign_and_edges() {
        let mut value = vec![0; 384 * 256];
        let at = |x: usize, z: usize, y: usize| (16 * z + x) * 384 + 64 + y;
        value[at(2, 0, 60)] = 1;
        value[at(1, 0, 61)] = 5;
        value[at(3, 0, 60)] = 10;
        value[at(4, 0, 60)] = 3;
        let v = Volume {
            cells: HashMap::from([((-1, 0), value)]),
        };
        let hit = |x: f64, d: f64| v.cast([x, 62., 0.5], [1., d, 0.], 32.);
        assert_eq!(hit(-16., -0.5), [2., 1., 1., 61.]);
        let nw = hit(-14., -1.);
        assert_eq!(nw[0], 1.625);
        assert_eq!(nw[1], 10.);
        let water = hit(-13., -1.);
        assert!((water[0] - 1.111111).abs() < 0.0001);
        assert_eq!(water[1], 3.);
        assert_eq!(v.cast([-14., 60.2, 0.5], [-1., 0., 0.], 16.)[0], 0.);
        assert!(v.cast([-14., 60.2, 0.5], [-1., 0., 0.], 16.)[3] < 0.);
        assert_eq!(v.cast([-11., 60.2, 0.5], [-1., 0., 0.], 16.)[1], 3.);
    }
}
