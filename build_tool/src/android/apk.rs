//! Writes and signs the APK in Rust, so making one needs only the NDK (no Android SDK build-tools, no Java):
//! the binary `AndroidManifest.xml`, the zip with Android's alignment, and APK Signature Scheme v2 with an
//! ECDSA P-256 key made once on this computer.
//!
//! `resources.arsc` is the fixed resource table of the MKDSrust icon (`@mipmap/ic_launcher` = 0x7f010000), as
//! aapt2 writes it for `res/mipmap/ic_launcher.png`; it holds nothing else.
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const RESOURCES_ARSC: &[u8] = include_bytes!("resources.arsc");
pub const ICON_PATH: &str = "res/mipmap/ic_launcher.png";
const ICON_ID: u32 = 0x7f01_0000;
/// `@android:style/Theme.Black.NoTitleBar.Fullscreen`.
const THEME_FULLSCREEN: u32 = 0x0103_000a;

// ---------------------------------------------------------------------------------------------------------------
// Binary XML (the format aapt2 compiles AndroidManifest.xml into)

#[derive(Clone, Debug)]
pub enum Value {
    Str(String),
    Int(u32),
    Hex(u32),
    Bool(bool),
    Ref(u32),
}

#[derive(Clone, Debug)]
pub struct Attr {
    /// `android:` attribute resource id; 0 for an attribute without a namespace (such as `package`).
    pub id: u32,
    pub name: &'static str,
    pub value: Value,
}

#[derive(Clone, Debug)]
pub struct Element {
    pub name: &'static str,
    pub attrs: Vec<Attr>,
    pub children: Vec<Element>,
}

fn el(name: &'static str, attrs: Vec<Attr>, children: Vec<Element>) -> Element {
    Element { name, attrs, children }
}

fn a(id: u32, name: &'static str, value: Value) -> Attr {
    Attr { id, name, value }
}

pub struct ManifestInfo<'a> {
    pub package: &'a str,
    pub version_code: u32,
    pub version_name: &'a str,
    pub label: &'a str,
    pub min_sdk: u32,
    pub target_sdk: u32,
    /// The app offers to open DS ROMs ("Open with" and share): the release APK takes the player's ROM that way.
    pub opens_roms: bool,
}

/// The game's manifest: a NativeActivity (no Java code) loading `libmain.so`, any orientation, touch and gamepads
/// optional.
pub fn manifest(m: &ManifestInfo) -> Element {
    use Value::*;
    let name = |v: &str| a(0x0101_0003, "name", Str(v.into()));
    el(
        "manifest",
        vec![
            a(0x0101_021b, "versionCode", Int(m.version_code)),
            a(0x0101_021c, "versionName", Str(m.version_name.into())),
            a(0, "package", Str(m.package.into())),
        ],
        vec![
            // Sockets need it, also on this device alone: split screen finds its players over 127.0.0.1, and online
            // play reaches the WFC server.
            el("uses-permission", vec![name("android.permission.INTERNET")], vec![]),
            el("uses-sdk", vec![a(0x0101_020c, "minSdkVersion", Int(m.min_sdk)), a(0x0101_0270, "targetSdkVersion", Int(m.target_sdk))], vec![]),
            el("uses-feature", vec![name("android.hardware.touchscreen"), a(0x0101_028e, "required", Bool(false))], vec![]),
            el("uses-feature", vec![name("android.hardware.gamepad"), a(0x0101_028e, "required", Bool(false))], vec![]),
            el(
                "application",
                vec![
                    a(0x0101_0000, "theme", Ref(THEME_FULLSCREEN)),
                    a(0x0101_0001, "label", Str(m.label.into())),
                    a(0x0101_0002, "icon", Ref(ICON_ID)),
                    a(0x0101_000c, "hasCode", Bool(false)),
                    a(0x0101_03f4, "isGame", Bool(true)),
                    a(0x0101_04ea, "extractNativeLibs", Bool(true)),
                    a(0x0101_0545, "appCategory", Int(0)),
                ],
                vec![el(
                    "activity",
                    vec![
                        name("android.app.NativeActivity"),
                        a(0x0101_0010, "exported", Bool(true)),
                        a(0x0101_001d, "launchMode", Int(2)),         // singleTask
                        a(0x0101_001e, "screenOrientation", Int(10)), // fullSensor
                        // orientation|screenSize|smallestScreenSize|screenLayout|keyboard|keyboardHidden|navigation|uiMode|density
                        a(0x0101_001f, "configChanges", Hex(0x1ff0)),
                        a(0x0101_04f6, "resizeableActivity", Bool(true)),
                    ],
                    [
                        vec![
                            el("meta-data", vec![name("android.app.lib_name"), a(0x0101_0024, "value", Str("main".into()))], vec![]),
                            el(
                                "intent-filter",
                                vec![],
                                vec![
                                    el("action", vec![name("android.intent.action.MAIN")], vec![]),
                                    el("category", vec![name("android.intent.category.LAUNCHER")], vec![]),
                                ],
                            ),
                        ],
                        if m.opens_roms { rom_filters() } else { Vec::new() },
                    ]
                    .concat(),
                )],
            ),
        ],
    )
}

