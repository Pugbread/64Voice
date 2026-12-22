//! Puts the icon, the manifest and the version into the program. The resource file is written directly, so no
//! resource compiler is needed and it works the same with every linker.

use std::path::PathBuf;
use std::{env, fs};

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const RT_MANIFEST: u16 = 24;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut file = Vec::new();
    resource(&mut file, 0, 0, &[]);
    icon(&mut file, &fs::read("assets/64Voice.ico").expect("the icon"));
    resource(&mut file, RT_VERSION, 1, &version());
    resource(&mut file, RT_MANIFEST, 1, &fs::read("assets/64Voice.manifest").expect("the manifest"));
    let path = PathBuf::from(env::var_os("OUT_DIR").expect("set by Cargo")).join("64Voice.res");
    fs::write(&path, file).expect("the output folder is writable");
    println!("cargo:rustc-link-arg-bins={}", path.display());
}

fn words(out: &mut Vec<u8>, values: &[u16]) {
    values.iter().for_each(|v| out.extend(v.to_le_bytes()));
}

fn longs(out: &mut Vec<u8>, values: &[u32]) {
    values.iter().for_each(|v| out.extend(v.to_le_bytes()));
}

fn align(out: &mut Vec<u8>) {
    out.resize(out.len().next_multiple_of(4), 0);
}

fn resource(out: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    const ENGLISH: u16 = 0x0409;
    const MOVEABLE_PURE: u16 = 0x30;
    let is_null = kind == 0;
    longs(out, &[data.len() as u32, 32]);
    words(out, &[0xFFFF, kind, 0xFFFF, name]);
    longs(out, &[0]);
    words(out, if is_null { &[0, 0] } else { &[MOVEABLE_PURE, ENGLISH] });
    longs(out, &[0, 0]);
    out.extend(data);
    align(out);
}

/// An `.ico` file is an index followed by pictures; here each picture is a resource and the index another one.
fn icon(out: &mut Vec<u8>, ico: &[u8]) {
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    let long = |at: usize| u32::from_le_bytes([ico[at], ico[at + 1], ico[at + 2], ico[at + 3]]) as usize;
    let mut index = ico[..6].to_vec();
    for i in 0..count {
        let entry = 6 + 16 * usize::from(i);
        let (size, offset) = (long(entry + 8), long(entry + 12));
        resource(out, RT_ICON, i + 1, &ico[offset..offset + size]);
        index.extend(&ico[entry..entry + 12]);
        words(&mut index, &[i + 1]);
    }
    resource(out, RT_GROUP_ICON, 1, &index);
}

fn version() -> Vec<u8> {
    let number = |name: &str| -> u32 { env::var(name).ok().and_then(|n| n.parse().ok()).unwrap_or(0) };
    let high = number("CARGO_PKG_VERSION_MAJOR") << 16 | number("CARGO_PKG_VERSION_MINOR");
    let low = number("CARGO_PKG_VERSION_PATCH") << 16;
    let text = env::var("CARGO_PKG_VERSION").unwrap_or_default();

    let mut fixed = Vec::new();
    const WINDOWS_NT: u32 = 0x0004_0004;
    const APPLICATION: u32 = 1;
    longs(&mut fixed, &[0xFEEF_04BD, 0x0001_0000, high, low, high, low, 0x3F, 0, WINDOWS_NT, APPLICATION, 0, 0, 0]);

    let strings = [
        ("CompanyName", "64Voice"),
        ("FileDescription", "64Voice"),
        ("FileVersion", &text),
        ("InternalName", "64Voice"),
        ("LegalCopyright", "GNU General Public License 3.0"),
        ("OriginalFilename", "64Voice.exe"),
        ("ProductName", "64Voice"),
        ("ProductVersion", &text),
    ];
    let strings = strings.map(|(key, value)| {
        let value: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let mut bytes = Vec::new();
        words(&mut bytes, &value);
        block(key, &bytes, value.len(), true, &[])
    });
    // US English in Unicode.
    let table = block("040904B0", &[], 0, true, &strings);
    let mut translation = Vec::new();
    words(&mut translation, &[0x0409, 0x04B0]);
    let children = [
        block("StringFileInfo", &[], 0, true, &[table]),
        block("VarFileInfo", &[], 0, true, &[block("Translation", &translation, translation.len(), false, &[])]),
    ];
    block("VS_VERSION_INFO", &fixed, fixed.len(), false, &children)
}

/// The nested structure that version information consists of.
fn block(key: &str, value: &[u8], value_length: usize, is_text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    words(&mut out, &[0, value_length as u16, u16::from(is_text)]);
    let key: Vec<u16> = key.encode_utf16().chain([0]).collect();
    words(&mut out, &key);
    align(&mut out);
    out.extend(value);
    for child in children {
        align(&mut out);
        out.extend(child);
    }
    let length = (out.len() as u16).to_le_bytes();
    out[..2].copy_from_slice(&length);
    out
}
