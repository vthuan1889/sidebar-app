use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let proto_dir = manifest_dir.join("../tern-bot-proto");

    println!(
        "cargo:rustc-env=TERN_BOT_TARGET_OS={}",
        env::var("CARGO_CFG_TARGET_OS").unwrap_or_else(|_| "unknown".into())
    );
    println!(
        "cargo:rustc-env=TERN_BOT_TARGET_ARCH={}",
        env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "unknown".into())
    );

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    collect_single(&manifest_dir.join("Cargo.toml"), "crates/tern-bot/Cargo.toml", &mut files);
    collect_single(&manifest_dir.join("build.rs"), "crates/tern-bot/build.rs", &mut files);
    collect_rs_dir(&manifest_dir.join("src"), "crates/tern-bot/src", &mut files);
    collect_single(&proto_dir.join("Cargo.toml"), "crates/tern-bot-proto/Cargo.toml", &mut files);
    collect_rs_dir(&proto_dir.join("src"), "crates/tern-bot-proto/src", &mut files);
    // [omp-persistent:start]
    let omp_ext_dir = manifest_dir.join("omp-persistent");
    collect_single(&omp_ext_dir.join("LICENSE"), "crates/tern-bot/omp-persistent/LICENSE", &mut files);
    collect_ext_dir(&omp_ext_dir, "crates/tern-bot/omp-persistent", "ts", &mut files);
    // [omp-persistent:end]
    let omp_mail_dir = manifest_dir.join("omp-mail-bridge");
    collect_ext_dir(&omp_mail_dir, "crates/tern-bot/omp-mail-bridge", "ts", &mut files);
    let builtin_skill = manifest_dir.join("skills/tern-bot/SKILL.md");
    collect_single(&builtin_skill, "crates/tern-bot/skills/tern-bot/SKILL.md", &mut files);

    files.sort_by(|a, b| a.0.cmp(&b.0));

    println!("cargo:rerun-if-changed={}", manifest_dir.join("Cargo.toml").display());
    println!("cargo:rerun-if-changed={}", manifest_dir.join("build.rs").display());
    println!("cargo:rerun-if-changed={}", manifest_dir.join("src").display());
    println!("cargo:rerun-if-changed={}", proto_dir.join("Cargo.toml").display());
    println!("cargo:rerun-if-changed={}", proto_dir.join("src").display());
    // [omp-persistent:start]
    println!("cargo:rerun-if-changed={}", omp_ext_dir.display());
    // [omp-persistent:end]
    println!("cargo:rerun-if-changed={}", omp_mail_dir.display());
    println!("cargo:rerun-if-changed={}", builtin_skill.display());

    let mut hasher = Sha256::new();
    for (rel, abs) in &files {
        println!("cargo:rerun-if-changed={}", abs.display());
        let raw = fs::read(abs).unwrap_or_default();
        let norm = normalize_lf(&raw);
        hasher.update(rel.as_bytes());
        hasher.update(&[0u8]);
        hasher.update(&norm);
        hasher.update(&[0u8]);
    }
    let digest = hasher.finalize();
    let short_hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    println!("cargo:rustc-env=TERN_BOT_BUILD_ID={pkg_ver}+{short_hex}");
}

fn collect_single(path: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) {
    if path.is_file() {
        out.push((rel.to_string(), path.to_path_buf()));
    }
}

fn collect_rs_dir(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    collect_ext_dir(dir, prefix, "rs", out);
}

// [omp-persistent:start]
fn collect_ext_dir(dir: &Path, prefix: &str, ext: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if ext == "ts" && name == "test" {
            continue;
        }
        let rel = format!("{prefix}/{name}");
        if path.is_dir() {
            collect_ext_dir(&path, &rel, ext, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some(ext) {
            out.push((rel, path));
        }
    }
}
// [omp-persistent:end]

fn normalize_lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

struct Sha256 {
    state: [u32; 8],
    bit_len: u64,
    buf: [u8; 64],
    buf_len: usize,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            bit_len: 0,
            buf: [0u8; 64],
            buf_len: 0,
        }
    }

    fn update(&mut self, data: &[u8]) {
        let mut idx = 0;
        self.bit_len = self.bit_len.wrapping_add((data.len() as u64) * 8);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            idx += take;
            if self.buf_len == 64 {
                let blk = self.buf;
                self.compress(&blk);
                self.buf_len = 0;
            }
        }
        while idx + 64 <= data.len() {
            let mut blk = [0u8; 64];
            blk.copy_from_slice(&data[idx..idx + 64]);
            self.compress(&blk);
            idx += 64;
        }
        if idx < data.len() {
            let rem = data.len() - idx;
            self.buf[..rem].copy_from_slice(&data[idx..]);
            self.buf_len = rem;
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let total_bits = self.bit_len;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let blk = self.buf;
            self.compress(&blk);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&total_bits.to_be_bytes());
        let blk = self.buf;
        self.compress(&blk);
        let mut out = [0u8; 32];
        for (i, w) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
            0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
            0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
            0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
            0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
            0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
            0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
        ];
        let mut w = [0u32; 64];
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        let delta = [a, b, c, d, e, f, g, h];
        for (s, x) in self.state.iter_mut().zip(delta) {
            *s = s.wrapping_add(x);
        }
    }
}