/// "Open with" and share for DS ROMs. A `.nds` has no registered type, so file managers differ: most report
/// `application/octet-stream`, some `application/x-nintendo-ds-rom` or `*/*`, and some send no type at all (Samsung's
/// My Files and Google's Files then said no app could open it). Besides those types, the app takes any file or
/// content address whose name ends in `.nds`; the app itself checks the cartridge's fingerprint before using it.
fn rom_filters() -> Vec<Element> {
    use Value::*;
    let name = |v: &str| a(0x0101_0003, "name", Str(v.into()));
    let mime = |v: &str| el("data", vec![a(0x0101_0026, "mimeType", Str(v.into()))], vec![]);
    let category = |v: &str| el("category", vec![name(v)], vec![]);
    // A path pattern's `.*` stops at the first dot it can, so names with more dots need their own pattern.
    let patterns: Vec<String> = (0..4)
        .flat_map(|dots| ["nds", "NDS", "Nds"].map(move |ext| format!("{}.*\\.{ext}", ".*\\.".repeat(dots))))
        .collect();
    let by_name = |with_type: bool| {
        let mut data = vec![el("data", vec![a(0x0101_0027, "scheme", Str("content".into()))], vec![]),
            el("data", vec![a(0x0101_0027, "scheme", Str("file".into()))], vec![]),
            el("data", vec![a(0x0101_0028, "host", Str("*".into()))], vec![])];
        if with_type {
            data.push(mime("*/*"));
        }
        data.extend(patterns.iter().map(|p| el("data", vec![a(0x0101_002c, "pathPattern", Str(p.clone()))], vec![])));
        data
    };
    let filter = |action: &str, browsable: bool, data: Vec<Element>| {
        let mut children = vec![el("action", vec![name(action)], vec![]), category("android.intent.category.DEFAULT")];
        if browsable {
            children.push(category("android.intent.category.BROWSABLE"));
        }
        children.extend(data);
        el("intent-filter", vec![], children)
    };
    let types = || ["application/octet-stream", "application/x-nintendo-ds-rom", "application/x-nds-rom", "application/nds"].map(mime).to_vec();
    vec![
        filter("android.intent.action.VIEW", false, types()),
        filter("android.intent.action.VIEW", true, by_name(true)),
        filter("android.intent.action.VIEW", true, by_name(false)),
        filter("android.intent.action.SEND", false, types()),
    ]
}

const ANDROID_NS: &str = "http://schemas.android.com/apk/res/android";
const NONE: u32 = 0xffff_ffff;

