//! Embeds `halo.manifest`, the icon and what Windows says about the program in halo.exe.

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=halo.manifest");
    println!("cargo:rerun-if-changed=build.rs");
    let target = |key: &str| std::env::var(key).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") == "windows" && target("CARGO_CFG_TARGET_ENV") == "msvc" {
        let folder = target("CARGO_MANIFEST_DIR");
        // The main thread gets 1 MB here and 8 MB elsewhere; closing a second window needs more
        // than 1 in a debug build. Only what is used takes memory.
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        // Libraries that are loaded with the program come from Windows' own folder, not from the
        // one halo.exe is in. For those it loads later see `vendor/guard`.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{folder}\\halo.manifest");
        let resources = Path::new(&target("OUT_DIR")).join("halo.res");
        match std::fs::write(&resources, resource_file()) {
            Ok(()) => println!("cargo:rustc-link-arg-bins={}", resources.display()),
            Err(e) => println!("cargo:warning=halo.exe gets no icon: {e}"),
        }
    }
}

// Kinds of resources.
const ICON: u16 = 3;
const ICON_GROUP: u16 = 14;
const VERSION: u16 = 16;

/// The sizes Windows shows icons at, in pixels.
const SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 96, 128];

/// A `.res` file, which the linker takes as it is.
fn resource_file() -> Vec<u8> {
    let mut file = resource(0, 0, &[]);
    let mut group = Vec::new();
    push(&mut group, &[0, 1, SIZES.len() as u16]);
    for (id, size) in (1..).zip(SIZES) {
        let picture = picture(size);
        group.extend([size as u8, size as u8, 0, 0]);
        push(&mut group, &[1, 32]);
        group.extend((picture.len() as u32).to_le_bytes());
        push(&mut group, &[id]);
        file.extend(resource(ICON, id, &picture));
    }
    file.extend(resource(ICON_GROUP, 1, &group));
    file.extend(resource(VERSION, 1, &about()));
    file
}

fn push(to: &mut Vec<u8>, words: &[u16]) {
    to.extend(words.iter().flat_map(|w| w.to_le_bytes()));
}

/// Fill up to a multiple of four bytes.
fn align(bytes: &mut Vec<u8>) {
    bytes.resize(bytes.len().next_multiple_of(4), 0);
}

fn resource(kind: u16, id: u16, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32_u32.to_le_bytes());
    // 0xFFFF: a number and not a name.
    push(&mut out, &[0xffff, kind, 0xffff, id]);
    // No version, may be moved, in American English.
    out.extend(0_u32.to_le_bytes());
    push(
        &mut out,
        if kind == 0 {
            &[0, 0]
        } else {
            &[0x1030, 0x0409]
        },
    );
    out.extend([0; 8]);
    out.extend(data);
    align(&mut out);
    out
}

/// The mark in black and white: a cursor with a ring around it. `ui::icons::MARK` is the same.
fn picture(size: u32) -> Vec<u8> {
    const BLACK: [u8; 4] = [0x0d, 0x0d, 0x0d, 0xff];
    const WHITE: [u8; 4] = [0xf2, 0xf2, 0xf2, 0xff];
    // In sixteenths of the picture, on whole pixels.
    let at = |part: u32| (part * size + 8) / 16;
    let line = at(1).max(1);
    let (left, right) = (at(1), size - at(1));
    let inside = |x: u32, y: u32, [l, t, r, b]: [u32; 4]| x >= l && x < r && y >= t && y < b;
    let ring = [left, left, right, right];
    let hole = [left + line, left + line, right - line, right - line];
    let cursor = [at(5), at(4), size - at(5), size - at(4)];

    let mut out = Vec::new();
    // A bitmap without its file header. The height counts the mask below it.
    for n in [
        40,
        size,
        2 * size,
        1 | 32 << 16,
        0,
        size * size * 4,
        0,
        0,
        0,
        0,
    ] {
        out.extend(n.to_le_bytes());
    }
    for y in (0..size).rev() {
        for x in 0..size {
            let white = inside(x, y, cursor) || inside(x, y, ring) && !inside(x, y, hole);
            out.extend(if white { WHITE } else { BLACK });
        }
    }
    // The mask, with nothing cut out. Its rows are whole groups of 32 bits.
    let mask = size.div_ceil(32) * 4 * size;
    out.resize(out.len() + mask as usize, 0);
    out
}

/// What the properties of the file and the task manager say.
fn about() -> Vec<u8> {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let mut parts = version.split('.').map(|p| p.parse().unwrap_or(0));
    let mut part = || parts.next().unwrap_or(0_u16);
    let (major, minor, patch) = (part(), part(), part());
    let number = [minor, major, 0, patch];
    let mut fixed = Vec::new();
    fixed.extend(0xfeef_04bd_u32.to_le_bytes());
    fixed.extend(0x1_0000_u32.to_le_bytes());
    push(&mut fixed, &number);
    push(&mut fixed, &number);
    // No flags. For Windows, and a program.
    for n in [0x3f_u32, 0, 0x4_0004, 1, 0, 0, 0] {
        fixed.extend(n.to_le_bytes());
    }
    let strings = [
        ("FileDescription", "Halo"),
        ("FileVersion", version.as_str()),
        ("InternalName", "halo"),
        ("OriginalFilename", "halo.exe"),
        ("ProductName", "Halo"),
        ("ProductVersion", version.as_str()),
    ];
    let strings = strings.map(|(name, value)| {
        let words: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let mut bytes = Vec::new();
        push(&mut bytes, &words);
        block(name, words.len() as u16, 1, &bytes, &[])
    });
    // American English, in Unicode.
    let table = block("040904b0", 0, 1, &[], &strings);
    let strings = block("StringFileInfo", 0, 1, &[], &[table]);
    let mut language = Vec::new();
    push(&mut language, &[0x0409, 0x04b0]);
    let translation = block("Translation", 4, 0, &language, &[]);
    let vars = block("VarFileInfo", 0, 1, &[], &[translation]);
    block(
        "VS_VERSION_INFO",
        fixed.len() as u16,
        0,
        &fixed,
        &[strings, vars],
    )
}

/// A part of the version resource: its length, the length and kind of its value, its name, the
/// value and the parts in it.
fn block(name: &str, len: u16, text: u16, value: &[u8], parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    push(&mut out, &[0, len, text]);
    push(
        &mut out,
        &name.encode_utf16().chain([0]).collect::<Vec<_>>(),
    );
    align(&mut out);
    out.extend(value);
    for part in parts {
        align(&mut out);
        out.extend(part);
    }
    let whole = out.len() as u16;
    out[..2].copy_from_slice(&whole.to_le_bytes());
    out
}
