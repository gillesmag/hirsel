use super::*;

pub(super) enum TestBinding {
    Toolchain,
    Exact(ContentHash),
    Floor {
        tested: ContentHash,
        minor: u32,
        patch: u32,
    },
}

fn c_leb(out: &mut Vec<u8>, mut value: usize) {
    while value >= 128 {
        out.push((value as u8 & 127) | 128);
        value >>= 7;
    }
    out.push(value as u8);
}

fn c_frame(out: &mut Vec<u8>, bytes: &[u8]) {
    c_leb(out, bytes.len());
    out.extend_from_slice(bytes);
}

/// Independent canonical C v7 encoder (`docs/spec/packages.md` §1), whose minimum
/// Hirsel is the first v7 reader, 0.6.0.
pub(super) fn encode_c_v7(
    name: &str,
    (major, minor, patch): (u32, u32, u32),
    pre: &str,
    bindings: &[(&str, &str, u32, TestBinding)],
    files: &[(&str, &[&str], &[u8])],
) -> (ContentHash, Vec<u8>) {
    let mut out = Vec::new();
    c_leb(&mut out, 7); // C v7
    for n in [0, 6, 0] {
        c_leb(&mut out, n); // min_hirsel
    }
    c_frame(&mut out, name.as_bytes());
    for n in [major, minor, patch] {
        c_leb(&mut out, n as usize);
    }
    c_frame(&mut out, pre.as_bytes());
    c_frame(&mut out, b"charge-v1");
    for limit in [16777216, 67108864, 4096, 33554432] {
        c_leb(&mut out, limit);
    }
    c_leb(&mut out, bindings.len());
    for (alias, dep_name, dep_major, binding) in bindings {
        c_frame(&mut out, alias.as_bytes());
        c_frame(&mut out, dep_name.as_bytes());
        c_leb(&mut out, *dep_major as usize);
        match binding {
            TestBinding::Toolchain => c_leb(&mut out, 0),
            TestBinding::Exact(root) => {
                c_leb(&mut out, 1);
                out.extend_from_slice(&root.0);
            }
            TestBinding::Floor {
                tested,
                minor,
                patch,
            } => {
                c_leb(&mut out, 2);
                out.extend_from_slice(&tested.0);
                c_leb(&mut out, *minor as usize);
                c_leb(&mut out, *patch as usize);
            }
        }
    }
    c_leb(&mut out, files.len());
    for (path, module, bytes) in files {
        c_frame(&mut out, path.as_bytes());
        c_leb(&mut out, module.len());
        for part in *module {
            c_frame(&mut out, part.as_bytes());
        }
        c_frame(&mut out, bytes);
    }
    c_leb(&mut out, 0); // foreign modules
    c_leb(&mut out, 0); // assets
    let root = ContentHash::of_parts("hirsel.library-root.v1", [&out[..]]);
    (root, out)
}

/// Build a well-formed C v7 payload whose total encoded length is `exact_len` bytes,
/// carrying a pinned contained WebAssembly foreign module row sized to hit `exact_len`.
pub(super) fn encode_c_v7_exact_size(name: &str, exact_len: usize) -> (ContentHash, Vec<u8>) {
    use sha2::{Digest, Sha256};

    let (_, mut prefix) = encode_c_v7(
        name,
        (1, 0, 0),
        "",
        &[],
        &[
            (
                "ext.hirsel",
                &["ext"],
                b"pub fn noop(f: Foreign[lib.Box]) -> u64\n",
            ),
            (
                "lib.hirsel",
                &["lib"],
                b"pub opaque type Box {}\npub fn ok() -> u64 { 1 }\n",
            ),
        ],
    );
    prefix.pop(); // empty asset count
    prefix.pop(); // replace 0 foreign-module count with 1 contained wasm module
    c_leb(&mut prefix, 1);
    c_leb(&mut prefix, 1);
    c_frame(&mut prefix, b"ext");
    c_frame(&mut prefix, b"ext_");
    c_leb(&mut prefix, 1);
    c_frame(&mut prefix, b"ext.wasm");
    let mut wasm_len = exact_len - prefix.len() - 40;
    loop {
        let mut wasm = vec![0u8; wasm_len];
        wasm[..8].copy_from_slice(b"\0asm\x01\x00\x00\x00");
        let pin: [u8; 32] = Sha256::digest(&wasm).into();
        let mut out = Vec::with_capacity(exact_len + 16);
        out.extend_from_slice(&prefix);
        out.extend_from_slice(&pin);
        c_frame(&mut out, &wasm);
        c_leb(&mut out, 0); // imports
        c_leb(&mut out, 0); // assets
        if out.len() == exact_len {
            let root = ContentHash::of_parts("hirsel.library-root.v1", [&out[..]]);
            return (root, out);
        }
        wasm_len = if out.len() > exact_len {
            wasm_len - (out.len() - exact_len)
        } else {
            wasm_len + (exact_len - out.len())
        };
    }
}