/// Encodes `root` as binary XML. The string pool starts with the `android:` attribute names in the order of the
/// resource map (the map gives each its id); attributes are sorted by id, as Android expects.
pub fn encode_xml(root: &Element) -> Vec<u8> {
    fn visit<'e>(e: &'e Element, out: &mut Vec<&'e Element>) {
        out.push(e);
        for c in &e.children {
            visit(c, out);
        }
    }
    let mut all = Vec::new();
    visit(root, &mut all);

    let mut ids: Vec<(u32, &str)> = all.iter().flat_map(|e| e.attrs.iter()).filter(|a| a.id != 0).map(|a| (a.id, a.name)).collect();
    ids.sort();
    ids.dedup();
    let mut strings: Vec<String> = ids.iter().map(|(_, n)| n.to_string()).collect();
    let mut index = |s: &str, strings: &mut Vec<String>| -> u32 {
        // Attribute names with ids sit at their map position; any other use of the same text gets its own entry
        // after the map, so the map stays a prefix.
        if let Some(i) = strings.iter().skip(ids.len()).position(|x| x == s) {
            return (i + ids.len()) as u32;
        }
        strings.push(s.to_string());
        (strings.len() - 1) as u32
    };
    let android = index("android", &mut strings);
    let uri = index(ANDROID_NS, &mut strings);

    let mut body = Vec::new();
    let chunk = |out: &mut Vec<u8>, ty: u16, header: u16, rest: &[u8]| {
        out.extend(ty.to_le_bytes());
        out.extend(header.to_le_bytes());
        out.extend(((8 + rest.len()) as u32).to_le_bytes());
        out.extend(rest);
    };
    let node = |line: u32| -> Vec<u8> { [line.to_le_bytes(), NONE.to_le_bytes()].concat() };

    let ns = [node(1), android.to_le_bytes().to_vec(), uri.to_le_bytes().to_vec()].concat();
    chunk(&mut body, 0x0100, 16, &ns);

    fn element(
        e: &Element,
        line: &mut u32,
        ids: &[(u32, &str)],
        uri: u32,
        strings: &mut Vec<String>,
        index: &mut dyn FnMut(&str, &mut Vec<String>) -> u32,
        out: &mut Vec<u8>,
        chunk: &dyn Fn(&mut Vec<u8>, u16, u16, &[u8]),
        node: &dyn Fn(u32) -> Vec<u8>,
    ) {
        *line += 1;
        let my_line = *line;
        let name = index(e.name, strings);
        let mut attrs = e.attrs.clone();
        attrs.sort_by_key(|a| if a.id == 0 { u32::MAX } else { a.id });
        let mut rest = node(my_line);
        rest.extend(NONE.to_le_bytes()); // element namespace
        rest.extend(name.to_le_bytes());
        rest.extend(20u16.to_le_bytes()); // attributeStart
        rest.extend(20u16.to_le_bytes()); // attributeSize
        rest.extend((attrs.len() as u16).to_le_bytes());
        rest.extend([0u8; 6]); // id, class and style attribute indexes
        for at in &attrs {
            let (ans, aname) = if at.id != 0 {
                (uri, ids.iter().position(|(id, _)| *id == at.id).unwrap() as u32)
            } else {
                (NONE, index(at.name, strings))
            };
            let (raw, ty, data) = match &at.value {
                Value::Str(s) => {
                    let i = index(s, strings);
                    (i, 0x03u8, i)
                }
                Value::Int(v) => (NONE, 0x10, *v),
                Value::Hex(v) => (NONE, 0x11, *v),
                Value::Bool(b) => (NONE, 0x12, if *b { NONE } else { 0 }),
                Value::Ref(r) => (NONE, 0x01, *r),
            };
            rest.extend(ans.to_le_bytes());
            rest.extend(aname.to_le_bytes());
            rest.extend(raw.to_le_bytes());
            rest.extend(8u16.to_le_bytes());
            rest.push(0);
            rest.push(ty);
            rest.extend(data.to_le_bytes());
        }
        chunk(out, 0x0102, 16, &rest);
        for c in &e.children {
            element(c, line, ids, uri, strings, index, out, chunk, node);
        }
        let end = [node(my_line), NONE.to_le_bytes().to_vec(), name.to_le_bytes().to_vec()].concat();
        chunk(out, 0x0103, 16, &end);
    }
    let mut line = 1;
    element(root, &mut line, &ids, uri, &mut strings, &mut index, &mut body, &chunk, &node);
    chunk(&mut body, 0x0101, 16, &ns);

    // String pool, UTF-16.
    let mut data = Vec::new();
    let mut offsets = Vec::new();
    for s in &strings {
        offsets.push(data.len() as u32);
        let units: Vec<u16> = s.encode_utf16().collect();
        assert!(units.len() < 0x8000, "string too long for the pool");
        data.extend((units.len() as u16).to_le_bytes());
        for u in units {
            data.extend(u.to_le_bytes());
        }
        data.extend([0, 0]);
    }
    while data.len() % 4 != 0 {
        data.push(0);
    }
    let mut pool = Vec::new();
    pool.extend((strings.len() as u32).to_le_bytes());
    pool.extend(0u32.to_le_bytes()); // styles
    pool.extend(0u32.to_le_bytes()); // flags: UTF-16, unsorted
    pool.extend((28 + 4 * strings.len() as u32).to_le_bytes());
    pool.extend(0u32.to_le_bytes());
    for o in offsets {
        pool.extend(o.to_le_bytes());
    }
    pool.extend(data);

    let map: Vec<u8> = ids.iter().flat_map(|(id, _)| id.to_le_bytes()).collect();

    let mut inner = Vec::new();
    chunk(&mut inner, 0x0001, 28, &pool);
    chunk(&mut inner, 0x0180, 8, &map);
    inner.extend(body);
    let mut out = Vec::new();
    chunk(&mut out, 0x0003, 8, &inner);
    out
}

