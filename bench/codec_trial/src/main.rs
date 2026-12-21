//! Single-worker, interleaved, independent tile records. Includes no actual application code.
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use std::io::{BufReader, Read};
use std::{env, fs::File, time::Instant};

enum Codec {
    Reference(Compress, Decompress),
    Fast(libdeflater::Compressor, libdeflater::Decompressor),
    Zstd(
        zstd::bulk::Compressor<'static>,
        zstd::bulk::Decompressor<'static>,
    ),
    Lz4,
}
impl Codec {
    fn new(n: &str) -> Self {
        let level = || n[1..].parse::<i32>().unwrap();
        match n.as_bytes()[0] {
            b'f' => Self::Reference(
                Compress::new(Compression::new(level() as u32), false),
                Decompress::new(false),
            ),
            b'l' => Self::Fast(
                libdeflater::Compressor::new(libdeflater::CompressionLvl::new(level()).unwrap()),
                libdeflater::Decompressor::new(),
            ),
            b'z' => Self::Zstd(
                zstd::bulk::Compressor::new(level()).unwrap(),
                zstd::bulk::Decompressor::new().unwrap(),
            ),
            b'b' => Self::Lz4,
            _ => panic!("{n}"),
        }
    }
    fn compress(&mut self, data: &[u8], dst: &mut [u8]) -> usize {
        match self {
            Self::Reference(enc, _) => {
                enc.reset();
                assert_eq!(
                    enc.compress(data, dst, FlushCompress::Finish).unwrap(),
                    Status::StreamEnd
                );
                assert_eq!(enc.total_in(), data.len() as u64);
                enc.total_out() as usize
            }
            Self::Fast(enc, _) => enc.deflate_compress(data, dst).unwrap(),
            Self::Zstd(enc, _) => enc.compress_to_buffer(data, dst).unwrap(),
            Self::Lz4 => lz4_flex::block::compress_into(data, dst).unwrap(),
        }
    }
    fn decode(&mut self, data: &[u8], dst: &mut [u8]) -> usize {
        match self {
            Self::Reference(_, dec) => {
                dec.reset(false);
                assert_eq!(
                    dec.decompress(data, dst, FlushDecompress::Finish).unwrap(),
                    Status::StreamEnd
                );
                assert_eq!(dec.total_in(), data.len() as u64);
                dec.total_out() as usize
            }
            Self::Fast(_, dec) => dec.deflate_decompress(data, dst).unwrap(),
            Self::Zstd(_, dec) => dec.decompress_to_buffer(data, dst).unwrap(),
            Self::Lz4 => lz4_flex::block::decompress_into(data, dst).unwrap(),
        }
    }
}
#[derive(Default)]
struct Stats {
    bytes: usize,
    enc: Vec<u64>,
    dec: Vec<u64>,
    cross: Vec<u64>,
    max: usize,
}
fn us(v: &mut [u64], p: usize) -> f64 {
    if v.is_empty() {
        return 0.;
    }
    v.sort_unstable();
    v[(v.len() - 1) * p / 100] as f64 / 1e3
}
fn main() {
    let args: Vec<_> = env::args().collect();
    let mut input = BufReader::new(File::open(&args[1]).unwrap());
    let names: Vec<_> = args[2].split(',').collect();
    let stride: usize = args[3].parse().unwrap();
    let mut other = Codec::new("f6");
    let mut methods: Vec<_> = names
        .iter()
        .map(|s| (Codec::new(s), Stats::default()))
        .collect();
    let mut size = [0u8; 4];
    let mut n = 0usize;
    let mut raw = 0;
    let (mut data, mut dst, mut tmp) = (vec![], vec![], vec![]);
    loop {
        if input.read(&mut size[..1]).unwrap() == 0 {
            break;
        }
        input.read_exact(&mut size[1..]).unwrap();
        let len = u32::from_le_bytes(size) as usize;
        assert!((1..=16 << 20).contains(&len));
        data.resize(len, 0);
        input.read_exact(&mut data).unwrap();
        n += 1;
        if (n - 1) % stride != 0 {
            continue;
        }
        raw += len;
        dst.resize(len + len / 4 + 256, 0);
        tmp.resize(len + 1, 0);
        let m = methods.len();
        for k in 0..m {
            let i = (k + (n - 1) / stride) % m;
            let (codec, stats) = &mut methods[i];
            let t = Instant::now();
            let compressed = codec.compress(&data, &mut dst);
            stats.enc.push(t.elapsed().as_nanos() as u64);
            stats.bytes += compressed;
            stats.max = stats.max.max(compressed);
            let t = Instant::now();
            let wrote = codec.decode(&dst[..compressed], &mut tmp);
            stats.dec.push(t.elapsed().as_nanos() as u64);
            assert_eq!(wrote, len);
            assert!(tmp[..wrote] == data[..]);
            if matches!(codec, Codec::Fast(..)) {
                let t = Instant::now();
                let wrote = other.decode(&dst[..compressed], &mut tmp);
                stats.cross.push(t.elapsed().as_nanos() as u64);
                assert_eq!(wrote, len);
                assert!(tmp[..wrote] == data[..]);
            }
        }
    }
    println!(
        "records={n} selected={} uncompressed={raw}",
        methods[0].1.enc.len()
    );
    for (name, (_, mut stats)) in names.iter().zip(methods) {
        println!(
            "{name} bytes={} max={} encode={:.2}/{:.2} decode={:.2}/{:.2} legacy_decode={:.2}/{:.2} us",
            stats.bytes,
            stats.max,
            us(&mut stats.enc, 50),
            us(&mut stats.enc, 99),
            us(&mut stats.dec, 50),
            us(&mut stats.dec, 99),
            us(&mut stats.cross, 50),
            us(&mut stats.cross, 99)
        );
    }
}
