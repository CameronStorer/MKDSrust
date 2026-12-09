//! The dictionary for the European version: the same tables with their addresses moved (`rom::region`). Every
//! `dictionary/*.csv` is copied; the address columns of the tables that hold some are rewritten. Text (names, notes)
//! is kept as it is, so notes still quote USA addresses.
use crate::rom::{region, BuildError};
use std::collections::HashMap;
use std::path::Path;

/// Splits one CSV line into its raw fields (quotes kept, so a field is written back exactly as read).
fn fields(line: &str) -> Vec<&str> {
    let (mut out, mut start, mut quoted) = (Vec::new(), 0, false);
    for (i, ch) in line.char_indices() {
        match ch {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                out.push(&line[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&line[start..]);
    out
}

fn parse(a: &str) -> Option<u32> {
    let h = a.trim().strip_prefix("0x").or_else(|| a.trim().strip_prefix("0X"))?;
    u32::from_str_radix(&h.replace('_', ""), 16).ok()
}

/// Writes `a` like `like` (width and case of the hex digits).
fn show(a: u32, like: &str) -> String {
    let digits = like.trim().len().saturating_sub(2).max(1);
    if like.chars().any(|c| c.is_ascii_lowercase() && c != 'x') {
        format!("0x{a:0digits$x}")
    } else {
        format!("0x{a:0digits$X}")
    }
}

/// How a table's address columns move: by the segment in another column, or (no segment) by the static image, or by
/// the segment the function at that address is in (`field_uses.csv`).
enum Col {
    InSegment { addr: usize, seg: usize },
    /// An exclusive end address in a segment (`source_files.csv`).
    EndInSegment { addr: usize, seg: usize },
    Static(usize),
    Function(usize),
}

fn columns(table: &str, head: &[&str]) -> Vec<Col> {
    let at = |n: &str| head.iter().position(|h| h.trim() == n);
    match (table, at("segment")) {
        ("source_files.csv", Some(seg)) => vec![
            Col::InSegment { addr: at("start").unwrap_or(1), seg },
            Col::EndInSegment { addr: at("end").unwrap_or(2), seg },
        ],
        ("field_uses.csv", _) => at("function").map(Col::Function).into_iter().collect(),
        (_, Some(seg)) => ["address", "entry"].iter().filter_map(|n| at(n)).map(|addr| Col::InSegment { addr, seg }).collect(),
        ("globals.csv", None) => at("address").map(Col::Static).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Copies `source/dictionary` to `dest` for the European version.
pub fn write_eur(source: &Path, dest: &Path) -> Result<(), BuildError> {
    let dir = source.join("dictionary");
    std::fs::create_dir_all(dest)?;
    // the segments each USA function entry is in (overlays 0, 1 and 2 share addresses)
    let mut segments: HashMap<u32, Vec<String>> = HashMap::new();
    let bounds = std::fs::read_to_string(dir.join("FUNCTION_BOUNDARIES.csv"))?;
    for line in bounds.lines().skip(1) {
        let f = fields(line);
        if let (Some(seg), Some(a)) = (f.first(), f.get(1).and_then(|a| parse(a))) {
            segments.entry(a & !1).or_default().push(seg.to_string());
        }
    }
    let mut names: Vec<_> = std::fs::read_dir(&dir)?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    names.sort();
    for p in names.into_iter().filter(|p| p.extension().is_some_and(|x| x == "csv")) {
        let table = p.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&p)?;
        let mut lines = text.lines();
        let Some(head) = lines.next() else {
            std::fs::write(dest.join(&table), &text)?;
            continue;
        };
        let cols = columns(&table, &fields(head));
        let mut out = String::with_capacity(text.len() + 64);
        out.push_str(head);
        out.push('\n');
        'rows: for line in lines {
            if cols.is_empty() {
                out.push_str(line);
                out.push('\n');
                continue;
            }
            let mut f: Vec<String> = fields(line).into_iter().map(str::to_string).collect();
            for c in &cols {
                let (i, moved) = match *c {
                    Col::InSegment { addr, seg } | Col::EndInSegment { addr, seg } => {
                        let (Some(a), Some(s)) = (f.get(addr).and_then(|a| parse(a)), f.get(seg)) else { continue };
                        let end = matches!(c, Col::EndInSegment { .. });
                        let moved = if end { region::eur_in(s.trim(), a.wrapping_sub(1)).wrapping_add(1) } else { region::eur_in(s.trim(), a) };
                        (addr, moved)
                    }
                    Col::Static(addr) => {
                        let Some(a) = f.get(addr).and_then(|a| parse(a)) else { continue };
                        // the static image and its BSS end where the overlays load; above, heap and overlay data
                        // have no fixed address to move
                        if !(0x01FF_8000..0x0218_04C0).contains(&a) { continue }
                        (addr, region::eur_static(a))
                    }
                    Col::Function(addr) => {
                        let Some(a) = f.get(addr).and_then(|a| parse(a)) else { continue };
                        let moved: Vec<u32> = match segments.get(&(a & !1)) {
                            Some(segs) => segs.iter().map(|s| region::eur_in(s, a)).collect(),
                            None => vec![region::eur_static(a)],
                        };
                        // a function overlays at the same USA address that moves differently: the row is left out
                        if moved.iter().any(|&m| m != moved[0]) { continue 'rows; }
                        (addr, moved[0])
                    }
                };
                let like = f[i].clone();
                f[i] = show(moved, &like);
            }
            out.push_str(&f.join(","));
            out.push('\n');
        }
        std::fs::write(dest.join(&table), out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_address_columns_only() {
        let src = tempfile::tempdir().unwrap();
        let dict = src.path().join("dictionary");
        std::fs::create_dir(&dict).unwrap();
        std::fs::write(dict.join("FUNCTION_BOUNDARIES.csv"), "segment,entry,size,mode\narm9_main,0x0204D18C,8,thumb\nov9_003,0x021B7B60,8,arm\nov9_000,0x021804C0,4,arm\nov9_001,0x021804C0,4,arm\n").unwrap();
        std::fs::write(dict.join("functions.csv"), "address,segment,size,name,notes\n0x0216FF34,arm9_main,4,a,\"x, 0x0216FF34\"\n0x021B7B60,ov9_003,8,b,\n").unwrap();
        std::fs::write(dict.join("field_uses.csv"), "function,struct,offset\n0x021B7B60,Kart,0x44\n0x021804C0,Kart,0x4\n").unwrap();
        std::fs::write(dict.join("globals.csv"), "address,name,type\n0x0217AA68,Chase,ptr\n0x02300000,Heap,ptr\n").unwrap();
        std::fs::write(dict.join("structs.csv"), "name,root\nKart,*0x0217ACF8\n").unwrap();
        let out = tempfile::tempdir().unwrap();
        write_eur(src.path(), out.path()).unwrap();
        let read = |n: &str| std::fs::read_to_string(out.path().join(n)).unwrap();
        assert_eq!(read("functions.csv"), "address,segment,size,name,notes\n0x0216FF54,arm9_main,4,a,\"x, 0x0216FF34\"\n0x021B7BA0,ov9_003,8,b,\n");
        // overlays 0 and 1 share 0x021804C0 and both move it by 0x20 there
        assert_eq!(read("field_uses.csv"), "function,struct,offset\n0x021B7BA0,Kart,0x44\n0x021804E0,Kart,0x4\n");
        assert_eq!(read("globals.csv"), "address,name,type\n0x0217AA88,Chase,ptr\n0x02300000,Heap,ptr\n");
        assert_eq!(read("structs.csv"), "name,root\nKart,*0x0217ACF8\n");
        assert!(read("FUNCTION_BOUNDARIES.csv").contains("ov9_003,0x021B7BA0,8,arm"));
    }
}