// ---------------------------------------------------------------------------------------------------------------
// Signing

/// The signing key for your APKs: made once on this computer and kept with your settings. Android installs an
/// update only when it is signed by the same key (and certificate, which is made the same way from it each time).
pub struct Key {
    key: SigningKey,
}

impl Key {
    /// Loads the key from `path` (hex of the private scalar), making and saving a new one when there is none.
    pub fn load_or_create(path: &Path, log: &mut dyn FnMut(String)) -> Result<Key, String> {
        if let Ok(text) = std::fs::read_to_string(path) {
            let bytes = hex_decode(text.trim()).ok_or_else(|| format!("{} is not a signing key", path.display()))?;
            let key = SigningKey::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            return Ok(Key { key });
        }
        log(format!("Making your APK signing key (once): {}", path.display()));
        let key = SigningKey::random(&mut p256::elliptic_curve::rand_core::OsRng);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(path, hex(&key.to_bytes()) + "\n").map_err(|e| format!("Cannot save {}: {e}", path.display()))?;
        Ok(Key { key })
    }

    #[cfg(test)]
    fn from_seed(seed: u8) -> Key {
        let mut b = [seed; 32];
        b[0] = 1;
        Key { key: SigningKey::from_slice(&b).unwrap() }
    }

    /// SubjectPublicKeyInfo (DER) of the P-256 public key.
    fn spki(&self) -> Vec<u8> {
        let point = self.key.verifying_key().to_encoded_point(false);
        let alg = der(0x30, &[OID_EC_PUBLIC_KEY, OID_P256].concat());
        der(0x30, &[alg, bit_string(point.as_bytes())].concat())
    }

    /// A self-signed X.509 certificate for the key, the same bytes every time (fixed fields; the serial comes from
    /// the key; ECDSA here is deterministic, RFC 6979).
    pub fn certificate(&self) -> Vec<u8> {
        let spki = self.spki();
        let serial = {
            let mut s = Sha256::digest(&spki)[..8].to_vec();
            s[0] &= 0x7f;
            s[0] |= 0x01; // positive, no leading zero byte needed
            der(0x02, &s)
        };
        let name = der(0x30, &der(0x31, &der(0x30, &[der(0x06, &[0x55, 0x04, 0x03]), der(0x0c, b"MKDSrust local build")].concat())));
        let validity = der(0x30, &[der(0x17, b"250101000000Z"), der(0x18, b"20991231235959Z")].concat());
        let sig_alg = der(0x30, OID_ECDSA_SHA256);
        let tbs = der(
            0x30,
            &[der(0xa0, &der(0x02, &[2])), serial, sig_alg.clone(), name.clone(), validity, name, spki].concat(),
        );
        let sig: Signature = self.key.sign(&tbs);
        der(0x30, &[tbs, sig_alg, bit_string(sig.to_der().as_bytes())].concat())
    }

    fn sign(&self, data: &[u8]) -> Vec<u8> {
        let sig: Signature = self.key.sign(data);
        sig.to_der().as_bytes().to_vec()
    }
}

const OID_EC_PUBLIC_KEY: &[u8] = &[0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_ECDSA_SHA256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];

fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let n = content.len();
    if n < 0x80 {
        out.push(n as u8);
    } else if n < 0x100 {
        out.extend([0x81, n as u8]);
    } else {
        assert!(n < 0x10000);
        out.extend([0x82, (n >> 8) as u8, n as u8]);
    }
    out.extend(content);
    out
}

fn bit_string(bytes: &[u8]) -> Vec<u8> {
    der(0x03, &[&[0u8][..], bytes].concat())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// u32 length prefix (the signing block's framing).
fn lp(bytes: &[u8]) -> Vec<u8> {
    [&(bytes.len() as u32).to_le_bytes()[..], bytes].concat()
}

/// ECDSA with SHA2-256.
const SIG_ECDSA_SHA256: u32 = 0x0201;
const V2_BLOCK_ID: u32 = 0x7109_871a;

/// The APK's content digest for scheme v2: each section (entries, central directory, end record) in 1 MiB chunks.
fn content_digest(sections: [&[u8]; 3]) -> Vec<u8> {
    let mut chunks = Vec::new();
    for s in sections {
        for c in s.chunks(1 << 20) {
            let mut h = Sha256::new();
            h.update([0xa5]);
            h.update((c.len() as u32).to_le_bytes());
            h.update(c);
            chunks.push(h.finalize());
        }
    }
    let mut top = Sha256::new();
    top.update([0x5a]);
    top.update((chunks.len() as u32).to_le_bytes());
    for c in &chunks {
        top.update(c);
    }
    top.finalize().to_vec()
}

/// Where the zip's central directory starts and where its end record is.
fn zip_layout(apk: &[u8]) -> Result<(usize, usize), String> {
    let min = apk.len().checked_sub(22).ok_or("not a zip")?;
    let floor = min.saturating_sub(0xffff);
    let eocd = (floor..=min)
        .rev()
        .find(|&i| apk[i..i + 4] == [0x50, 0x4b, 0x05, 0x06] && i + 22 + u16::from_le_bytes([apk[i + 20], apk[i + 21]]) as usize == apk.len())
        .ok_or("no zip end record")?;
    let cd = u32::from_le_bytes(apk[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
    if cd > eocd {
        return Err("bad central directory offset".into());
    }
    Ok((cd, eocd))
}

/// Signs a finished (unsigned) APK with APK Signature Scheme v2 (Android 7.0 and later; the game needs 8.0).
pub fn sign_v2(apk: &[u8], key: &Key) -> Result<Vec<u8>, String> {
    let (cd, eocd) = zip_layout(apk)?;
    let digest = content_digest([&apk[..cd], &apk[cd..eocd], &apk[eocd..]]);
    let signed_data = [
        lp(&lp(&[&SIG_ECDSA_SHA256.to_le_bytes()[..], &lp(&digest)].concat())),
        lp(&lp(&key.certificate())),
        lp(&[]),
    ]
    .concat();
    let signatures = lp(&[&SIG_ECDSA_SHA256.to_le_bytes()[..], &lp(&key.sign(&signed_data))].concat());
    let signer = [lp(&signed_data), lp(&signatures), lp(&key.spki())].concat();
    let value = lp(&lp(&signer));
    let pair = [&((4 + value.len()) as u64).to_le_bytes()[..], &V2_BLOCK_ID.to_le_bytes(), &value].concat();
    let size = (pair.len() + 8 + 16) as u64;
    let block = [&size.to_le_bytes()[..], &pair, &size.to_le_bytes(), b"APK Sig Block 42"].concat();

    let mut out = Vec::with_capacity(apk.len() + block.len());
    out.extend_from_slice(&apk[..cd]);
    out.extend_from_slice(&block);
    out.extend_from_slice(&apk[cd..eocd]);
    let mut end = apk[eocd..].to_vec();
    end[16..20].copy_from_slice(&((cd + block.len()) as u32).to_le_bytes());
    out.extend(end);
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
// The zip

pub enum Source {
    Bytes(Vec<u8>),
    File(PathBuf),
}

pub struct Entry {
    pub name: String,
    pub source: Source,
    /// Stored (not compressed) and 4-byte aligned: resources.arsc must be (Android 11+), and the icon is a PNG.
    pub stored: bool,
}

/// Writes the unsigned APK: the manifest, resource table and icon first, then `entries`.
pub fn write_unsigned(path: &Path, manifest: &[u8], icon_png: &[u8], entries: Vec<Entry>) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let mut all = vec![
        Entry { name: "AndroidManifest.xml".into(), source: Source::Bytes(manifest.to_vec()), stored: false },
        Entry { name: "resources.arsc".into(), source: Source::Bytes(RESOURCES_ARSC.to_vec()), stored: true },
        Entry { name: ICON_PATH.into(), source: Source::Bytes(icon_png.to_vec()), stored: true },
    ];
    all.extend(entries);
    for e in all {
        let options = zip::write::SimpleFileOptions::default()
            .last_modified_time(zip::DateTime::default())
            .compression_method(if e.stored { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated })
            .with_alignment(if e.stored { 4 } else { 1 });
        zip.start_file(e.name.as_str(), options).map_err(|x| format!("{}: {x}", e.name))?;
        match e.source {
            Source::Bytes(b) => zip.write_all(&b).map_err(|x| x.to_string())?,
            Source::File(p) => {
                let mut f = std::fs::File::open(&p).map_err(|x| format!("{}: {x}", p.display()))?;
                std::io::copy(&mut f, &mut zip).map_err(|x| format!("{}: {x}", p.display()))?;
            }
        }
    }
    zip.finish().map_err(|e| e.to_string())?.flush().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> ManifestInfo<'static> {
        ManifestInfo { package: "com.mkdsrust.game", version_code: 29943670, version_name: "0.1.0", label: "Mario Kart DS", min_sdk: 26, target_sdk: 35, opens_roms: false }
    }

    #[test]
    fn manifest_chunks_are_well_formed() {
        let x = encode_xml(&manifest(&info()));
        let text = String::from_utf16_lossy(&x.chunks(2).map(|c| u16::from_le_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect::<Vec<_>>());
        assert!(text.contains("android.permission.INTERNET"), "sockets need the INTERNET permission");
        assert_eq!(&x[..2], &[3, 0]);
        assert_eq!(u32::from_le_bytes(x[4..8].try_into().unwrap()) as usize, x.len());
        // Walk the chunks: string pool, resource map, then namespace/element chunks to the end, balanced.
        let mut i = 8;
        let mut depth = 0i32;
        let mut kinds = Vec::new();
        while i < x.len() {
            let ty = u16::from_le_bytes([x[i], x[i + 1]]);
            let size = u32::from_le_bytes(x[i + 4..i + 8].try_into().unwrap()) as usize;
            assert!(size >= 8 && i + size <= x.len());
            match ty {
                0x0102 => depth += 1,
                0x0103 => depth -= 1,
                _ => {}
            }
            assert!(depth >= 0);
            kinds.push(ty);
            i += size;
        }
        assert_eq!(i, x.len());
        assert_eq!(depth, 0);
        assert_eq!(&kinds[..3], &[0x0001, 0x0180, 0x0100]);
        assert_eq!(*kinds.last().unwrap(), 0x0101);
        assert_eq!(kinds.iter().filter(|&&k| k == 0x0102).count(), 11, "11 elements");
    }

    #[test]
    fn signing_is_repeatable_and_the_certificate_is_stable() {
        let key = Key::from_seed(7);
        assert_eq!(key.certificate(), key.certificate());
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.apk");
        write_unsigned(&p, &encode_xml(&manifest(&info())), b"png", vec![Entry { name: "x".into(), source: Source::Bytes(vec![1; 5000]), stored: false }]).unwrap();
        let apk = std::fs::read(&p).unwrap();
        let signed = sign_v2(&apk, &key).unwrap();
        let (cd, eocd) = zip_layout(&signed).unwrap();
        assert_eq!(&signed[cd - 16..cd], b"APK Sig Block 42");
        assert_eq!(&signed[cd..eocd], &apk[zip_layout(&apk).unwrap().0..zip_layout(&apk).unwrap().1]);
        // Still a readable zip with the stored entries aligned.
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(&signed)).unwrap();
        let arsc = z.by_name("resources.arsc").unwrap();
        assert_eq!(arsc.data_start().unwrap() % 4, 0);
    }

    #[test]
    fn keys_round_trip_through_their_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("k.txt");
        let a = Key::load_or_create(&p, &mut |_| {}).unwrap();
        let b = Key::load_or_create(&p, &mut |_| {}).unwrap();
        assert_eq!(a.certificate(), b.certificate());
    }
}
